use super::jobs::InstallMessage;
use super::*;
use crate::config::Config;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn app_with_sources(root: &Path) -> App {
    let cfg = Config {
        sources: vec![
            Source::new(Kind::Skill, root.join("skills").to_string_lossy()),
            Source::new(Kind::Agent, root.join("agents").to_string_lossy()),
        ],
        ..Config::default()
    };
    App::new(cfg, root.join("config.toml"), Vec::new(), String::new())
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn create_skill(dir: &Path, name: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name}\n---\n"),
    )
    .unwrap();
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.on_key(key(KeyCode::Char(ch)));
    }
}

#[test]
fn text_input_handles_utf8() {
    let mut input = TextInput::default();
    input.insert('a');
    input.insert('é');
    input.insert('b');
    assert_eq!(input.value, "aéb");
    assert_eq!(input.cursor, 3);
    input.left();
    input.backspace();
    assert_eq!(input.value, "ab");
    assert_eq!(input.cursor, 1);
    input.end();
    input.right();
    assert_eq!(input.cursor, 2);
    input.home();
    input.right();
    assert_eq!(input.cursor, 1);
    input.delete();
    assert_eq!(input.value, "a");
    input.clear();
    assert_eq!(input.value, "");
    assert_eq!(input.cursor, 0);
}

#[test]
fn search_filters_and_escape_restores() {
    let dir = tempfile::tempdir().unwrap();
    let skills = dir.path().join("skills").join("deploy");
    fs::create_dir_all(&skills).unwrap();
    fs::write(
        skills.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploy services\n---\n",
    )
    .unwrap();
    let agents = dir.path().join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("reviewer.md"),
        "---\nname: reviewer\ndescription: Reviews code\n---\n",
    )
    .unwrap();

    let mut app = app_with_sources(dir.path());
    assert_eq!(app.filtered.len(), 2);

    app.on_key(key(KeyCode::Char('/')));
    assert_eq!(app.mode, Mode::Search);
    type_text(&mut app, "deploy");
    assert_eq!(app.filtered.len(), 1);
    assert_eq!(app.current().unwrap().name, "deploy");
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.mode, Mode::Normal);
    assert_eq!(app.filtered.len(), 2);
    assert!(app.query.is_empty());

    app.on_key(key(KeyCode::Char('/')));
    type_text(&mut app, "review");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.query, "review");
    assert_eq!(app.filtered.len(), 1);
    assert_eq!(app.current().unwrap().name, "reviewer");
}

#[test]
fn ctrl_h_and_ctrl_l_move_between_search_and_preview() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join("skills").join("deploy");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploy services\n---\n",
    )
    .unwrap();
    let mut app = app_with_sources(dir.path());
    app.preview_max_scroll = 20;

    app.on_key(key(KeyCode::Char('/')));
    type_text(&mut app, "deploy");
    assert_eq!(app.focus, Focus::Search);

    let selected = app.selected;
    app.on_key(ctrl(KeyCode::Char('L')));
    assert_eq!(app.mode, Mode::Normal);
    assert_eq!(app.focus, Focus::Preview);
    assert_eq!(app.selected, selected);
    app.on_key(key(KeyCode::Char('j')));
    assert_eq!(app.preview_scroll, 1);
    assert_eq!(app.selected, selected);

    // Terminal.app reports Ctrl-H as Backspace.
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(app.mode, Mode::Search);
    assert_eq!(app.focus, Focus::Search);
    assert_eq!(app.input.value, "deploy");
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.focus, Focus::List);

    app.on_key(ctrl(KeyCode::Right));
    assert_eq!(app.focus, Focus::Preview);
    app.on_key(key(KeyCode::Char('t')));
    assert!(!app.show_preview);
    assert_eq!(app.focus, Focus::List);

    app.on_key(key(KeyCode::Backspace));
    assert_eq!(app.mode, Mode::Search);
}

#[test]
fn keymap_sequences_drive_navigation() {
    let dir = tempfile::tempdir().unwrap();
    let agents = dir.path().join("agents");
    fs::create_dir_all(&agents).unwrap();
    for name in ["alpha", "beta", "gamma"] {
        fs::write(
            agents.join(format!("{name}.md")),
            format!("---\nname: {name}\ndescription: {name}\n---\n"),
        )
        .unwrap();
    }
    let mut app = app_with_sources(dir.path());
    assert_eq!(app.filtered.len(), 3);
    app.on_key(key(KeyCode::Char('j')));
    assert_eq!(app.selected, 1);
    app.on_key(key(KeyCode::Char('G')));
    assert_eq!(app.selected, 2);
    app.on_key(key(KeyCode::Char('g')));
    app.on_key(key(KeyCode::Char('g')));
    assert_eq!(app.selected, 0);
    app.on_key(key(KeyCode::Char('2')));
    assert_eq!(app.kind_filter, Some(Kind::Agent));
    assert_eq!(app.filtered.len(), 3);
    app.on_key(key(KeyCode::Char('0')));
    assert_eq!(app.kind_filter, None);
}

