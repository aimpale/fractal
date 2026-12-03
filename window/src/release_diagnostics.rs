use crate::{AppWindow, ChoiceEntry, Shell, r4};
use fractal_release::{ReleaseError, manifest::{ManifestInspection, artifact_role, inspect_manifest}};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The window chooses its own passport. Neither the host launch candidate nor
/// the working directory identifies the process at the other end of the pipe.
fn passport_path(window: &Path) -> Option<PathBuf> {
    let dir = window.parent()?;
    let root = if dir.file_name().is_some_and(|name| name.eq_ignore_ascii_case("bin")) {
        dir.parent()?
    } else {
        dir
    };
    Some(root.join("release.json"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Membership {
    Verified,
    OtherPath,
    DifferentBytes,
    Unchecked,
}

fn membership(observed: Option<&Path>, role: &str, inspection: &ManifestInspection) -> Membership {
    let Some(path) = observed.and_then(|path| path.canonicalize().ok()) else {
        return Membership::Unchecked;
    };
    if inspection.artifacts.is_empty() && inspection.verification.is_err() {
        return Membership::Unchecked;
    }
    if artifact_role(&path) != role {
        return Membership::OtherPath;
    }
    for (declared, result) in &inspection.artifacts {
        match result {
            Ok(file) if file.role == role && Path::new(&file.path) == path => {
                return Membership::Verified;
            }
            Err(error) if declared.canonicalize().ok().as_ref() == Some(&path) => {
                return if matches!(error.code.as_str(), "artifact_size_mismatch" | "artifact_hash_mismatch") {
                    Membership::DifferentBytes
                } else {
                    Membership::Unchecked
                };
            }
            _ => {}
        }
    }
    Membership::OtherPath
}

fn verification_error(error: &ReleaseError) -> String {
    match error.code.as_str() {
        "manifest_missing" => "Паспорт release.json отсутствует.".into(),
        "manifest_json" => format!("Паспорт содержит некорректный JSON. {}", error.detail),
        "artifact_hash_mismatch" | "artifact_size_mismatch" =>
            format!("Байты файла отличаются от паспорта. {}", error.detail),
        _ => format!("Проверить комплект не удалось ({}). {}", error.code, error.detail),
    }
}

struct Diagnostics {
    window: Option<PathBuf>,
    host: Option<PathBuf>,
    manifest: Option<PathBuf>,
    digest: Option<String>,
    window_check: Membership,
    host_check: Membership,
    verdict: String,
    connected: bool,
}

impl Diagnostics {
    fn pending(window: Option<PathBuf>, host: Option<PathBuf>) -> Self {
        Self {
            manifest: window.as_deref().and_then(passport_path),
            window, host, digest: None, connected: true,
            window_check: Membership::Unchecked, host_check: Membership::Unchecked,
            verdict: "Идёт проверка файлов…".into(),
        }
    }

    fn verify(&mut self) {
        let Some(path) = &self.manifest else {
            self.verdict = "Путь окна неизвестен. Найти паспорт не удалось.".into();
            return;
        };
        let inspection = match inspect_manifest(path) {
            Ok(inspection) => inspection,
            Err(error) => {
                self.verdict = verification_error(&error);
                return;
            }
        };
        self.window_check = membership(self.window.as_deref(), "window_client", &inspection);
        self.host_check = membership(self.host.as_deref(), "host_cli", &inspection);
        self.digest = Some(inspection.sha256);
        self.verdict = match inspection.verification {
            Err(error) => verification_error(&error),
            Ok(report) if self.window_check == Membership::OtherPath => {
                match report.artifacts.iter().find(|f| f.role == "window_client") {
                    Some(file) => format!("Путь окна отличается. В паспорте указан {}", file.path),
                    None => "Исполняемый файл окна не объявлен в паспорте.".into(),
                }
            }
            Ok(report) if self.host_check == Membership::OtherPath =>
                format!("Окно обслуживает другой host. В паспорте указан {}", report.host_binary),
            Ok(_) if self.window_check == Membership::Verified && self.host_check == Membership::Verified =>
                "Окно и обслуживающий host принадлежат этому паспорту.".into(),
            Ok(_) if !self.connected => "Соединение с host закрыто. Пара не проверена.".into(),
            Ok(_) if self.host.is_none() => "Обслуживающий host не сообщил свой путь. Пара не проверена.".into(),
            Ok(_) => "Не удалось сверить путь работающего процесса. Пара не проверена.".into(),
        };
    }

    fn set_rows(&self, ui: &AppWindow) {
        fn process(path: Option<&Path>, check: Membership, missing: &str) -> String {
            let Some(path) = path else { return missing.into() };
            let status = match check {
                Membership::Verified => "Путь и байты совпадают с паспортом",
                Membership::OtherPath => "Путь не указан в паспорте для этой роли",
                Membership::DifferentBytes => "Путь совпадает, байты отличаются",
                Membership::Unchecked => "Принадлежность не подтверждена",
            };
            format!("{}\n{status}", path.display())
        }
        let row = |id: &str, title: &str, detail: String| ChoiceEntry {
            id: id.into(), title: title.into(), detail: detail.into(),
        };
        let rows = vec![
            row("verdict", "Результат проверки", self.verdict.clone()),
            row("window", "Исполняемый файл окна", process(self.window.as_deref(), self.window_check, "Путь окна неизвестен")),
            row("host", "Обслуживающий host", process(self.host.as_deref(), self.host_check, if self.connected { "Нет наблюдения от host" } else { "Соединение с host закрыто" })),
            row("manifest", "Паспорт окна", self.manifest.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "Путь неизвестен".into())),
            row("sha256", "SHA-256 файла release.json", self.digest.clone().unwrap_or_else(|| "Нет данных".into())),
        ];
        ui.set_release_diagnostics(ModelRc::from(Rc::new(VecModel::from(rows))));
    }

    fn publish(&self, ui: &AppWindow) {
        self.set_rows(ui);
        r4::project(ui);
        ui.set_release_diagnostics_ready(true);
    }
}

/// At most one hashing worker runs. Returning to the page or losing the peer
/// invalidates an older check, even when it finishes after the new request.
#[derive(Default)]
pub(crate) struct Inspector {
    window: Option<PathBuf>,
    visible: bool,
    connected: bool,
    generation: u64,
    pending: Option<Diagnostics>,
    running: Option<(u64, std::sync::mpsc::Receiver<Diagnostics>)>,
}

impl Inspector {
    pub(crate) fn new(window: Option<PathBuf>) -> Self {
        Self { window, ..Self::default() }
    }

    pub(crate) fn update(&mut self, ui: &AppWindow, host: Option<&Path>, connected: bool) {
        use std::sync::mpsc::{self, TryRecvError};
        let shell = ui.global::<Shell>();
        let visible = shell.get_overlay() == "settings" && shell.get_settings_section() == "diag";
        let refresh = visible && (!self.visible || self.connected != connected);
        self.visible = visible;
        self.connected = connected;
        if !visible {
            self.pending = None;
            return;
        }
        if refresh {
            self.generation += 1;
            let mut state = Diagnostics::pending(
                self.window.clone(),
                host.filter(|_| connected).map(Path::to_owned),
            );
            state.connected = connected;
            state.set_rows(ui);
            r4::project(ui);
            ui.set_release_diagnostics_ready(false);
            self.pending = Some(state);
        }
        if let Some((generation, worker)) = &self.running {
            match worker.try_recv() {
                Ok(result) if *generation == self.generation => {
                    result.publish(ui);
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) if *generation == self.generation => {
                    self.show_worker_failure(ui, host);
                }
                Err(TryRecvError::Disconnected) => {}
            }
            self.running = None;
        }
        if let Some(mut pending) = self.pending.take() {
            let (tx, rx) = mpsc::channel();
            let worker = std::thread::Builder::new().name("release-diagnostics".into()).spawn(move || {
                pending.verify();
                let _ = tx.send(pending);
            });
            if worker.is_ok() {
                self.running = Some((self.generation, rx));
            } else {
                self.show_worker_failure(ui, host);
            }
        }
    }

    fn show_worker_failure(&self, ui: &AppWindow, host: Option<&Path>) {
        let mut state = Diagnostics::pending(
            self.window.clone(),
            host.filter(|_| self.connected).map(Path::to_owned),
        );
        state.connected = self.connected;
        state.verdict = "Проверка файлов не завершилась. Откройте раздел ещё раз.".into();
        state.publish(ui);
    }
}
