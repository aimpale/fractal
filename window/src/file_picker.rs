//! Native file and project selection for Fractal's Windows window.

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKind {
    File,
    Folder,
}

/// Call on a fresh background STA thread and return the result to the session
/// that opened the dialog. The owner is the actual Fractal HWND.
pub fn pick_path(owner_hwnd: isize, kind: PickerKind) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    { native::pick(owner_hwnd, kind) }
    #[cfg(not(windows))]
    { let _ = (owner_hwnd, kind); Err("Системный выбор пути доступен в Windows.".into()) }
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::{
        core::{HRESULT, PWSTR, Interface},
        Win32::{
            Foundation::{ERROR_CANCELLED, HWND, RPC_E_CHANGED_MODE},
            System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE},
            UI::{
                Shell::{FileOpenDialog, IFileOpenDialog, IModalWindow, FILEOPENDIALOGOPTIONS, FOS_ALLOWMULTISELECT,
                    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST,
                    FOS_PICKFOLDERS, SIGDN_FILESYSPATH},
                WindowsAndMessaging::GetWindowThreadProcessId,
            },
        },
    };

    struct Apartment;
    impl Apartment {
        fn enter() -> Result<Self, String> {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            if hr == RPC_E_CHANGED_MODE {
                return Err("Для диалога выбора нужен отдельный поток STA.".into());
            }
            hr.ok().map(|_| Self).map_err(|e| format!("Инициализация системного диалога: {e}"))
        }
    }
    impl Drop for Apartment {
        fn drop(&mut self) { unsafe { CoUninitialize() } }
    }

    struct ShellPath(PWSTR);
    impl Drop for ShellPath {
        fn drop(&mut self) { unsafe { CoTaskMemFree(Some(self.0.0.cast())) } }
    }

    fn dialog_accepted(hr: HRESULT) -> Result<bool, String> {
        if hr.0 == 0 { return Ok(true); }
        if hr == HRESULT::from_win32(ERROR_CANCELLED.0) || hr.0 == ERROR_CANCELLED.0 as i32 {
            return Ok(false);
        }
        Err(format!("IFileDialog::Show: 0x{:08X}", hr.0 as u32))
    }

    fn selected_path(units: &[u16]) -> Result<PathBuf, String> {
        if units.is_empty() { return Err("Проводник вернул пустой путь.".into()); }
        Ok(PathBuf::from(OsString::from_wide(units)))
    }

    fn options(default: FILEOPENDIALOGOPTIONS, kind: PickerKind) -> FILEOPENDIALOGOPTIONS {
        let base = (default | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | FOS_PATHMUSTEXIST)
            & !FOS_ALLOWMULTISELECT;
        match kind {
            PickerKind::Folder => base | FOS_PICKFOLDERS,
            PickerKind::File => (base & !FOS_PICKFOLDERS) | FOS_FILEMUSTEXIST,
        }
    }
    fn dialog(kind: PickerKind) -> windows::core::Result<IFileOpenDialog> {
        unsafe {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dlg.SetOptions(options(dlg.GetOptions()?, kind))?;
            Ok(dlg)
        }
    }

    pub(super) fn pick(owner_hwnd: isize, kind: PickerKind) -> Result<Option<PathBuf>, String> {
        let hwnd = HWND(owner_hwnd as *mut _);
        let mut pid = 0;
        if hwnd.0.is_null() || unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) } == 0
            || pid != std::process::id()
        {
            return Err("Окно, открывшее выбор, уже недоступно.".into());
        }
        let _apartment = Apartment::enter()?;
        let dlg = dialog(kind).map_err(|e| format!("Не удалось подготовить диалог выбора: {e}"))?;
        // The generated Show wrapper turns every nonnegative HRESULT into Ok(()).
        // Keep the original value to distinguish an actual selection from cancellation.
        let modal: &IModalWindow = &dlg;
        let hr = unsafe { (modal.vtable().Show)(modal.as_raw(), hwnd) };
        if !dialog_accepted(hr)? { return Ok(None); }
        let selected = unsafe { dlg.GetResult().and_then(|item| item.GetDisplayName(SIGDN_FILESYSPATH)) }
            .map_err(|e| format!("Не удалось получить выбранный путь: {e}"))?;
        let path = ShellPath(selected);
        if path.0.is_null() { return Err("Проводник вернул пустой путь.".into()); }
        selected_path(unsafe { path.0.as_wide() }).map(Some)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn wide_paths_keep_unicode_prefixes_and_lengths_past_max_path() {
            use std::os::windows::ffi::OsStrExt;
            for expected in [r"C:\Папка\файл.txt".to_owned(), format!(r"C:\😀{}", "я".repeat(280)),
                format!(r"\\?\C:\{}", "д".repeat(400)), "б".repeat(32_767)] {
                let units: Vec<_> = expected.encode_utf16().collect();
                let path = selected_path(&units).unwrap();
                assert!(path.as_os_str().encode_wide().eq(units));
            }
            assert!(selected_path(&[]).is_err());
        }

        #[test]
        fn cancel_codes_are_not_errors_and_other_hresults_keep_the_code() {
            assert_eq!(dialog_accepted(HRESULT(0)), Ok(true));
            assert_eq!(dialog_accepted(HRESULT::from_win32(ERROR_CANCELLED.0)), Ok(false));
            assert_eq!(dialog_accepted(HRESULT(ERROR_CANCELLED.0 as i32)), Ok(false));
            for code in [1, 0x80004005u32 as i32] {
                let error = dialog_accepted(HRESULT(code)).unwrap_err();
                assert!(error.contains("IFileDialog::Show") && error.contains(&format!("0x{code:08X}")), "{error}");
            }
        }

        #[test]
        fn invalid_owner_fails_before_show() {
            assert!(pick(0, PickerKind::File).is_err());
        }

        #[test]
        fn real_shell_objects_are_configured_for_one_existing_file_or_folder() {
            std::thread::spawn(|| {
                let _apt = Apartment::enter().expect("STA");
                for kind in [PickerKind::File, PickerKind::Folder] {
                    let dlg = dialog(kind).expect("create native picker");
                    let flags = unsafe { dlg.GetOptions() }.expect("read options");
                    assert_eq!((flags & FOS_PICKFOLDERS).0 != 0, kind == PickerKind::Folder);
                    assert_eq!((flags & FOS_ALLOWMULTISELECT).0, 0);
                    assert_ne!((flags & FOS_FORCEFILESYSTEM).0, 0);
                    assert_ne!((flags & FOS_NOCHANGEDIR).0, 0);
                    assert_ne!((flags & FOS_PATHMUSTEXIST).0, 0);
                    if kind == PickerKind::File { assert_ne!((flags & FOS_FILEMUSTEXIST).0, 0); }
                }
            }).join().unwrap();
        }
    }
}