#[test]
fn arrow_keys_navigate_alongside_vim_keys() {
    let dir = tempfile::tempdir().unwrap();
    let agents = dir.path().join("agents");
    fs::create_dir_all(&agents).unwrap();
    for name in ["alpha", "bravo", "charlie", "delta", "echo"] {
        fs::write(
            agents.join(format!("{name}.md")),
            format!("---\nname: {name}\ndescription: {name}\n---\n"),
        )
        .unwrap();
    }
    let mut app = app_with_sources(dir.path());
    app.list_height = 2;
    assert_eq!(app.filtered.len(), 5);

    app.on_key(key(KeyCode::Down));
    assert_eq!(app.selected, 1);
    app.on_key(key(KeyCode::Down));
    assert_eq!(app.selected, 2);
    app.on_key(key(KeyCode::Up));
    assert_eq!(app.selected, 1);
    app.on_key(key(KeyCode::End));
    assert_eq!(app.selected, 4);
    app.on_key(key(KeyCode::Home));
    assert_eq!(app.selected, 0);
    app.on_key(key(KeyCode::PageDown));
    assert_eq!(app.selected, 1);
    app.on_key(key(KeyCode::PageUp));
    assert_eq!(app.selected, 0);

    // Vim keys still work on the same state.
    app.on_key(key(KeyCode::Char('j')));
    assert_eq!(app.selected, 1);
}

#[test]
fn create_form_writes_asset_and_selects_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    assert!(app.assets.is_empty());

    app.on_key(key(KeyCode::Char('a')));
    assert_eq!(app.mode, Mode::Form);
    type_text(&mut app, "new-skill");
    app.on_key(key(KeyCode::Tab));
    type_text(&mut app, "Does new things");
    app.on_key(key(KeyCode::Enter));

    assert_eq!(app.mode, Mode::Normal);
    assert_eq!(app.assets.len(), 1);
    assert_eq!(app.current().unwrap().name, "new-skill");
    assert_eq!(app.current().unwrap().kind, Kind::Skill);
    assert!(app.current().unwrap().path.ends_with("new-skill/SKILL.md"));
}

#[test]
fn create_form_requires_description_and_reports_errors() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    app.on_key(key(KeyCode::Char('a')));
    type_text(&mut app, "valid-name");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.mode, Mode::Form);
    assert_eq!(
        app.form.as_ref().unwrap().error.as_deref(),
        Some("description is required")
    );
}

#[test]
fn commands_change_filters_and_sort() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    app.run_command("filter agents");
    assert_eq!(app.kind_filter, Some(Kind::Agent));
    app.run_command("filter all");
    assert_eq!(app.kind_filter, None);
    app.run_command("sort name");
    assert_eq!(app.sort, SortMode::Name);
    app.run_command("theme mono");
    assert_eq!(app.theme_preset_override.as_deref(), Some("mono"));
    app.run_command("nope");
    assert!(
        app.status
            .as_ref()
            .unwrap()
            .text
            .contains("Unknown command")
    );
}

#[test]
fn creating_while_filtered_reveals_the_new_asset() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    app.query = "no-such-asset".into();
    app.recompute();
    assert!(app.filtered.is_empty());

    app.on_key(key(KeyCode::Char('a')));
    type_text(&mut app, "fresh-skill");
    app.on_key(key(KeyCode::Tab));
    type_text(&mut app, "Freshly created");
    app.on_key(key(KeyCode::Enter));

    assert_eq!(app.mode, Mode::Normal);
    assert!(app.query.is_empty());
    assert_eq!(app.current().unwrap().name, "fresh-skill");
}

