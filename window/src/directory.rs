use super::*;
use fractal_execution::bounded::{existing_directory, read_utf8_limited, ReadFault};
use fractal_execution::instructions::{PROJECT_FILE, PROJECT_LIMIT};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};

pub(super) struct Observation {
    project: String,
    path: String,
    disk: Option<Receiver<(String, String)>>,
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn git_fact(root: &Path) -> String {
    let dir = root.join(".git");
    let metadata = match std::fs::symlink_metadata(&dir) {
        Ok(value) => value,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return "В этой папке нет .git.".into(),
        Err(e) => return format!("Не удалось прочитать .git: {e}"),
    };
    if !metadata.is_dir() {
        return match read_utf8_limited(&dir, 4096) {
            Ok(text) if text.starts_with("gitdir: ") => "Связанный рабочий каталог Git. Его отдельное хранилище не открывалось.".into(),
            _ => "Вход .git недоступен как обычный каталог Git.".into(),
        };
    }
    let head = match read_utf8_limited(&dir.join("HEAD"), 4096) {
        Ok(text) => text,
        Err(e) => return format!("Не удалось прочитать .git/HEAD: {}", e.message()),
    };
    let value = head.trim();
    if oid(value) { return format!("Отсоединённый HEAD · {value}"); }
    match value.strip_prefix("ref: refs/heads/") {
        Some(name) if !name.is_empty() && !name.contains(['\\', ':']) && !name.chars().any(char::is_control)
            && name.split('/').all(|c| !c.is_empty() && c != "." && c != "..") => {
            let reference = format!("refs/heads/{name}");
            let commit = match read_utf8_limited(&dir.join(&reference), 4096) {
                Ok(value) => Some(value.trim().to_owned()).filter(|v| oid(v)),
                Err(ReadFault::NotFound) => read_utf8_limited(&dir.join("packed-refs"), 256 * 1024).ok().and_then(|text|
                    text.lines().filter_map(|line| line.split_once(' ')).find(|(hash, r)| *r == reference && oid(hash))
                        .map(|(hash, _)| hash.to_owned())),
                Err(_) => None,
            };
            commit.map_or_else(|| format!("Ветка {name}"), |sha| format!("Ветка {name} · {sha}"))
        }
        _ => "HEAD не содержит имени ветки или идентификатора коммита.".into(),
    }
}

fn disk_facts(root: &Path) -> (String, String) {
    let root = match existing_directory(root) {
        Ok(root) => root,
        Err(error) => {
            let detail = format!("Каталог недоступен: {error}");
            return (detail.clone(), detail);
        }
    };
    let passport = match read_utf8_limited(&root.join(PROJECT_FILE), PROJECT_LIMIT) {
        Ok(text) if text.trim().is_empty() => "Файл пуст.".into(),
        Ok(text) => text,
        Err(ReadFault::NotFound) => "В этой папке нет fractal.md.".into(),
        Err(e) => format!("Не удалось прочитать fractal.md: {}", e.message()),
    };
    (git_fact(&root), passport)
}

impl Ui {
    pub(super) fn open_directory(&mut self, ui: &AppWindow, path: &str) {
        // Navigation supplies a registered project path, never a free-form file address.
        let project = if self.desk.project_catalogue_loaded() {
            self.desk.projects.iter().find(|p| p.path == path).map(|p| (&p.id, &p.name))
        } else {
            self.state.projects.iter().find(|p| p.path == path).map(|p| (&p.id, &p.name))
        };
        let Some((id, name)) = project.filter(|_| !path.is_empty() && Path::new(path).is_absolute()) else { return; };
        let shell = ui.global::<Shell>();
        if shell.get_overlay().as_str() == "directory" && self.directory.as_ref().is_some_and(|p| p.path == path && p.disk.is_some()) { return; }
        let (tx, rx) = mpsc::channel();
        let root = PathBuf::from(path);
        let spawn = std::thread::Builder::new().name("directory-observation".into()).spawn(move || {
            let _ = tx.send(disk_facts(&root));
        });
        self.directory = Some(Observation { project: id.clone(), path: path.into(), disk: spawn.ok().map(|_| rx) });
        ui.set_directory_title(if name.is_empty() { path } else { name }.into());
        ui.set_directory_path(path.into());
        let waiting = if self.directory.as_ref().is_some_and(|p| p.disk.is_some()) { "Чтение…" } else { "Чтение недоступно." };
        ui.set_directory_git(waiting.into());
        ui.set_directory_passport(waiting.into());
        shell.set_overlay("directory".into());
        self.sync_directory(ui);
    }

