use super::*;
use crate::release_diagnostics::Inspector;
use fractal_release::hash::sha256_bytes;
use std::{collections::BTreeMap, fs, path::Path};

struct Kit {
    dir: FixtureHome,
    window: PathBuf,
    host: PathBuf,
    manifest: PathBuf,
    digest: String,
}

impl Kit {
    fn new(id: &str) -> Self {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
        fs::create_dir_all(&target).unwrap();
        let dir = FixtureHome(target.canonicalize().unwrap().join(new_id("release-diag")));
        fs::create_dir(&dir.0).unwrap();
        fs::create_dir(dir.0.join("bin")).unwrap();
        let window = dir.0.join("bin/fractal-window.exe");
        let host = dir.0.join("bin/fractal.exe");
        let manifest = dir.0.join("release.json");
        fs::write(&window, id).unwrap();
        fs::write(&host, b"host").unwrap();
        let passport = serde_json::json!({
            "release_id": id, "source": "a".repeat(40),
            "artifacts": [
                {"path":"bin/fractal-window.exe","bytes":id.len(),"sha256":sha256_bytes(id.as_bytes())},
                {"path":"bin/fractal.exe","bytes":4,"sha256":sha256_bytes(b"host")}
            ]
        });
        // Whitespace is part of the passport's identity.
        let bytes = format!("{}\r\n", serde_json::to_string_pretty(&passport).unwrap());
        fs::write(&manifest, &bytes).unwrap();
        Self { dir, window, host, manifest, digest: sha256_bytes(bytes.as_bytes()) }
    }

    fn rows(&self, ui: &AppWindow, host: Option<&Path>) -> BTreeMap<String, String> {
        let mut inspector = Inspector::new(Some(self.window.clone()));
        inspect_rows(&mut inspector, ui, host, true)
    }
}