#[test]
fn multiple_integrations_require_an_explicit_destination() {
    let cfg = Config {
        sources: vec![
            Source::new(Kind::Skill, "~/.omp/agent/skills"),
            Source::new(Kind::Skill, "~/.claude/skills"),
            Source::new(Kind::Skill, "~/.config/opencode/skills"),
        ],
        ..Config::default()
    };
    let mut create = Form::new(&cfg, Kind::Skill);
    assert!(create.picker.pos.is_none());
    assert!(create.source(&cfg).is_none());
    create.focus = FormField::Source;
    create.cycle(&cfg, 1);
    assert!(create.picker.pos.is_some());
    assert_eq!(create.source(&cfg).unwrap().path, "~/.omp/agent/skills");

    let mut install = InstallForm::new(&cfg, Kind::Skill);
    assert!(install.picker.pos.is_none());
    assert!(install.source(&cfg).is_none());
    install.focus = InstallField::Source;
    install.cycle(&cfg, 1);
    assert!(install.picker.pos.is_some());
    assert_eq!(install.source(&cfg).unwrap().path, "~/.omp/agent/skills");
}

#[test]
fn install_form_queues_a_git_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    app.on_key(key(KeyCode::Char('i')));
    assert_eq!(app.mode, Mode::Install);
    type_text(&mut app, "owner/repo");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.mode, Mode::Normal);
    match app.take_effect() {
        Some(Effect::Install(request)) => {
            assert_eq!(request.url, "owner/repo");
            assert_eq!(request.kind, Kind::Skill);
            assert_eq!(request.dest, dir.path().join("skills"));
        }
        other => panic!("expected install effect, got {other:?}"),
    }
}

#[test]
fn install_command_prefills_url_and_kind() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    app.run_command("install https://github.com/owner/repo/tree/main/skills/x agent");
    assert_eq!(app.mode, Mode::Install);
    let form = app.install.as_ref().unwrap();
    assert_eq!(
        form.url.value,
        "https://github.com/owner/repo/tree/main/skills/x"
    );
    assert_eq!(form.kind, Kind::Agent);
    assert_eq!(form.source(&app.cfg).unwrap().kind, Kind::Agent);
}

#[test]
fn failed_install_reopens_the_form_with_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    app.on_key(key(KeyCode::Char('i')));
    type_text(&mut app, "owner/repo");
    app.on_key(key(KeyCode::Enter));
    assert!(matches!(app.take_effect(), Some(Effect::Install(_))));
    app.after_install(Err("clone failed".into()));
    assert_eq!(app.mode, Mode::Install);
    let form = app.install.as_ref().unwrap();
    assert_eq!(form.url.value, "owner/repo");
    assert_eq!(form.error.as_deref(), Some("clone failed"));
}

#[test]
fn successful_install_closes_the_progress_modal() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join("skills").join("demo");
    fs::create_dir_all(&skill).unwrap();
    let path = skill.join("SKILL.md");
    fs::write(&path, "---\nname: demo\ndescription: Demo\n---\n").unwrap();
    let mut app = app_with_sources(dir.path());
    app.mode = Mode::InstallProgress;
    app.after_install(Ok(install::Installed {
        path: path.clone(),
        kind: Kind::Skill,
        name: "demo".into(),
        files: 1,
    }));
    assert_eq!(app.mode, Mode::Normal);
    assert!(app.install_job.is_none());
}

#[test]
fn ctrl_c_in_install_progress_cancels_instead_of_quitting() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    let (sender, receiver) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    app.install_job = Some(InstallJob {
        receiver,
        progress: install::Progress::start("cloning owner/repo"),
        started: Instant::now(),
        spinner: 0,
        target: "owner/repo".into(),
        cancel: Arc::clone(&cancel),
    });
    app.mode = Mode::InstallProgress;

    app.on_key(ctrl(KeyCode::Char('c')));
    assert!(!app.quit);
    assert!(cancel.load(Ordering::Relaxed));
    assert_eq!(app.mode, Mode::InstallProgress);

    sender.send(InstallMessage::Cancelled).unwrap();
    app.tick();
    assert_eq!(app.mode, Mode::Normal);
    assert!(app.install_job.is_none());
    assert!(
        app.status
            .as_ref()
            .is_some_and(|status| status.text.contains("cancelled"))
    );
}

fn ctrl(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::CONTROL)
}

