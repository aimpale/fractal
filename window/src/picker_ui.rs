use crate::AppWindow;
use crate::file_picker::{self, PickerKind};
use slint::ComponentHandle;
use std::{path::PathBuf, sync::mpsc, time::Duration};

type ResultPath = Result<Option<PathBuf>, String>;
type Callback = Box<dyn FnOnce(AppWindow, ResultPath)>;

#[cfg(windows)]
fn owner(ui: &AppWindow) -> Result<isize, String> {
    use slint::winit_030::{WinitWindowAccessor, winit};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    ui.window().with_winit_window(|window| {
        match window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => Ok(handle.hwnd.get()),
            _ => Err("Окно для выбора недоступно".into()),
        }
    }).unwrap_or_else(|| Err("Окно для выбора недоступно".into()))
}

#[cfg(not(windows))]
fn owner(_: &AppWindow) -> Result<isize, String> {
    Err("Системный выбор доступен в Windows".into())
}

pub fn pick(ui: &AppWindow, kind: PickerKind, callback: impl FnOnce(AppWindow, ResultPath) + 'static) {
    let hwnd = match owner(ui) {
        Ok(hwnd) => hwnd,
        Err(error) => { callback(ui.clone_strong(), Err(error)); return; }
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(file_picker::pick_path(hwnd, kind)); });
    poll(ui.as_weak(), rx, Box::new(callback));
}

fn poll(weak: slint::Weak<AppWindow>, rx: mpsc::Receiver<ResultPath>, callback: Callback) {
    slint::Timer::single_shot(Duration::from_millis(25), move || {
        let Some(ui) = weak.upgrade() else { return; };
        match rx.try_recv() {
            Ok(result) => callback(ui, result),
            Err(mpsc::TryRecvError::Empty) => poll(weak, rx, callback),
            Err(mpsc::TryRecvError::Disconnected) => callback(ui, Err("Диалог выбора завершился без результата".into())),
        }
    });
}