    fn directory_sessions(&self, id: &str) -> BTreeMap<String, DirectorySession> {
        let mut rows = BTreeMap::new();
        for row in self.desk.sessions.iter().filter(|s| s.project_id.as_deref() == Some(id)) {
            if self.state.session(&row.id).is_some()
                && self.state.project_of_session(&row.id).is_none_or(|p| p.id != id) { continue; }
            rows.insert(row.id.clone(), DirectorySession { id: row.id.clone().into(),
                title: if row.title.is_empty() { "Беседа".into() } else { row.title.clone().into() }, provider: row.provider.clone().into() });
        }
        if let Some(project) = self.state.projects.iter().find(|p| p.id == id) {
            for s in &project.sessions {
                rows.insert(s.id.clone(), DirectorySession { id: s.id.clone().into(),
                    title: s.display_title().into(), provider: s.provider.clone().into() });
            }
        }
        rows
    }

    pub(super) fn open_directory_session(&mut self, ui: &AppWindow, id: &str) {
        if ui.global::<Shell>().get_overlay().as_str() != "directory" { return; }
        let Some(folder) = &self.directory else { return; };
        if !self.directory_sessions(&folder.project).contains_key(id) { return; }
        ui.global::<Shell>().set_overlay("".into());
        self.select_session(id);
        self.sync(ui);
    }

    pub(super) fn sync_directory(&mut self, ui: &AppWindow) {
        if ui.global::<Shell>().get_overlay().as_str() != "directory" {
            self.directory = None;
            return;
        }
        let Some(folder) = &mut self.directory else { return; };
        if let Some(rx) = &folder.disk {
            match rx.try_recv() {
                Ok((git, passport)) => { ui.set_directory_git(git.into()); ui.set_directory_passport(passport.into()); folder.disk = None; }
                Err(mpsc::TryRecvError::Disconnected) => {
                    ui.set_directory_git("Чтение прервано.".into()); ui.set_directory_passport("Чтение прервано.".into()); folder.disk = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let (project, path) = (folder.project.clone(), folder.path.clone());
        let sessions = self.directory_sessions(&project);
        let mut works = self.state.works.iter().filter(|w| w.project_id == project
            || (w.project_id.is_empty() && if w.project_root.is_empty() {
                sessions.contains_key(&w.session_id)
            } else { Path::new(&w.project_root) == Path::new(&path) })).collect::<Vec<_>>();
        works.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms).then(a.work_id.cmp(&b.work_id)));
        let works = works.into_iter().map(|work| {
            let can_open = sessions.contains_key(&work.session_id);
            let result = if work.result_text.is_empty() { &work.primary_final_text } else { &work.result_text };
            let next = work.facts.iter().find(|f| matches!(f.label.trim().to_lowercase().as_str(),
                "следующий шаг" | "next_step" | "next action") && !f.value.trim().is_empty()).map(|f| f.value.as_str())
                .unwrap_or(if work.needs_human && can_open { "Открыть беседу для решения." }
                    else if !result.is_empty() && can_open { "Посмотреть результат в беседе." } else { "в записи не указан." });
            DirectoryWork { id: work.work_id.clone().into(), session_id: if can_open { work.session_id.clone().into() } else { "".into() },
                goal: if work.goal.is_empty() { work.work_id.clone().into() } else { short_chars(&work.goal, 600).into() },
                criteria: if work.criteria.is_empty() { "в записи не указан.".into() } else { short_chars(&work.criteria, 1200).into() },
                stage: if work.stage_label.is_empty() { work.stage.clone().into() } else { work.stage_label.clone().into() },
                next_step: next.into(), result: short_chars(result, 1200).into() }
        }).collect::<Vec<_>>();
        if !ui.get_directory_works().iter().eq(works.iter().cloned()) { ui.set_directory_works(ModelRc::new(VecModel::from(works))); }
        let sessions = sessions.into_values().collect::<Vec<_>>();
        if !ui.get_directory_sessions().iter().eq(sessions.iter().cloned()) { ui.set_directory_sessions(ModelRc::new(VecModel::from(sessions))); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitfile_and_large_passport_keep_the_read_inside_the_registered_directory() {
        let root = std::env::temp_dir().join(new_id("fractal-dir-reader"));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join(".git"), "gitdir: ../outside").unwrap();
        std::fs::write(root.join(PROJECT_FILE), vec![b'x'; PROJECT_LIMIT + 1]).unwrap();
        let (git, passport) = disk_facts(&root);
        assert!(git.contains("Связанный рабочий каталог"));
        assert!(passport.contains("Не удалось прочитать"));
        std::fs::remove_dir_all(&root).unwrap();
        assert!(disk_facts(&root).0.contains("Каталог недоступен"));
    }
}