fn wait_for_save(app: &mut App) {
    for _ in 0..500 {
        app.tick();
        if !app.saving {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("background save did not finish");
}

#[test]
fn inline_editor_saves_changes() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join("skills").join("demo");
    fs::create_dir_all(&skill).unwrap();
    let path = skill.join("SKILL.md");
    fs::write(
        &path,
        "---\nname: demo\ndescription: Demo skill\n---\n\n# Demo\n",
    )
    .unwrap();
    let mut app = app_with_sources(dir.path());
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.mode, Mode::Edit);
    assert!(app.editor.is_some());

    app.on_key(key(KeyCode::Char('X')));
    assert!(app.editor.as_ref().unwrap().dirty);
    app.on_key(ctrl(KeyCode::Char('s')));
    wait_for_save(&mut app);
    assert!(!app.editor.as_ref().unwrap().dirty);
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved.starts_with('X'), "{saved:?}");
    assert!(saved.ends_with('\n'));

    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.mode, Mode::Normal);
    assert!(app.editor.is_none());
    assert_eq!(app.current().unwrap().name, "demo");
}

#[test]
fn inline_editor_refuses_to_overwrite_external_changes() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join("skills").join("demo");
    fs::create_dir_all(&skill).unwrap();
    let path = skill.join("SKILL.md");
    let original = "---\nname: demo\ndescription: Demo\n---\n";
    let external = "---\nname: demo\ndescription: External\n---\n";
    fs::write(&path, original).unwrap();

    let mut app = app_with_sources(dir.path());
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Char('X')));
    fs::write(&path, external).unwrap();
    app.on_key(ctrl(KeyCode::Char('s')));
    wait_for_save(&mut app);
    assert_eq!(fs::read_to_string(&path).unwrap(), external);
    assert!(app.editor.as_ref().unwrap().dirty);
}

#[test]
fn inline_editor_discard_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join("skills").join("demo");
    fs::create_dir_all(&skill).unwrap();
    let path = skill.join("SKILL.md");
    let original = "---\nname: demo\ndescription: Demo\n---\n";
    fs::write(&path, original).unwrap();

    let mut app = app_with_sources(dir.path());
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Char('Y')));
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.mode, Mode::Edit);
    assert!(app.discard_prompt);

    app.on_key(key(KeyCode::Char('n')));
    assert!(!app.discard_prompt);
    assert_eq!(app.mode, Mode::Edit);

    app.on_key(key(KeyCode::Esc));
    assert!(app.discard_prompt);
    app.on_key(key(KeyCode::Char('y')));
    assert_eq!(app.mode, Mode::Normal);
    assert!(app.editor.is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn inline_editor_undo_and_redo() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join("skills").join("demo");
    fs::create_dir_all(&skill).unwrap();
    let path = skill.join("SKILL.md");
    let original = "---\nname: demo\ndescription: Demo\n---\n";
    fs::write(&path, original).unwrap();

    let mut app = app_with_sources(dir.path());
    app.on_key(key(KeyCode::Enter));
    app.on_key(key(KeyCode::Char('X')));
    app.on_key(ctrl(KeyCode::Char('z')));
    app.on_key(ctrl(KeyCode::Char('s')));
    wait_for_save(&mut app);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    app.on_key(ctrl(KeyCode::Char('r')));
    app.on_key(ctrl(KeyCode::Char('s')));
    wait_for_save(&mut app);
    assert!(fs::read_to_string(&path).unwrap().starts_with('X'));
}

#[test]
fn content_search_and_duplicate_detection() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join("skills").join("demo");
    fs::create_dir_all(&skill).unwrap();
    let content = "---\nname: demo\ndescription: Demo asset\n---\n\nRun the migration checklist.\n";
    fs::write(skill.join("SKILL.md"), content).unwrap();
    let agents = dir.path().join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(agents.join("demo.md"), content).unwrap();

    let mut app = app_with_sources(dir.path());
    assert_eq!(app.assets.len(), 2);
    assert_eq!(app.duplicate_paths().len(), 1);
    let current = app.current().unwrap().clone();
    assert_eq!(app.duplicate_count(&current), 1);

    app.query = "migration".into();
    app.recompute();
    assert!(app.filtered.is_empty());

    app.on_key(key(KeyCode::Char('F')));
    assert!(app.content_search);
    assert_eq!(app.filtered.len(), 2);
    app.on_key(key(KeyCode::Char('F')));
    assert!(!app.content_search);
    assert!(app.filtered.is_empty());
}

#[test]
fn add_source_modal_persists_and_rescans() {
    let dir = tempfile::tempdir().unwrap();
    let extra = dir.path().join("extra-skills");
    create_skill(&extra.join("fresh"), "fresh");
    let mut app = app_with_sources(dir.path());

    app.on_key(key(KeyCode::Char('A')));
    assert_eq!(app.mode, Mode::Source);
    type_text(&mut app, &extra.to_string_lossy());
    app.on_key(key(KeyCode::Enter));

    assert_eq!(app.mode, Mode::Normal);
    assert!(
        app.cfg
            .sources
            .iter()
            .any(|source| source.resolved() == extra && source.kind == Kind::Skill)
    );
    assert!(app.assets.iter().any(|asset| asset.name == "fresh"));
    assert!(config::sources_path(&app.config_path).exists());
}