fn inspect_rows(inspector: &mut Inspector, ui: &AppWindow, host: Option<&Path>, connected: bool) -> BTreeMap<String, String> {
    let shell = ui.global::<Shell>();
    shell.set_overlay("settings".into());
    shell.set_settings_section("diag".into());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        inspector.update(ui, host, connected);
        if ui.get_release_diagnostics_ready() { break; }
        assert!(Instant::now() < deadline, "file inspection did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    shell.get_release_diagnostics().iter()
        .map(|r| (r.id.to_string(), r.detail.to_string())).collect()
}

#[test]
fn each_window_uses_its_own_passport_and_rejects_an_identical_host_at_another_path() {
    Headless::install();
    let ui = AppWindow::new().unwrap();
    r4::bind(&ui);
    let shell = ui.global::<Shell>();
    shell.set_overlay("settings".into());
    shell.invoke_settings_nav("diag".into());
    assert_eq!(shell.get_settings_section(), "diag");

    let a = Kit::new("one");
    let b = Kit::new("two");
    assert_ne!(a.digest, b.digest);
    for (kit, other) in [(&a, &b), (&b, &a)] {
        let rows = kit.rows(&ui, Some(&kit.host));
        assert_eq!(rows["manifest"], kit.manifest.display().to_string());
        assert_eq!(rows["sha256"], kit.digest);
        assert!(rows["verdict"].contains("принадлежат"));
        for (role, path) in [("window", &kit.window), ("host", &kit.host)] {
            assert_eq!(rows[role].lines().next().unwrap(), path.to_str().unwrap());
            assert!(rows[role].contains("байты совпадают"));
        }
        let mixed = kit.rows(&ui, Some(&other.host));
        assert_eq!(mixed["sha256"], kit.digest);
        assert_eq!(mixed["host"].lines().next().unwrap(), other.host.to_str().unwrap());
        assert!(mixed["window"].contains("байты совпадают"));
        assert!(mixed["host"].contains("Путь не указан"));
        assert!(mixed["verdict"].contains("другой host"));
    }

    let legacy = a.rows(&ui, None);
    assert_eq!(legacy["host"], "Нет наблюдения от host");
    assert!(legacy["verdict"].contains("не сообщил свой путь"));
}

#[test]
fn same_size_substitution_is_reported_for_the_exact_file_and_keeps_the_passport_digest() {
    Headless::install();
    let ui = AppWindow::new().unwrap();
    let kit = Kit::new("one");
    for (path, changed, original, role, other) in [
        (&kit.window, "ONE", "one", "window", "host"),
        (&kit.host, "HOST", "host", "host", "window"),
    ] {
        fs::write(path, changed).unwrap();
        let rows = kit.rows(&ui, Some(&kit.host));
        assert!(rows[role].contains("байты отличаются"));
        assert!(rows[other].contains("байты совпадают"));
        assert!(rows["verdict"].contains("Байты файла отличаются"));
        assert_eq!(rows["sha256"], kit.digest);
        fs::write(path, original).unwrap();
    }
    // A failed declaration for the window cannot establish a host path match.
    fs::write(&kit.window, "ONE").unwrap();
    let wrong_role = kit.rows(&ui, Some(&kit.window));
    assert!(wrong_role["host"].contains("Путь не указан"));
    assert!(wrong_role["window"].contains("байты отличаются"));
}

#[test]
fn malformed_and_missing_passports_keep_process_paths_and_distinct_results() {
    Headless::install();
    let ui = AppWindow::new().unwrap();
    let kit = Kit::new("one");
    let mut inspector = Inspector::new(Some(kit.window.clone()));
    fs::write(&kit.manifest, b"invalid").unwrap();
    let broken = inspect_rows(&mut inspector, &ui, Some(&kit.host), true);
    assert_eq!(broken["sha256"], sha256_bytes(b"invalid"));
    assert!(broken["verdict"].contains("некорректный JSON"));
    fs::remove_file(&kit.manifest).unwrap();
    // Projecting an already observed result cannot reread the filesystem.
    for _ in 0..3 {
        r4::project(&ui);
        assert_eq!(inspect_rows(&mut inspector, &ui, Some(&kit.host), true), broken);
    }
    ui.global::<Shell>().set_overlay("".into());
    inspector.update(&ui, Some(&kit.host), true);
    let missing = inspect_rows(&mut inspector, &ui, Some(&kit.host), true);
    assert_eq!(missing["sha256"], "Нет данных");
    assert!(missing["verdict"].contains("отсутствует"));
    assert_eq!(broken["window"], missing["window"]);
    assert_eq!(broken["host"], missing["host"]);
}

#[test]
fn missing_passport_still_allows_the_composer_to_send_to_the_serving_peer() {
    Headless::install();
    let ui = AppWindow::new().unwrap();
    let kit = Kit::new("one");
    let mut fixture = ViewerFixture::at(kit.dir.0.join("chat-home"));
    let host = fixture.ui.client.host_executable.clone();
    // This IPC fixture serves from the test process, not a sibling fractal.exe.
    assert_eq!(host, Some(std::env::current_exe().unwrap()));
    fs::remove_file(&kit.manifest).unwrap();
    let rows = kit.rows(&ui, host.as_deref());
    assert!(rows["verdict"].contains("отсутствует"));
    let session = fixture.ui.active_id().unwrap();
    let config = fixture.ui.desk.config.entry(session.clone()).or_default();
    config.known = true;
    config.revision = Some(0);
    let commands = fixture.commands.clone();
    let responder = fixture.respond(OP_CHAT_SEND, fixture.ui.snapshot.clone());
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    ui.global::<Shell>().set_overlay("".into());
    let message = "обычное сообщение после проверки";
    ui.global::<ChatState>().invoke_submit(message.into());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !commands.lock().unwrap().iter().any(|c| c.op == OP_CHAT_SEND) {
        state.borrow_mut().poll_host();
        assert!(Instant::now() < deadline, "{}", state.borrow().status);
        std::thread::sleep(Duration::from_millis(5));
    }
    responder.join().unwrap();
    let commands = commands.lock().unwrap();
    let sends: Vec<_> = commands.iter().filter(|c| c.op == OP_CHAT_SEND).collect();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].target["session_id"], session);
    assert_eq!(sends[0].payload["text"], message);
}

#[test]
fn reopening_checks_new_bytes_and_closing_the_endpoint_invalidates_the_pair() {
    use crate::release_diagnostics::Inspector;

    Headless::install();
    let ui = AppWindow::new().unwrap();
    r4::bind(&ui);
    let kit = Kit::new("reopen");
    let mut view = Inspector::new(Some(kit.window.clone()));
    let shell = ui.global::<Shell>();
    let rows = |view: &mut Inspector, online| {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            view.update(&ui, Some(&kit.host), online);
            if ui.get_release_diagnostics_ready() { break; }
            assert!(Instant::now() < until, "diagnostics worker did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        shell.get_release_diagnostics().iter().map(|row| (row.id.to_string(), row.detail.to_string()))
            .collect::<BTreeMap<_, _>>()
    };
    shell.set_overlay("settings".into());
    shell.invoke_settings_nav("diag".into());
    assert_eq!(rows(&mut view, true)["sha256"], kit.digest);

    shell.set_overlay("".into());
    view.update(&ui, Some(&kit.host), true);
    let mut changed = fs::read(&kit.manifest).unwrap();
    changed.push(b' ');
    fs::write(&kit.manifest, &changed).unwrap();
    shell.set_overlay("settings".into());
    assert_eq!(rows(&mut view, true)["sha256"], sha256_bytes(&changed));

    // Reopen, then lose the endpoint while this check may still be hashing.
    shell.set_overlay("".into());
    view.update(&ui, Some(&kit.host), true);
    shell.set_overlay("settings".into());
    view.update(&ui, Some(&kit.host), true);
    let offline = rows(&mut view, false);
    assert!(offline["host"].contains("закрыто"), "{offline:?}");
    assert!(offline["verdict"].contains("закрыто"), "{offline:?}");
}