#[test]
fn add_source_modal_rejects_missing_folder() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    app.on_key(key(KeyCode::Char('A')));
    type_text(&mut app, "/definitely/not/here");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.mode, Mode::Source);
    assert!(
        app.source_form
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("not a directory")
    );
}

#[test]
fn sources_tab_lists_configured_sources() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_with_sources(dir.path());
    app.on_key(key(KeyCode::Char('6')));
    assert_eq!(app.view, View::Sources);
    assert_eq!(app.mode, Mode::Normal);
    let rows = app.source_rows();
    assert!(
        rows.iter()
            .any(|row| row.kind == Kind::Skill && row.path.ends_with("skills"))
    );
    assert_eq!(app.source_count(), rows.len());

    app.query = "agent".into();
    app.recompute();
    assert!(app.source_rows().iter().all(|row| row.kind == Kind::Agent));

    app.on_key(key(KeyCode::Char('0')));
    assert_eq!(app.view, View::Assets);
}

#[test]
fn keymap_editor_rebinds_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("config.toml"),
        "[behavior]\nscan_depth = 2\n",
    )
    .unwrap();
    let mut app = app_with_sources(dir.path());

    app.on_key(key(KeyCode::Char('g')));
    app.on_key(key(KeyCode::Char('k')));
    assert_eq!(app.mode, Mode::Keymap);
    assert!(app.keymap_editor.is_some());

    app.on_key(key(KeyCode::Enter));
    assert!(app.keymap_editor.as_ref().unwrap().capturing);
    app.on_key(key(KeyCode::Char('X')));
    assert_eq!(app.keys.keys_for(Action::Quit).as_deref(), Some("X"));
    assert!(config::keys_path(&app.config_path).exists());

    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.mode, Mode::Normal);
    let (cfg, _) = config::load(&app.config_path).unwrap();
    assert_eq!(cfg.keys.get("quit").map(String::as_str), Some("X"));
}

#[test]
fn delete_confirmation_moves_to_trash() {
    let dir = tempfile::tempdir().unwrap();
    let agents = dir.path().join("agents");
    fs::create_dir_all(&agents).unwrap();
    let path = agents.join("victim.md");
    fs::write(&path, "---\nname: victim\ndescription: x\n---\n").unwrap();
    let mut app = app_with_sources(dir.path());
    app.data_dir = dir.path().join("data");
    app.on_key(key(KeyCode::Char('d')));
    assert_eq!(app.mode, Mode::Confirm);
    app.on_key(key(KeyCode::Char('y')));
    assert_eq!(app.mode, Mode::Normal);
    assert!(!path.exists());
    assert!(app.assets.is_empty());
}

#[test]
fn deleting_skill_bundle_removes_the_whole_directory() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("skills").join("deploy");
    create_skill(&bundle, "deploy");
    fs::create_dir_all(bundle.join("scripts")).unwrap();
    fs::write(bundle.join("scripts").join("release.sh"), "echo hi\n").unwrap();

    let mut app = app_with_sources(dir.path());
    app.data_dir = dir.path().join("data");
    app.on_key(key(KeyCode::Char('d')));
    assert_eq!(app.mode, Mode::Confirm);
    app.on_key(key(KeyCode::Char('y')));
    assert_eq!(app.mode, Mode::Normal);
    assert!(!bundle.exists());
    assert!(app.assets.is_empty());
}

#[test]
fn saving_refuses_while_another_job_is_running() {
    let dir = tempfile::tempdir().unwrap();
    let agents = dir.path().join("agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("victim.md"),
        "---\nname: victim\ndescription: x\n---\nbody\n",
    )
    .unwrap();

    let mut app = app_with_sources(dir.path());
    app.data_dir = dir.path().join("data");
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.mode, Mode::Edit);

    let (_sender, receiver) = mpsc::channel();
    app.background = Some(BackgroundJob {
        receiver,
        label: "export".into(),
        started: Instant::now(),
    });
    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));

    assert_eq!(
        app.background.as_ref().map(|job| job.label.as_str()),
        Some("export")
    );
    assert!(
        app.status
            .as_ref()
            .is_some_and(|status| status.text.contains("Another operation"))
    );
}
