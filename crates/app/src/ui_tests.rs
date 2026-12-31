// Headless UI tests. egui_kittest runs the real app in an off-screen window, clicks
// its widgets and renders frames to PNG. Nothing touches the real screen, mouse,
// keyboard or the user's settings (INTERCRAFT_CONFIG_DIR points at a temp folder).
//
// Screenshots go to %TEMP%/intercraft-ui/ for a person to look at.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::*;

fn sandbox_dirs() -> PathBuf {
    let root = std::env::temp_dir().join(format!("intercraft-ui-{}", std::process::id()));
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::create_dir_all(root.join("projects")).unwrap();
        std::env::set_var("INTERCRAFT_CONFIG_DIR", root.join("config"));
        std::env::set_var("INTERCRAFT_PROJECTS_DIR", root.join("projects"));
        std::env::remove_var("ANTHROPIC_API_KEY");
        // Never the real Claude Code: a test that sends a message must not use anyone's plan.
        std::env::set_var("INTERCRAFT_CLAUDE_BIN", root.join("no-claude-in-tests.exe"));
        // Tests start past the first-run question, in the advanced layout.
        std::fs::write(root.join("config/settings.json"), r#"{"onboarded": true}"#).unwrap();
    });
    root
}

/// One app at a time: each one starts a geometry worker.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A fresh copy of the bracket example, so tests can change it.
fn example_project(name: &str) -> PathBuf {
    let dir = sandbox_dirs().join("projects").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/bracket");
    copy_dir(&src, &dir);
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        // Undo history and locks left by running the app on the example locally
        // would make tests behave differently here than on CI.
        if entry.file_name().to_string_lossy().starts_with(".intercraft") {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn harness(project: &Path) -> Harness<'static, App> {
    sandbox_dirs();
    let project = project.to_path_buf();
    Harness::builder()
        .with_size(egui::vec2(1400.0, 860.0))
        .wgpu()
        .build_eframe(move |cc| App::new(cc, project).expect("app starts"))
}

/// Step frames until `done` or the timeout. The worker runs in another process.
fn wait_until(h: &mut Harness<'static, App>, what: &str, done: impl Fn(&App) -> bool) {
    let started = Instant::now();
    while !done(h.state()) {
        assert!(started.elapsed() < Duration::from_secs(90), "timed out waiting for {what}");
        h.step();
        std::thread::sleep(Duration::from_millis(30));
    }
    // A few more frames so the result is on screen.
    for _ in 0..4 {
        h.step();
    }
}

fn built(app: &App) -> bool {
    let s = &app.state;
    s.building.is_empty() && !s.shown.is_empty() && s.project.is_some()
}

fn shot(h: &mut Harness<'static, App>, name: &str) {
    let dir = std::env::temp_dir().join("intercraft-ui");
    std::fs::create_dir_all(&dir).unwrap();
    let image = h.render().expect("render");
    image.save(dir.join(format!("{name}.png"))).unwrap();
}

fn click(h: &mut Harness<'static, App>, label: &str) {
    h.get_by_label(label).click();
    h.step();
    h.step();
}

#[test]
fn main_window_shows_the_project() {
    let _one = one_at_a_time();
    let project = example_project("main");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    // Shown in the parts list and as the timeline heading.
    assert!(h.get_all_by_label("RodBracket").count() >= 2);
    // A timeline card (dock tab titles aren't exposed as labels).
    assert!(h.get_all_by_label_contains("Edge fillets").count() >= 1);
    shot(&mut h, "main");
}

#[test]
fn menus_open_and_list_their_actions() {
    let _one = one_at_a_time();
    let project = example_project("menus");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    click(&mut h, "File");
    for item in ["New project...", "Open project...", "Open recent", "Show project folder", "Quit"] {
        h.get_by_label_contains(item);
    }
    shot(&mut h, "menu_file");
    h.key_press(egui::Key::Escape);
    h.step();

    click(&mut h, "Export");
    for item in ["STEP (exact, editable)", "STL (for printing)", "All as STEP", "All as STL", "Open exports folder"] {
        h.get_by_label_contains(item);
    }
    shot(&mut h, "menu_export");
    h.key_press(egui::Key::Escape);
    h.step();

    click(&mut h, "View");
    // Labels include shortcut text, and "Timeline" also names a tab.
    for item in ["Fit to view", "Parts", "Inspector", "Timeline", "Chat", "Reset layout", "Dark", "Light"] {
        assert!(h.get_all_by_label_contains(item).count() >= 1, "View menu is missing {item}");
    }
    shot(&mut h, "menu_view");
}

#[test]
fn export_all_writes_files() {
    let _one = one_at_a_time();
    let project = example_project("export");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    click(&mut h, "Export");
    click(&mut h, "All as STEP");
    wait_until(&mut h, "the export", |app| app.state.exports_pending == 0 && app.state.export_dir.is_some());
    let step = project.join("exports").join("RodBracket.step");
    assert!(step.exists(), "{} wasn't written", step.display());
    assert!(h.state().state.worker_status.contains("Exported RodBracket.step"), "{}", h.state().state.worker_status);
    h.get_by_label("Show files");
    shot(&mut h, "exported");
}

#[test]
fn settings_window_opens_from_menu_and_chat() {
    let _one = one_at_a_time();
    let project = example_project("settings");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    h.get_all_by_label("Settings").next().unwrap().click(); // the menu bar entry
    h.step();
    h.step();
    assert!(h.state().settings_open);
    h.get_by_label("Appearance");
    h.get_by_label("About");
    shot(&mut h, "settings");
}

#[test]
fn new_project_creates_and_switches() {
    let _one = one_at_a_time();
    let project = example_project("before-new");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    h.step();
    h.step();
    assert!(h.state().new_project.is_some(), "Ctrl+N didn't open the dialog");
    shot(&mut h, "new_project_dialog");
    h.get_by_label("Create project").click(); // empty name
    h.step();
    h.step();
    h.get_by_label("Give the project a name.");

    let name = format!("Test plate {}", std::process::id());
    h.state_mut().new_project.as_mut().unwrap().set_name(&name);
    h.step();
    h.get_by_label("Create project").click();
    for _ in 0..6 {
        h.step();
    }
    let app = h.state();
    assert!(app.new_project.is_none(), "the dialog stayed open");
    assert_eq!(app.state.project.as_ref().unwrap().project.name, name);
    assert!(sandbox_dirs().join("projects").join(&name).join("project.json").exists());
    shot(&mut h, "new_project_open");
}

#[test]
fn view_menu_hides_and_restores_panels() {
    let _one = one_at_a_time();
    let project = example_project("view");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    click(&mut h, "View");
    click(&mut h, "Inspector");
    assert!(h.state().dock.find_tab(&Tab::Inspector).is_none(), "Inspector still shown");
    click(&mut h, "Reset layout");
    assert!(h.state().dock.find_tab(&Tab::Inspector).is_some(), "Reset layout didn't bring it back");
}

#[test]
fn light_theme_renders() {
    let _one = one_at_a_time();
    let project = example_project("light");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    click(&mut h, "View");
    click(&mut h, "Light");
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "light");
}

/// Move the virtual pointer to `pos` and click there (inside the test window only).
fn click_at(h: &mut Harness<'static, App>, pos: egui::Pos2) {
    h.event(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.step();
}

#[test]
fn edges_and_toolbar_render() {
    let _one = one_at_a_time();
    let project = example_project("edges");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    h.get_by_label("Zoom to fit");
    h.get_by_label("Measure");
    h.get_by_label("Edges");
    assert!(h.state().state.viewport.edge_points("RodBracket", 0).is_some(), "no edges loaded");
    shot(&mut h, "edges");
}

#[test]
fn measure_two_corners() {
    let _one = one_at_a_time();
    let project = example_project("measure");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    h.get_by_label("Measure").click();
    h.step();
    h.step();
    assert!(h.state().state.measure.active);

    // Two corners of the 40 x 30 x 20 block on the +X face, 30 mm apart in Y.
    let mut picked = 0;
    for corner in [[20.0, -15.0, 10.0], [20.0, 15.0, 10.0]] {
        let pos = h.state().state.viewport.project(corner).expect("corner on screen");
        click_at(&mut h, pos);
        let hit = &h.state().state.measure.picks.last().expect("a pick").hit;
        assert!(matches!(hit.target, viewport::Target::Corner(_)), "didn't snap to a corner: {hit:?}");
        let [x, y, z] = hit.pos;
        assert!((x - corner[0]).abs() < 0.01 && (y - corner[1]).abs() < 0.01 && (z - corner[2]).abs() < 0.01);
        picked += 1;
    }
    assert_eq!(picked, 2);
    wait_until(&mut h, "the measurement", |app| app.state.measure.distance_text().is_some());
    assert_eq!(h.state().state.measure.distance_text().unwrap(), "30 mm");
    shot(&mut h, "measure");
}

#[test]
fn import_step_adds_an_editable_part() {
    let _one = one_at_a_time();
    let project = example_project("import");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    click(&mut h, "Export");
    click(&mut h, "All as STEP");
    wait_until(&mut h, "the export", |app| app.state.exports_pending == 0 && app.state.export_dir.is_some());

    let step = project.join("exports").join("RodBracket.step");
    h.state_mut().state.import_step(&step);
    wait_until(&mut h, "the imported part to build", |app| built(app) && app.state.shown.contains_key("RodBracket_2"));
    let app = h.state();
    let part = app.state.project.as_ref().unwrap().part("RodBracket_2").unwrap();
    assert_eq!(part.source.as_deref(), Some("imports/RodBracket_2.step"));
    assert_eq!(app.state.selected_part.as_deref(), Some("RodBracket_2"));
    assert!(h.get_all_by_label_contains("Imported RodBracket_2.step").count() >= 1, "no import step on the timeline");
    shot(&mut h, "imported");
}

#[test]
fn the_viewer_holds_hundreds_of_parts() {
    let _one = one_at_a_time();
    let project = example_project("many");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    // A split assembly can be hundreds of parts. One triangle each is enough: this
    // checks how many parts the viewer holds, not how big they are.
    for i in 0..300 {
        let x = i as f32;
        let mesh = Mesh {
            positions: vec![[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0], [x, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            indices: vec![0, 1, 2],
            edges: vec![vec![[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0]]],
            corners: Vec::new(),
        };
        assert!(h.state_mut().state.viewport.set_mesh(&format!("Many{i}"), mesh, [0.5; 3]));
        h.step();
    }
}

/// The example project plus kit.step split into a group: five parts.
fn five_part_project(name: &str) -> (Harness<'static, App>, PathBuf) {
    let project = example_project(name);
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/tests/fixtures/kit.step");
    h.state_mut().state.start_import(&kit);
    wait_until(&mut h, "the file to be read", asking);
    click(&mut h, "Separate parts in a group");
    wait_until(&mut h, "the bodies to be built", |app| app.state.import.is_none() && built(app) && app.state.shown.len() == 5);
    (h, project)
}

#[test]
fn group_eye_colours_and_history_menu() {
    let _one = one_at_a_time();
    let (mut h, _project) = five_part_project("group-history");
    let part = |app: &App, name: &str| app.state.project.as_ref().unwrap().part(name).unwrap().clone();

    // The eye on the group's header hides and shows everything inside, sub-groups too.
    click(&mut h, "Hide kit");
    let hidden = &h.state().state.hidden;
    assert!(["Base", "Leaf", "Leaf_2", "Pin"].iter().all(|n| hidden.contains(*n)) && !hidden.contains("RodBracket"));
    click(&mut h, "Show kit");
    assert!(h.state().state.hidden.is_empty());

    // An import is one colour, sub-groups included; a design part grouped by hand keeps its own.
    let parts = h.state().state.project.as_ref().unwrap().project.parts.clone();
    let slots: Vec<usize> = (0..parts.len()).map(|i| color_slot(&parts, i)).collect();
    assert_eq!(slots, [0, 1, 1, 1, 1], "{:?}", parts.iter().map(|p| (&p.name, &p.group)).collect::<Vec<_>>());
    h.state_mut().state.set_part_group("RodBracket", "kit").unwrap();
    let parts = h.state().state.project.as_ref().unwrap().project.parts.clone();
    assert_eq!(color_slot(&parts, 0), 0);

    // Three changes, then Edit > History jumps back to just after the import.
    h.state_mut().state.move_group("kit", [0.0; 3], [90.0, 0.0, 0.0]);
    h.state_mut().state.rename_group("kit", "Hinge kit").unwrap();
    h.state_mut().state.delete_group("Hinge kit");
    h.step();
    assert_eq!(part_names(&h), Vec::<String>::new(), "RodBracket went with the group it was put in");
    // Undoing the delete brings every part back at once.
    h.state_mut().state.undo();
    h.step();
    assert_eq!(part_names(&h).len(), 5);
    let labels: Vec<String> = h.state().state.history.entries.iter().map(|e| e.label.clone()).collect();
    let import = h.state().state.history.entries.iter().find(|e| e.label == "Import 'kit' (4 parts)").map(|e| e.number).expect("the import is in the history");
    click(&mut h, "Edit");
    // Submenus open on hover.
    h.get_by_label_contains("History").hover();
    for _ in 0..4 {
        h.step();
    }
    assert!(h.get_all_by_label_contains("Rename group 'kit' to 'Hinge kit'").count() >= 1, "{labels:?}");
    h.get_by_label_contains("Import 'kit' (4 parts)").click();
    h.step();
    h.step();
    assert_eq!(h.state().state.history.head, Some(import));
    assert_eq!(part(h.state(), "Pin").group.as_deref(), Some("kit/Hinge"));
    assert_eq!(part(h.state(), "Pin").rotation, [0.0; 3], "back before the group was turned");
    assert_eq!(part(h.state(), "RodBracket").group, None);
}

/// Opens a copy of a real project (INTERCRAFT_PROBE = its folder) and times it: how
/// long until every part shows, the slowest frame, worker restarts, then the same for
/// moving its first group three times. Test plan R-01 to R-03. Run by hand:
/// cargo test -p intercraft probe_a_big_project -- --ignored --nocapture
#[test]
#[ignore]
fn probe_a_big_project() {
    let Some(src) = std::env::var_os("INTERCRAFT_PROBE") else { return };
    let _one = one_at_a_time();
    let dir = sandbox_dirs().join("projects").join("probe");
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(Path::new(&src), &dir);
    // The normal harness draws on a software renderer, which has its own, smaller
    // limits. Timings and memory only mean something on the real graphics card.
    use eframe::egui_wgpu;
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    // INTERCRAFT_PROBE_SOFTWARE=1 uses the software renderer instead, which runs out
    // of room on the S1 Pro: the case bug B-4 was found with.
    let software = std::env::var_os("INTERCRAFT_PROBE_SOFTWARE").is_some();
    setup.native_adapter_selector = Some(std::sync::Arc::new(move |adapters, _surface| {
        let wanted = |a: &&egui_wgpu::wgpu::Adapter| (a.get_info().device_type == egui_wgpu::wgpu::DeviceType::Cpu) == software;
        adapters.iter().find(wanted).or(adapters.first()).cloned().ok_or_else(|| "no graphics adapter".to_owned())
    }));
    sandbox_dirs();
    let project = dir.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 860.0))
        .wgpu_setup(egui_wgpu::WgpuSetup::CreateNew(setup))
        .build_eframe(move |cc| App::new(cc, project).expect("app starts"));
    eprintln!("adapter: {}", h.state().state.viewport.adapter_info());

    // Step until the app has been idle for a few seconds; track the slowest frame.
    // Some parts never show (no solid, or skipped), so waiting for all of them would
    // only ever end at the limit.
    let run = |h: &mut Harness<'static, App>, what: &str, limit: Duration| {
        let started = Instant::now();
        let (mut slowest, mut restarts, mut last_status) = (Duration::ZERO, 0, String::new());
        let (mut seen, mut last_change) = ((0, 0, 0), Instant::now());
        loop {
            let frame = Instant::now();
            h.step();
            slowest = slowest.max(frame.elapsed());
            let s = &h.state().state;
            if s.worker_status != last_status {
                last_status = s.worker_status.clone();
                if last_status.contains("restarted") {
                    restarts += 1;
                }
            }
            let now = (s.shown.len(), s.building.len(), s.sent.len());
            if now != seen {
                (seen, last_change) = (now, Instant::now());
            }
            let idle = s.project.is_some() && s.building.is_empty() && s.sent.is_empty();
            let settled = idle && last_change.elapsed() > Duration::from_secs(5);
            if settled || started.elapsed() > limit || s.worker.is_none() {
                let parts = s.project.as_ref().map(|p| p.project.parts.clone()).unwrap_or_default();
                let missing: Vec<&str> =
                    parts.iter().map(|p| p.name.as_str()).filter(|n| !s.shown.contains_key(*n)).collect();
                eprintln!(
                    "{what}: {:.1} s, shown {} of {}, slowest frame {:.0} ms, restarts {restarts}, status: {last_status}",
                    (last_change - started).as_secs_f32(),
                    s.shown.len(),
                    parts.len(),
                    slowest.as_secs_f64() * 1000.0
                );
                if !missing.is_empty() {
                    eprintln!("  not shown: {}", missing.join(", "));
                }
                // How much of that the worker spent, by its own clock.
                let worker_ms: f64 = s.results.values().filter(|e| !e.result.cached).map(|e| e.result.ms).sum();
                let fresh = s.results.values().filter(|e| !e.result.cached).count();
                eprintln!("  worker time on {fresh} uncached steps: {:.1} s", worker_ms / 1000.0);
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    };
    run(&mut h, "open", Duration::from_secs(1800));
    let group = h.state().state.project.as_ref().and_then(|p| p.groups().first().cloned());
    if let Some(group) = group {
        // A turn and back in one go (the second makes the first outdated), then single
        // turns, each one to a new place or back to where it was built before.
        h.state_mut().state.move_group(&group, [0.0; 3], [0.0, 0.0, 90.0]);
        h.state_mut().state.move_group(&group, [0.0; 3], [0.0, 0.0, -90.0]);
        run(&mut h, "turn and back", Duration::from_secs(600));
        for (what, turn) in [("turn to a new place", [90.0, 0.0, 0.0]), ("turn back", [-90.0, 0.0, 0.0])] {
            h.state_mut().state.move_group(&group, [0.0; 3], turn);
            run(&mut h, what, Duration::from_secs(600));
        }
    }
    shot(&mut h, "probe-big-project");
}

#[test]
fn bad_step_files_say_why_and_the_worker_carries_on() {
    let _one = one_at_a_time();
    let project = example_project("bad-step");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let failed = |app: &App| match app.state.import.as_ref().map(|i| &i.stage) {
        Some(import::Stage::Failed(error)) => Some(error.clone()),
        _ => None,
    };

    // A surface with no solid inside.
    let surface = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/tests/fixtures/surface.step");
    h.state_mut().state.start_import(&surface);
    wait_until(&mut h, "the surface file to be read", |app| failed(app).is_some());
    assert!(failed(h.state()).unwrap().contains("no solid bodies"), "{:?}", failed(h.state()));
    click(&mut h, "Close");

    // Junk with the right extension.
    let junk = sandbox_dirs().join("junk.step");
    std::fs::write(&junk, "ISO-10303-21;\nthis is not really a STEP file\n").unwrap();
    h.state_mut().state.start_import(&junk);
    wait_until(&mut h, "the junk file to be refused", |app| failed(app).is_some());
    h.state_mut().state.import = None;

    // Too big to try: refused before the worker reads it.
    let huge = sandbox_dirs().join("huge.step");
    std::fs::File::create(&huge).unwrap().set_len(201 * 1024 * 1024).unwrap();
    h.state_mut().state.start_import(&huge);
    h.step();
    let _ = std::fs::remove_file(&huge);
    assert!(h.state().state.worker_status.contains("the limit is 200 MB"), "{}", h.state().state.worker_status);
    assert_eq!(part_names(&h), ["RodBracket"], "nothing was added");

    // The worker is still there and still builds.
    h.state_mut().state.shown.clear();
    h.state_mut().state.rebuild_all();
    wait_until(&mut h, "a rebuild after the bad files", built);
}

#[test]
fn the_mcp_server_follows_the_project_the_viewer_opened() {
    let _one = one_at_a_time();
    let first = example_project("follow-a");
    let second = example_project("follow-b");
    // The harness keeps the config folder in the sandbox, so this never moves the real one.
    let mut h = harness(&first);
    wait_until(&mut h, "the first build", built);
    let mut agent = intercraft_tools::ToolHost::follow_viewer();
    agent.call("add_part", &serde_json::json!({ "name": "InFirst" })).unwrap();
    h.state_mut().open(second.clone());
    h.step();
    agent.call("add_part", &serde_json::json!({ "name": "InSecond" })).unwrap();
    let names = |dir: &Path| -> Vec<String> {
        intercraft_core::LoadedProject::load(dir).unwrap().project.parts.iter().map(|p| p.name.clone()).collect()
    };
    assert_eq!(names(&first), ["RodBracket", "InFirst"]);
    assert_eq!(names(&second), ["RodBracket", "InSecond"]);
}

#[test]
fn settings_and_the_simple_layout_survive_a_restart() {
    let _one = one_at_a_time();
    let project = example_project("simple");
    sandbox_dirs();
    let file = sandbox_dirs().join("config/settings.json");
    let before = std::fs::read_to_string(&file).unwrap();
    settings::Settings::update(|s| {
        s.theme = "light".into();
        s.explain = settings::Explain::Beginner;
        s.layout = settings::Layout::Simple;
    })
    .unwrap();

    // A fresh start reads them back.
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let restored = settings::Settings::load();
    std::fs::write(&file, &before).unwrap();
    assert_eq!((restored.theme.as_str(), restored.explain, restored.layout), ("light", settings::Explain::Beginner, settings::Layout::Simple));
    assert!(h.state().state.simple);

    // The simple layout leaves out code, file paths and the placement grid.
    h.state_mut().state.selected_part = Some("RodBracket".into());
    h.step();
    h.step();
    assert!(h.query_all_by_label("Code").count() == 0, "the Code section should be hidden");
    assert!(h.query_all_by_label_contains("RodBracket/040_fillet.py").count() == 0, "the snippet path should be hidden");
    assert!(h.query_all_by_label("Move part").count() >= 1 && h.query_all_by_label("Placement").count() == 0);
    shot(&mut h, "simple-layout");
}

/// The warnings egui draws over widgets that share an id: a red box and "🔥" text.
fn id_clashes(h: &Harness<'static, App>) -> Vec<String> {
    h.output()
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.job.text.starts_with('🔥') => Some(text.galley.job.text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_busy_chat_draws_without_id_clashes() {
    let _one = one_at_a_time();
    let project = example_project("chat-clash");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    h.state_mut().state.chat.add_everything_for_test();
    for _ in 0..4 {
        h.step();
        let clashes = id_clashes(&h);
        assert!(clashes.is_empty(), "{clashes:#?}");
    }
}

#[test]
fn typing_at_in_the_chat_lists_parts_to_pick() {
    let _one = one_at_a_time();
    let (mut h, _project) = five_part_project("mentions");
    let hint = "Chat message";
    h.get_by_label(hint).click();
    h.run_steps(2);
    h.get_by_label(hint).type_text("make @le");
    h.run_steps(2);
    assert_eq!(h.state().state.chat.input_text(), "make @le", "typing reached the box");
    // Enter picks the highlighted suggestion instead of sending.
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().state.chat.input_text(), "make @Leaf ");
    h.get_by_label(hint).type_text("touch @ki");
    h.run_steps(2);
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    let input = h.state().state.chat.input_text().to_owned();
    assert_eq!(input, "make @Leaf touch @kit ", "a group that starts with the letters comes first");
    // What the model is told about them.
    let note = crate::mention::note(&input, &h.state().state.mentionables()).unwrap();
    assert!(note.contains("part 'Leaf' in group 'kit/Hinge'") && note.contains("mm, centred at ("), "{note}");
    assert!(note.contains("group 'kit' (4 parts)"), "{note}");
}

#[test]
fn a_reply_says_what_it_is_doing_while_it_runs() {
    let _one = one_at_a_time();
    let project = example_project("doing");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let chat = &mut h.state_mut().state.chat;
    chat.inject(intercraft_llm::ChatEvent::ReplyStarted { model: "m".into() });
    assert_eq!(chat.doing(), "Thinking");
    chat.inject(intercraft_llm::ChatEvent::NoteDelta("Planning the bore".into()));
    assert_eq!(chat.doing(), "Thinking");
    chat.inject(intercraft_llm::ChatEvent::ToolStarted { id: "t".into(), name: "add_feature".into(), input: serde_json::json!({}) });
    assert_eq!(chat.doing(), "Running add_feature");
    h.run_steps(2);
    assert!(h.query_by_label_contains("Running add_feature…").is_some());
    assert!(h.query_by_label_contains("Planning the bore").is_some(), "the thinking note shows");
}

#[test]
fn a_long_chat_saves_and_loads_quickly() {
    let _one = one_at_a_time();
    let project = example_project("long-chat");
    let other = example_project("long-chat-other");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    // 400 turns with long replies: past the 300 messages kept.
    let reply = "The bore is 8.2 mm so the rod slides in. ".repeat(150);
    for i in 0..400 {
        h.state_mut().state.chat.add_turn_for_test(&format!("question {i}"), &reply);
    }
    let started = Instant::now();
    h.state_mut().state.chat.finish_turn("last question", serde_json::json!({}));
    let saving = started.elapsed();
    let size = std::fs::metadata(project.join(".intercraft/chat.json")).unwrap().len();
    assert!(size < crate::chat_store::MAX_BYTES, "{size} bytes");
    assert!(saving < Duration::from_secs(1), "saving took {saving:?}");

    h.state_mut().open(other);
    let started = Instant::now();
    h.state_mut().open(project);
    let loading = started.elapsed();
    let (lines, _) = h.state().state.chat.transcript();
    assert!(loading < Duration::from_secs(3), "reopening took {loading:?}");
    // The newest messages are kept, ending with the last question.
    assert_eq!(lines.iter().filter(|l| l.starts_with("user: ") || l.starts_with("assistant: ")).count(), 300);
    assert!(lines.iter().any(|l| l == "user: last question"));
}

#[test]
fn a_part_is_building_until_its_last_queued_change_is_done() {
    let _one = one_at_a_time();
    let (mut h, _project) = five_part_project("queued-twice");
    wait_until(&mut h, "the worker's queue to empty", |app| app.state.sent.is_empty());
    // Two changes in a row, like an assembly turned and turned back (bug B-3), with a
    // slow build between them so the first ones finish frames before the second.
    let slow = "part = Box(60, 60, 20)
for i in range(40):
    part = part - Pos(i - 20, 0, 0) * Cylinder(0.4, 30)";
    let slow = intercraft_geo::RebuildRequest {
        part: "Slow".into(),
        features: vec![intercraft_geo::FeatureInput::snippet("f010", slow, &serde_json::Map::new())],
        placement: None,
    };
    let s = &mut h.state_mut().state;
    s.rebuild_all();
    s.worker.as_mut().unwrap().rebuild(slow).unwrap();
    s.rebuild_all();
    let started = Instant::now();
    while !h.state().state.sent.is_empty() {
        assert!(started.elapsed() < Duration::from_secs(60), "the rebuilds never finished");
        h.step();
        let s = &h.state().state;
        for part in &s.sent {
            assert!(s.building.contains(part), "'{part}' still queued but no longer shown as building");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(h.state().state.building.is_empty());
    assert_eq!(h.state().state.shown.len(), 5);
}

#[test]
fn a_graphics_error_is_reported_not_a_crash() {
    let _one = one_at_a_time();
    let (mut h, _project) = five_part_project("gpu-error");
    wait_until(&mut h, "the first build", built);
    // A buffer the card refuses to make is skipped, like one it has no memory for (B-4).
    assert!(!h.state().state.viewport.try_invalid_upload(), "an invalid buffer was kept");
    assert!(h.state().state.viewport.take_gpu_error().is_none(), "the upload check should have caught it");
    // An error nothing catches used to panic and close the app.
    h.state().state.viewport.cause_uncaught_error();
    h.step();
    h.step();
    let status = h.state().state.worker_status.clone();
    assert!(status.contains("graphics card reported an error"), "{status}");
    assert_eq!(h.state().state.shown.len(), 5);
}

#[test]
fn a_part_that_stops_the_worker_twice_is_left_out() {
    let _one = one_at_a_time();
    let (mut h, _project) = five_part_project("crash-twice");
    let restarted = |app: &App| app.state.worker_status.contains("restarted");

    // Truly idle first: `building` can empty while a repeat rebuild is still queued (bug B-3).
    wait_until(&mut h, "the worker's queue to empty", |app| app.state.sent.is_empty());
    // The worker dies before it reads anything, so the first part sent is the one blamed.
    let s = &mut h.state_mut().state;
    s.shown.clear();
    s.worker.as_mut().unwrap().kill();
    s.rebuild_all();
    wait_until(&mut h, "the first restart", restarted);
    assert!(h.state().state.worker_status.contains("'RodBracket'"), "{}", h.state().state.worker_status);
    // Again, straight away: the new worker is still starting, so the same part is at the front.
    h.state_mut().state.worker.as_mut().unwrap().kill();
    wait_until(&mut h, "the second restart", |app| app.state.worker_status.contains("stopped twice"));

    // That part is left out with a reason; every other part still builds.
    wait_until(&mut h, "the rest to build", |app| app.state.building.is_empty() && app.state.shown.len() == 4);
    let s = &h.state().state;
    assert!(!s.shown.contains_key("RodBracket"));
    let failed = s.results.iter().find(|((part, _), _)| part == "RodBracket").map(|(_, e)| e.result.error.clone().unwrap_or_default());
    assert!(failed.is_some_and(|e| e.contains("out of memory")), "RodBracket should say why it's missing");
    assert!(s.worker.is_some());
}

#[test]
fn a_part_without_graphics_memory_is_skipped_with_a_message() {
    let _one = one_at_a_time();
    let (mut h, _project) = five_part_project("gpu-full");
    *viewport::FAIL_UPLOADS_FOR.lock().unwrap() = Some("Base".into());
    h.state_mut().state.shown.clear();
    for _ in 0..6 {
        h.step();
    }
    let status = h.state().state.worker_status.clone();
    *viewport::FAIL_UPLOADS_FOR.lock().unwrap() = None;
    assert!(status.contains("Not enough graphics memory to show 'Base'"), "{status}");
    // Marked as handled, so it isn't tried again every frame, and the others are up.
    assert_eq!(h.state().state.shown.len(), 5);
    shot(&mut h, "gpu-full");
}

#[test]
fn outside_edits_are_reloaded_recorded_and_captioned() {
    let _one = one_at_a_time();
    let project = example_project("outside");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let volume = |app: &App| app.state.latest_report(app.state.project.as_ref().unwrap().part("RodBracket").unwrap()).map(|r| r.volume);
    let before = volume(h.state()).unwrap();
    // A fresh copy with no history: the first thing that happens is a hand edit (bug B-1).
    assert!(!project.join(".intercraft/history").exists() || h.state().state.history.entries.len() == 1);

    // A text editor changes the first step's code: the block gets 10 mm wider.
    let file = project.join("RodBracket/010_base.py");
    let code = std::fs::read_to_string(&file).unwrap();
    assert!(code.contains("p[\"width\"]"), "{code}");
    std::fs::write(&file, code.replace("p[\"width\"]", "(p[\"width\"] + 10)")).unwrap();
    wait_until(&mut h, "the edit to rebuild", |app| built(app) && volume(app).is_some_and(|v| v > before));
    // It is kept as its own step, so undo takes it back.
    assert_eq!(h.state().state.history.undo_label(), Some("Edited outside InterCraft"));
    h.state_mut().state.undo();
    wait_until(&mut h, "the undo to rebuild", |app| built(app) && volume(app).is_some_and(|v| (v - before).abs() < 1e-6));

    // An edit from another agent (a Claude Code terminal, say) gets a caption over the view.
    let mut agent = intercraft_tools::ToolHost::new(project.clone());
    agent.call("add_part", &serde_json::json!({ "name": "Spacer" })).unwrap();
    wait_until(&mut h, "the new part to appear", |app| app.state.project.as_ref().is_some_and(|p| p.part("Spacer").is_ok()));
    assert!(h.state().state.outside_caption.shown().is_some_and(|(text, _)| text.contains("Spacer")));
}

#[test]
fn outside_changes_show_their_old_outline_until_kept_or_undone() {
    let _one = one_at_a_time();
    let project = example_project("review");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let volume = |app: &App| app.state.latest_report(app.state.project.as_ref().unwrap().part("RodBracket").unwrap()).map(|r| r.volume);
    let before = volume(h.state()).unwrap();
    let width = |w: f64| serde_json::json!({ "part": "RodBracket", "feature_id": "f010", "name": "width", "value": w });

    // Another agent (a Claude Code terminal, say) makes the bracket wider.
    let mut agent = intercraft_tools::ToolHost::new(project.clone());
    agent.call("set_param", &width(60.0)).unwrap();
    wait_until(&mut h, "the wider bracket", |app| built(app) && volume(app).is_some_and(|v| v > before));
    assert_eq!(h.state().state.viewport.ghost_count(), 1, "the old outline is kept");
    assert!(h.query_by_label_contains("1 change to review").is_some());
    shot(&mut h, "review-outline");

    // Undo all goes back to before the change and clears the outline.
    click(&mut h, "Undo all");
    wait_until(&mut h, "the undo", |app| built(app) && volume(app).is_some_and(|v| (v - before).abs() < 1e-6));
    assert_eq!(h.state().state.viewport.ghost_count(), 0);
    assert!(h.state().state.review.is_none());

    // Keep leaves the change and clears the outline.
    agent.call("set_param", &width(50.0)).unwrap();
    wait_until(&mut h, "the second change", |app| built(app) && volume(app).is_some_and(|v| v > before) && app.state.viewport.ghost_count() == 1);
    click(&mut h, "Keep");
    h.run_steps(3);
    assert_eq!(h.state().state.viewport.ghost_count(), 0);
    assert!(volume(h.state()).unwrap() > before);
    assert!(h.query_by_label_contains("to review").is_none());
}

/// A change from outside the app, with the review it starts.
fn reviewing(name: &str) -> (Harness<'static, App>, PathBuf, intercraft_tools::ToolHost) {
    let project = example_project(name);
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let mut agent = intercraft_tools::ToolHost::new(project.clone());
    let wider = serde_json::json!({ "part": "RodBracket", "feature_id": "f010", "name": "width", "value": 60.0 });
    agent.call("set_param", &wider).unwrap();
    wait_until(&mut h, "the review", |app| app.state.review.is_some() && built(app) && app.state.viewport.ghost_count() == 1);
    (h, project, agent)
}

#[test]
fn my_own_edit_ends_the_review_so_undo_all_cannot_take_it() {
    let _one = one_at_a_time();
    let (mut h, _project, _agent) = reviewing("review-own");
    h.run_steps(2);
    assert!(h.query_by_label("Undo all").is_some());
    h.state_mut().state.rename_part("RodBracket", "Clamp").unwrap();
    h.run_steps(3);
    assert!(h.state().state.review.is_none(), "my change accepts the reviewed ones");
    assert!(h.query_by_label("Undo all").is_none());
    assert_eq!(h.state().state.viewport.ghost_count(), 0);
}

#[test]
fn a_new_part_from_outside_is_listed_in_the_review() {
    let _one = one_at_a_time();
    let project = example_project("review-new");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    // Only an addition: nothing already on screen changes, so there is no old outline.
    let mut agent = intercraft_tools::ToolHost::new(project.clone());
    agent.call("add_part", &serde_json::json!({ "name": "Spacer" })).unwrap();
    agent.call("add_feature", &serde_json::json!({ "part": "Spacer", "label": "Body", "code": "part = Box(5, 5, 5)" })).unwrap();
    wait_until(&mut h, "the new part", |app| built(app) && app.state.shown.contains_key("Spacer"));
    h.run_steps(3);
    assert!(h.query_by_label_contains("changes to review").is_some() || h.query_by_label_contains("change to review").is_some());
    assert!(h.query_by_label_contains("New: Spacer").is_some());
    assert!(h.query_by_label_contains("· new").is_some(), "the parts list marks it");
    shot(&mut h, "review-new-part");
    click(&mut h, "Undo all");
    wait_until(&mut h, "the part to go", |app| app.state.project.as_ref().is_some_and(|p| p.part("Spacer").is_err()));
}

#[test]
fn new_chat_can_be_taken_back() {
    let _one = one_at_a_time();
    let project = example_project("new-chat-back");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let chat = &mut h.state_mut().state.chat;
    chat.add_turn_for_test("make a plate", "Done.");
    chat.finish_turn("and a lid", serde_json::json!({ "anthropic": { "messages": [{ "role": "user", "content": "make a plate" }] } }));
    h.run_steps(2);
    click(&mut h, "New chat");
    h.run_steps(2);
    let lines = h.state().state.chat.transcript().0;
    assert!(!lines.iter().any(|l| l.contains("make a plate")), "{lines:?}");
    assert!(project.join(".intercraft/chat.previous.json").exists());
    click(&mut h, "Bring it back");
    h.run_steps(2);
    let (lines, restore) = h.state().state.chat.transcript();
    assert!(lines.iter().any(|l| l == "user: make a plate"), "{lines:?}");
    assert_eq!(restore.expect("the model gets its memory back")["anthropic"]["messages"][0]["content"], "make a plate");
    assert!(h.query_by_label("Bring it back").is_none());
}

#[test]
fn a_pin_note_survives_a_failed_save_and_a_right_click() {
    let _one = one_at_a_time();
    let (mut h, project) = five_part_project("pin-kept");
    // pins.json as a folder can't be written, like a read-only project.
    std::fs::create_dir_all(project.join("pins.json")).unwrap();
    let rect = h.state().state.viewport.camera().4.expect("drawn");
    right_click(&mut h, rect.center());
    click(&mut h, "Add a pin here");
    h.get_by_label("Pin note").click();
    h.run_steps(2);
    h.get_by_label("Pin note").type_text("keep me");
    h.run_steps(2);
    click(&mut h, "Save");
    let edit = h.state().state.pin_edit.as_ref().expect("the editor stays open");
    assert_eq!(edit.note, "keep me");
    assert!(edit.error.as_deref().is_some_and(|e| e.contains("Couldn't save the pin")), "{:?}", edit.error);
    // Opening the menu somewhere else doesn't throw the note away either.
    right_click(&mut h, rect.right_bottom() - egui::vec2(15.0, 15.0));
    assert_eq!(h.state().state.pin_edit.as_ref().map(|e| e.note.as_str()), Some("keep me"));
    click(&mut h, "Cancel");
    assert!(h.state().state.pin_edit.is_none());
}

#[test]
fn failures_show_where_you_work_and_deletes_offer_undo() {
    let _one = one_at_a_time();
    let project = example_project("alerts");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    h.state_mut().state.go_to(999_999);
    h.run_steps(8);
    assert!(h.state().state.alert.as_ref().is_some_and(|a| a.undo.is_none() && a.text.contains("Couldn't go back")), "it stays");
    click(&mut h, "Dismiss");
    assert!(h.state().state.alert.is_none());

    h.state_mut().state.delete_part("RodBracket");
    h.run_steps(3);
    let parts = |app: &App| app.state.project.as_ref().map_or(0, |p| p.project.parts.len());
    assert_eq!(parts(h.state()), 0);
    click(&mut h, "Undo delete");
    wait_until(&mut h, "the part to come back", |app| built(app) && parts(app) == 1);
    assert!(h.state().state.alert.is_none());
}

#[test]
fn pins_are_listed_faded_behind_the_model_and_a_deleted_one_comes_back() {
    let _one = one_at_a_time();
    let project = example_project("pin-list");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    h.run_steps(2);
    let viewport = &h.state().state.viewport;
    let hit = viewport.pick(viewport.camera().4.expect("drawn").center()).expect("a part in the middle");
    assert!(!viewport.occluded(hit.pos), "a point on the near face is in sight");
    let behind = viewport.beyond(hit.pos, 5.0);
    assert!(viewport.occluded(behind), "a point inside the part is not");

    let pin = |at: [f32; 3], note: &str| intercraft_core::pins::Pin { part: "RodBracket".into(), at: at.map(f64::from), note: note.into() };
    intercraft_core::pins::save(&project, &[pin(hit.pos, "near side"), pin(behind, "far side")]).unwrap();
    h.state_mut().state.reload_project();
    for _ in 0..8 {
        h.step();
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(h.state().state.pins_behind, [false, true]);

    // The list is another way in, and a delete can be taken back.
    click(&mut h, "1. near side");
    h.run_steps(2);
    assert_eq!(h.state().state.pin_edit.as_ref().and_then(|e| e.index), Some(0));
    click(&mut h, "Delete");
    h.run_steps(2);
    assert_eq!(h.state().state.pins.len(), 1);
    click(&mut h, "Undo delete");
    h.run_steps(2);
    let notes: Vec<&str> = h.state().state.pins.iter().map(|p| p.note.as_str()).collect();
    assert_eq!(notes, ["near side", "far side"]);
    assert_eq!(intercraft_core::pins::load(&project).len(), 2);
}

#[test]
fn a_failed_reply_can_be_asked_for_again() {
    let _one = one_at_a_time();
    let project = example_project("try-again");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    // Nothing listens on this port, so the reply fails.
    h.state_mut().state.chat.use_server("http://127.0.0.1:9/v1", "test-model");
    assert!(h.state_mut().state.chat.ask("make a plate"));
    let count = |app: &App, what: &str| app.state.chat.transcript().0.iter().filter(|l| l.starts_with(what)).count();
    wait_until(&mut h, "the failure", |app| count(app, "error:") == 1 && !app.state.chat.busy());
    click(&mut h, "Try again");
    wait_until(&mut h, "the second failure", |app| count(app, "error:") == 2 && !app.state.chat.busy());
    assert_eq!(count(h.state(), "user:"), 1, "{:?}", h.state().state.chat.transcript().0);
}

#[test]
fn separating_an_assembly_cant_be_closed_halfway() {
    let _one = one_at_a_time();
    let project = example_project("split-closing");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/tests/fixtures/kit.step");
    let bodies = [("A".to_owned(), Vec::new()), ("B".to_owned(), Vec::new())];
    let split = h.state().state.project.as_ref().unwrap().plan_split_import_nested(&kit, &bodies).unwrap();
    h.state_mut().state.import = Some(import::Import { file: kit.clone(), stage: import::Stage::Splitting(999_999, split, 0) });
    h.run_steps(3);
    assert!(h.query_by_label_contains("Separating the parts").is_some());
    assert!(h.query_by_label("Close window").is_none(), "no way to abandon it halfway");

    // While the file is only being read, it can be cancelled.
    h.state_mut().state.import = Some(import::Import { file: kit, stage: import::Stage::Reading(999_998) });
    h.run_steps(3);
    click(&mut h, "Cancel");
    assert!(h.state().state.import.is_none());
}

#[test]
fn escape_closes_dialogs_but_keeps_a_note_being_written() {
    let _one = one_at_a_time();
    let project = example_project("escape");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let escape = |h: &mut Harness<'static, App>| {
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
    };

    h.state_mut().state.rename = Some((RenameTarget::Part("RodBracket".into()), "RodBracket".into(), None));
    h.run_steps(3);
    escape(&mut h);
    assert!(h.state().state.rename.is_none(), "rename");
    h.state_mut().settings_open = true;
    h.run_steps(3);
    escape(&mut h);
    assert!(!h.state().settings_open, "settings");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
    h.run_steps(3);
    assert!(h.state().new_project.is_some());
    escape(&mut h);
    assert!(h.state().new_project.is_none(), "new project");

    // A pin note takes focus as it opens, and Escape doesn't throw it away.
    let rect = h.state().state.viewport.camera().4.expect("drawn");
    right_click(&mut h, rect.center());
    click(&mut h, "Add a pin here");
    h.run_steps(2);
    h.event(egui::Event::Text("typed straight away".into()));
    h.run_steps(2);
    assert_eq!(h.state().state.pin_edit.as_ref().map(|e| e.note.as_str()), Some("typed straight away"));
    escape(&mut h);
    let edit = h.state().state.pin_edit.as_ref().expect("an unsaved note stays");
    assert!(edit.error.as_deref().is_some_and(|e| e.contains("Not saved yet")));
    click(&mut h, "Cancel");
    assert!(h.state().state.pin_edit.is_none());
}

#[test]
fn tab_can_leave_the_rename_box() {
    let _one = one_at_a_time();
    let project = example_project("rename-tab");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    h.state_mut().state.rename = Some((RenameTarget::Part("RodBracket".into()), "RodBracket".into(), None));
    h.run_steps(4);
    let field = h.ctx.memory(|m| m.focused()).expect("the name box has focus");
    h.key_press(egui::Key::Tab);
    h.run_steps(5);
    assert_ne!(h.ctx.memory(|m| m.focused()), Some(field), "focus was pulled back");
}

#[test]
fn a_failed_part_says_so_in_words() {
    let _one = one_at_a_time();
    let project = example_project("failed-words");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let mut agent = intercraft_tools::ToolHost::new(project.clone());
    agent.call("add_part", &serde_json::json!({ "name": "Broken" })).unwrap();
    agent.call("add_feature", &serde_json::json!({ "part": "Broken", "label": "Body", "code": "part = Box(p['missing'], 1, 1)" })).unwrap();
    wait_until(&mut h, "the failure", |app| {
        app.state.building.is_empty() && app.state.results.iter().any(|((p, _), e)| p == "Broken" && !e.result.ok)
    });
    h.run_steps(3);
    assert!(h.query_by_label("failed").is_some(), "in the parts list");
    h.state_mut().state.selected_part = Some("Broken".into());
    h.run_steps(3);
    assert!(h.query_by_label("Failed").is_some(), "on its step in the timeline");
    // The app itself uses the readable text colours, in both themes.
    let readable = egui::Context::default();
    crate::settings::readable_text(&readable);
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        assert_eq!(h.ctx.style_of(theme).visuals.weak_text_color, readable.style_of(theme).visuals.weak_text_color, "{theme:?}");
    }
    shot(&mut h, "failed-part");
    h.state_mut().state.chat.use_server("http://127.0.0.1:9/v1", "test-model");
    h.ctx.set_theme(egui::Theme::Light);
    h.run_steps(3);
    shot(&mut h, "failed-part-light");
}

#[test]
fn an_empty_project_says_where_to_start() {
    let _one = one_at_a_time();
    let project = example_project("not-empty");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let empty = sandbox_dirs().join("projects").join("empty-start");
    let _ = std::fs::remove_dir_all(&empty);
    intercraft_core::LoadedProject::create(&empty, "Empty").unwrap();
    h.state_mut().open(empty);
    h.run_steps(4);
    assert!(h.query_by_label("Nothing here yet").is_some(), "the view says so");
    assert!(h.query_by_label_contains("details show here once there is one").is_some() && h.query_by_label_contains("fills in as parts are made").is_some(), "and the panels don't ask for a selection");
    shot(&mut h, "empty-project");
    h.ctx.memory_mut(|m| m.surrender_focus(egui::Id::NULL));
    click(&mut h, "Describe a part");
    h.run_steps(3);
    assert!(h.ctx.memory(|m| m.focused()).is_some(), "the cursor is in the chat box");
}

#[test]
fn the_help_window_lists_the_controls() {
    let _one = one_at_a_time();
    let project = example_project("help");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    h.key_press(egui::Key::F1);
    h.run_steps(3);
    assert!(h.query_by_label("Alt + click").is_some() && h.query_by_label("Right click").is_some());
    shot(&mut h, "help-window");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!h.state().help_open, "Esc closes it");
    click(&mut h, "Help");
    assert!(h.state().help_open, "so does the menu bar button open it");
}

#[test]
fn the_latest_card_stays_in_view_and_the_key_status_sits_under_the_key() {
    let _one = one_at_a_time();
    let project = example_project("latest");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let view = h.state().state.viewport.camera().4.expect("drawn");
    let latest = h.get_by_label("Latest").rect();
    assert!(latest.right() <= view.right() + 4.0, "{latest:?} is cut off at {view:?}");

    h.state_mut().settings_open = true;
    h.run_steps(3);
    let key = h.get_by_label("API key").rect();
    let status = h.get_by_label_contains("Not set. Get one at").rect();
    assert!(status.top() >= key.top(), "the status belongs under the key: {status:?} {key:?}");
}

#[test]
fn the_default_view_uses_plain_words() {
    let _one = one_at_a_time();
    let project = example_project("plain");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    assert!(h.query_by_label("Ready").is_some() && h.query_by_label_contains("build123d").is_none(), "the bar says Ready, not the worker's version");
    assert!(h.query_by_label("Build time").is_some(), "the advanced layout keeps the detail");
    h.state_mut().set_experience(settings::Explain::Beginner, true);
    h.run_steps(4);
    assert!(h.query_by_label("Build time").is_none() && h.query_by_label("Faces / edges").is_none());
    assert!(h.query_by_label_contains("effort").is_none(), "no effort setting for a beginner");
}

#[test]
fn opening_a_folder_finds_its_project_or_offers_to_make_one() {
    let _one = one_at_a_time();
    let project = example_project("open-folder");
    let other = example_project("open-folder-other");
    let mut h = harness(&other);
    wait_until(&mut h, "the first build", built);

    // A part's snippet folder opens the project it belongs to.
    h.state_mut().open_folder(project.join("RodBracket"));
    h.step();
    assert_eq!(h.state().state.project_dir, project);
    assert!(h.state().make_project.is_none());

    // A plain folder is offered to become a project.
    let plain = sandbox_dirs().join("projects").join("just-a-folder");
    let _ = std::fs::remove_dir_all(&plain);
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("notes.txt"), "keep me").unwrap();
    h.state_mut().open_folder(plain.clone());
    h.step();
    h.step();
    assert!(h.get_all_by_label_contains("isn't an InterCraft project yet").count() >= 1);
    click(&mut h, "Make it a project");
    h.step();
    assert_eq!(h.state().state.project_dir, plain);
    assert!(plain.join("project.json").exists() && plain.join("brief.md").exists());
    assert_eq!(std::fs::read_to_string(plain.join("notes.txt")).unwrap(), "keep me", "other files are left alone");
}

#[test]
fn a_worker_that_stops_is_restarted_and_the_rest_still_builds() {
    let _one = one_at_a_time();
    let project = example_project("restart");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/tests/fixtures/kit.step");
    h.state_mut().state.start_import(&kit);
    wait_until(&mut h, "the file to be read", asking);
    click(&mut h, "Separate parts in a group");
    wait_until(&mut h, "the bodies to be built", |app| app.state.import.is_none() && built(app) && app.state.shown.len() == 5);

    // Out of memory halfway through a rebuild: the worker process just ends.
    let s = &mut h.state_mut().state;
    s.shown.clear();
    s.rebuild_all();
    s.worker.as_mut().unwrap().kill();
    wait_until(&mut h, "everything to build again", |app| built(app) && app.state.shown.len() == 5);
    let s = &h.state().state;
    assert!(s.worker.is_some(), "the worker should have been restarted");
    assert!(s.worker_status.contains("restarted") || s.worker_status.contains("ready"), "{}", s.worker_status);
}

#[test]
fn a_projects_chat_comes_back_when_it_is_reopened() {
    use intercraft_llm::ChatEvent;
    let _one = one_at_a_time();
    let project = example_project("chat-kept");
    let other = example_project("chat-other");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    // One turn: a question, a tool call that's still running, some text.
    let chat = &mut h.state_mut().state.chat;
    chat.inject(ChatEvent::ReplyStarted { model: "test-model".into() });
    chat.inject(ChatEvent::TextDelta("Made the bore 8.2 mm.".into()));
    chat.inject(ChatEvent::ToolStarted { id: "t1".into(), name: "set_param".into(), input: serde_json::json!({ "part": "RodBracket" }) });
    chat.inject(ChatEvent::ToolFinished { id: "t1".into(), ok: true, output: serde_json::json!({ "ok": true, "big": "x".repeat(9000) }) });
    chat.inject(ChatEvent::ToolStarted { id: "t2".into(), name: "view_model".into(), input: serde_json::json!({}) });
    chat.inject(ChatEvent::Cost(0.5));
    let sessions = serde_json::json!({
        "claude_code": { "session_id": "saved-session-1234" },
        "anthropic": { "messages": [{ "role": "user", "content": "make the bore bigger" }] },
    });
    chat.finish_turn("make the bore bigger", sessions);
    let file = project.join(".intercraft/chat.json");
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.len() < 8000, "long tool results should be shortened, the file is {} bytes", saved.len());
    assert!(!saved.to_lowercase().contains("api_key") && !saved.contains("sk-"), "no keys in a saved chat");

    // Another project has its own, empty chat.
    h.state_mut().open(other.clone());
    h.step();
    let (lines, restore) = h.state().state.chat.transcript();
    assert!(lines.len() == 1 && lines[0].contains("new conversation"), "{lines:?}");
    assert!(restore.is_none());

    // Back again: the conversation is on screen and the model gets its context.
    h.state_mut().open(project.clone());
    h.step();
    let (lines, restore) = h.state().state.chat.transcript();
    assert_eq!(lines[0], "user: make the bore bigger");
    // The call that never finished reads as failed, not as still running.
    assert_eq!(lines[1], "assistant: Made the bore 8.2 mm. [set_param true] [view_model false]");
    assert!(lines[2].starts_with("notice: Picked up this project's chat (2 messages)"), "{lines:?}");
    let restore = restore.expect("the saved conversations go to the worker");
    assert_eq!(restore["claude_code"]["session_id"], "saved-session-1234");
    let recap = restore["claude_code"]["recap"].as_str().unwrap();
    assert!(recap.contains("User: make the bore bigger") && recap.contains("Made the bore 8.2 mm."), "{recap}");
    assert_eq!(restore["anthropic"]["messages"][0]["content"], "make the bore bigger");
    assert!(h.state().state.chat.cost_line().is_some_and(|(text, _)| text.contains("0.50")), "the running cost comes back");

    // New chat forgets it for good.
    for _ in 0..4 {
        h.step();
    }
    click(&mut h, "New chat");
    h.step();
    assert!(!file.exists(), "{:?}", h.state().state.chat.transcript().0);
    h.state_mut().open(other);
    h.state_mut().open(project);
    h.step();
    assert!(h.state().state.chat.transcript().0[0].contains("new conversation"));
}

fn asking(app: &App) -> bool {
    matches!(app.state.import.as_ref().map(|i| &i.stage), Some(import::Stage::Asking(..)))
}

#[test]
fn an_assembly_can_be_split_into_a_group_or_kept_whole() {
    let _one = one_at_a_time();
    let project = example_project("split");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    // A base plate and a hinge sub-assembly with two leaves and a pin.
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/tests/fixtures/kit.step");

    h.state_mut().state.start_import(&kit);
    wait_until(&mut h, "the file to be read", asking);
    assert!(h.get_all_by_label_contains("holds 4 bodies").count() >= 1);
    assert!(h.get_all_by_label_contains("Base, Leaf ×2, Pin").count() >= 1);
    shot(&mut h, "import-choice");
    click(&mut h, "Separate parts in a group");
    wait_until(&mut h, "the bodies to be built", |app| {
        app.state.import.is_none() && built(app) && app.state.shown.contains_key("Leaf_2")
    });
    assert_eq!(part_names(&h), ["RodBracket", "Base", "Leaf", "Leaf_2", "Pin"]);
    assert_eq!(h.state().state.history.undo_label(), Some("Import 'kit' (4 parts)"));

    // The group is listed, and opens to show the part picked in the 3D view.
    assert!(h.get_all_by_label_contains("kit  (4)").count() >= 1);
    h.state_mut().state.selected_part = Some("Pin".into());
    h.step();
    h.step();
    assert!(h.get_all_by_label("Pin").count() >= 1, "the group didn't open to show Pin");
    // The hinge was a sub-assembly in the file, so it's a group inside the import.
    assert!(h.get_all_by_label_contains("Hinge  (3)").count() >= 1);
    let pin = h.state().state.project.as_ref().unwrap().part("Pin").unwrap().group.clone();
    assert_eq!(pin.as_deref(), Some("kit/Hinge"));

    // Any part can be tidied into a group by hand, nested with a path.
    h.state_mut().state.set_part_group("RodBracket", "Fixtures/Brackets").unwrap();
    h.step();
    h.step();
    assert!(h.get_all_by_label_contains("Fixtures  (1)").count() >= 1);
    assert_eq!(h.state().state.history.undo_label(), Some("Put 'RodBracket' in group 'Fixtures/Brackets'"));
    // The Move to group window lists the groups there are.
    h.state_mut().state.rename = Some((RenameTarget::PartGroup("Base".into()), "kit".into(), None));
    h.step();
    h.step();
    assert!(h.get_all_by_label("kit/Hinge").count() >= 1, "existing groups should be offered");
    shot(&mut h, "import-group");
    h.state_mut().state.rename = None;
    h.state_mut().state.rename_group("Fixtures", "").unwrap();
    h.state_mut().state.rename_group("Brackets", "").unwrap();
    h.step();
    assert_eq!(h.state().state.project.as_ref().unwrap().part("RodBracket").unwrap().group, None);

    h.state_mut().state.rename_group("kit", "Hinge kit").unwrap();
    h.step();
    assert!(h.get_all_by_label_contains("Hinge kit  (4)").count() >= 1);
    h.state_mut().state.delete_group("Hinge kit");
    h.step();
    assert_eq!(part_names(&h), ["RodBracket"]);

    // Kept whole, it's one part as before.
    h.state_mut().state.start_import(&kit);
    wait_until(&mut h, "the file to be read again", asking);
    click(&mut h, "Import as one part");
    wait_until(&mut h, "the whole file to build", |app| built(app) && app.state.shown.contains_key("kit"));
    let app = h.state();
    let part = app.state.project.as_ref().unwrap().part("kit").unwrap();
    assert_eq!((part.source.as_deref(), part.group.as_deref()), (Some("imports/kit.step"), None));
}

fn part_names(h: &Harness<'static, App>) -> Vec<String> {
    let project = h.state().state.project.as_ref().expect("a project is loaded");
    project.project.parts.iter().map(|p| p.name.clone()).collect()
}

#[test]
fn hide_delete_and_undo_a_part() {
    let _one = one_at_a_time();
    let project = example_project("undo");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    // The eye hides the part, and the toolbar offers to bring it back.
    click(&mut h, "Hide RodBracket");
    assert!(h.state().state.hidden.contains("RodBracket"));
    h.get_by_label_contains("Show all (1 hidden)");
    shot(&mut h, "part_hidden");
    click(&mut h, "Show RodBracket");
    assert!(h.state().state.hidden.is_empty());

    // Delete it, then bring it back from the Edit menu.
    h.state_mut().state.delete_part("RodBracket");
    h.step();
    assert!(part_names(&h).is_empty());
    click(&mut h, "Edit");
    shot(&mut h, "menu_edit");
    h.get_by_label_contains("Undo: Delete part 'RodBracket'").click();
    wait_until(&mut h, "the part to come back", built);
    assert_eq!(part_names(&h), ["RodBracket"]);

    // Ctrl+Y redoes the delete and Ctrl+Z undoes it again.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Y);
    h.step();
    h.step();
    assert!(part_names(&h).is_empty(), "{}", h.state().state.worker_status);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    wait_until(&mut h, "the part to come back again", built);
    assert_eq!(part_names(&h), ["RodBracket"]);

    click(&mut h, "Edit");
    shot(&mut h, "menu_edit_again");
    h.get_by_label_contains("History").hover();
    h.step();
    h.step();
    shot(&mut h, "menu_history");
    // In the history list, as "Redo: ..." in the Edit menu, and in the status bar.
    assert_eq!(h.get_all_by_label_contains("Delete part 'RodBracket'").count(), 3);
}

fn latest_volume(app: &App, part: &str, feature: &str) -> Option<f64> {
    let entry = app.state.results.get(&(part.to_owned(), feature.to_owned()))?;
    if entry.stale {
        return None;
    }
    Some(entry.result.report.as_ref()?.volume)
}

fn saved_param(project: &Path, feature: usize, name: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(project.join("project.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    json["parts"][0]["features"][feature]["params"][name].clone()
}

#[test]
fn drag_a_parameter_previews_then_saves_once() {
    let _one = one_at_a_time();
    let project = example_project("params");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let before = latest_volume(h.state(), "RodBracket", "f040").unwrap();

    // The Inspector follows the latest step, the fillet, whose only parameter is radius = 3.
    let field = h.get_by_role(egui::accesskit::Role::SpinButton).rect();
    h.drag_at(field.center());
    h.step();
    h.hover_at(field.center() + egui::vec2(25.0, 0.0));
    h.step();
    let dragged = h.state().state.param_drag.clone().expect("dragging radius");
    assert_eq!(dragged.field.label(), "radius");
    assert!(dragged.value > 3.0 && dragged.value.fract() == 0.0, "whole steps: {}", dragged.value);

    // The part rebuilds with the dragged value, but nothing is saved yet.
    wait_until(&mut h, "the preview build", |app| {
        let s = &app.state;
        s.building.is_empty() && s.param_drag.as_ref().is_some_and(|d| d.sent == Some(d.value))
    });
    let preview = latest_volume(h.state(), "RodBracket", "f040").unwrap();
    assert!(preview < before, "a bigger fillet removes material ({preview} vs {before})");
    assert_eq!(saved_param(&project, 3, "radius"), 3);
    shot(&mut h, "param_drag");

    // Letting go saves it once, as one undo step.
    h.drop_at(field.center() + egui::vec2(25.0, 0.0));
    h.step();
    h.step();
    assert!(h.state().state.param_drag.is_none());
    assert_eq!(saved_param(&project, 3, "radius"), dragged.value as i64);
    let undo = h.state().state.history.undo_label().unwrap_or_default().to_owned();
    assert_eq!(undo, format!("Set radius = {} on 'Edge fillets'", dragged.value as i64));

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.step();
    h.step();
    assert_eq!(saved_param(&project, 3, "radius"), 3);
}

#[test]
fn section_view_cuts_the_model_open() {
    let _one = one_at_a_time();
    let project = example_project("section");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    click(&mut h, "Section");
    let section = h.state().state.viewport.section.expect("section is on");
    assert_eq!(section.axis, 1);
    // The bracket is 30 mm deep, centred on the origin.
    assert!(section.offset.abs() < 0.01, "starts through the middle: {}", section.offset);
    shot(&mut h, "section_y");

    click(&mut h, "X");
    let flipped = h.state().state.viewport.section.unwrap().flip;
    click(&mut h, "Flip");
    let section = h.state().state.viewport.section.unwrap();
    assert!(section.axis == 0 && section.flip != flipped);
    shot(&mut h, "section_x_flipped");

    // Nothing can be picked in the half that was cut away.
    let centre = h.get_by_label("Section").rect().center() + egui::vec2(300.0, 300.0);
    let state = &mut h.state_mut().state;
    state.viewport.section = Some(viewport::Section { axis: 2, offset: -1000.0, flip: false });
    assert!(state.viewport.pick(centre).is_none(), "everything is above the plane, so cut away");

    click(&mut h, "Section");
    assert!(h.state().state.viewport.section.is_none());
}

#[test]
fn duplicate_rename_and_move_a_part() {
    let _one = one_at_a_time();
    let project = example_project("assembly");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    h.state_mut().state.duplicate_part("RodBracket");
    wait_until(&mut h, "the copy to build", |app| built(app) && app.state.shown.len() == 2);
    assert_eq!(part_names(&h), ["RodBracket", "RodBracket_copy"]);
    assert_eq!(h.state().state.selected_part.as_deref(), Some("RodBracket_copy"));

    // Rename through the window, with a bad name refused first.
    h.state_mut().state.rename = Some((RenameTarget::Part("RodBracket_copy".into()), "bad name!".into(), None));
    h.step();
    click(&mut h, "Rename");
    assert_eq!(part_names(&h)[1], "RodBracket_copy", "a bad name changes nothing");
    h.state_mut().state.rename = Some((RenameTarget::Part("RodBracket_copy".into()), "Twin".into(), None));
    h.step();
    click(&mut h, "Rename");
    assert_eq!(part_names(&h), ["RodBracket", "Twin"]);
    assert!(h.state().state.rename.is_none());
    wait_until(&mut h, "the renamed part to build", |app| built(app) && app.state.shown.contains_key("Twin"));

    // Move it 60 mm along X with the Placement controls.
    click(&mut h, "Placement");
    let field = h.get_by_label("position X").rect();
    h.drag_at(field.center());
    h.step();
    h.hover_at(field.center() + egui::vec2(120.0, 0.0));
    h.step();
    let moving = h.state().state.param_drag.clone().expect("dragging the position");
    assert!(moving.value > 1.0);
    h.drop_at(field.center() + egui::vec2(120.0, 0.0));
    h.step();
    h.step();
    wait_until(&mut h, "the moved part", built);
    let twin = h.state().state.project.as_ref().unwrap().part("Twin").unwrap().clone();
    assert_eq!(twin.position[0], moving.value);
    let bbox = h.state().state.results[&("Twin".to_owned(), "f040".to_owned())].result.report.clone().unwrap();
    assert!((bbox.bbox_min[0] - (moving.value - 20.0)).abs() < 1e-6, "the mesh moved with it: {bbox:?}");
    assert_eq!(h.state().state.history.undo_label(), Some("Move 'Twin'"));
    h.state_mut().state.viewport.fit();
    h.step();
    shot(&mut h, "assembly_moved");

    // The copy now overlaps the original, and the fit check says so.
    click(&mut h, "Fit check");
    wait_until(&mut h, "the fit check", |app| app.state.fit.as_ref().is_some_and(|f| f.clashes().is_some()));
    assert_eq!(h.state().state.fit.as_ref().unwrap().clashes(), Some(1));
    h.get_by_label_contains("RodBracket / Twin: overlap");
    shot(&mut h, "fit_clash");

    // Moving it clear runs the check again by itself.
    h.state_mut().state.commit_param(params::ParamCommit {
        part: "Twin".into(),
        field: params::Field::Position(0),
        value: 60.into(),
    });
    wait_until(&mut h, "the second fit check", |app| built(app) && app.state.fit.as_ref().is_some_and(|f| f.clashes() == Some(0)));
    h.step();
    h.get_by_label_contains("RodBracket / Twin: 20 mm clear");
    h.state_mut().state.viewport.fit();
    h.step();
    shot(&mut h, "fit_clear");
}

/// Ask for a picture the way the model does, while the app keeps running.
fn view_through_the_tool(h: &mut Harness<'static, App>, project: &Path, args: serde_json::Value) -> Vec<u8> {
    view_answer(h, project, args).0
}

/// The picture and the rest of the tool's answer (markers, notes).
fn view_answer(h: &mut Harness<'static, App>, project: &Path, args: serde_json::Value) -> (Vec<u8>, serde_json::Value) {
    let dir = project.to_path_buf();
    let call = std::thread::spawn(move || intercraft_tools::ToolHost::new(dir).call("view_model", &args));
    let started = Instant::now();
    while !call.is_finished() {
        assert!(started.elapsed() < Duration::from_secs(30), "the viewer never answered");
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    let result = call.join().unwrap().expect("view_model works");
    let data = result[intercraft_tools::IMAGE_KEY].as_str().expect("a picture");
    // Decode the base64 by hand: the test has no decoder crate either.
    let value = |c: u8| b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().position(|t| *t == c);
    let mut bytes = Vec::new();
    for chunk in data.as_bytes().chunks(4) {
        let n = chunk.iter().fold(0u32, |n, c| n << 6 | value(*c).unwrap_or(0) as u32);
        let keep = 3 - chunk.iter().filter(|c| **c == b'=').count();
        bytes.extend_from_slice(&n.to_be_bytes()[1..1 + keep]);
    }
    (bytes, result)
}

#[test]
fn pictures_can_show_a_group_with_numbered_parts() {
    let _one = one_at_a_time();
    let project = example_project("view-labels");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/tests/fixtures/kit.step");
    h.state_mut().state.start_import(&kit);
    wait_until(&mut h, "the file to be read", asking);
    click(&mut h, "Separate parts in a group");
    wait_until(&mut h, "the bodies to be built", |app| app.state.import.is_none() && built(app) && app.state.shown.len() == 5);

    let (png, answer) = view_answer(&mut h, &project, serde_json::json!({ "part": "kit/Hinge", "labels": true }));
    std::fs::write(std::env::temp_dir().join("intercraft-ui/view_labels.png"), &png).unwrap();
    // The hinge's three parts, numbered; nothing outside the group.
    let markers = answer["markers"].as_object().expect("markers come back");
    let mut named: Vec<&str> = markers.values().filter_map(|v| v.as_str()).collect();
    named.sort();
    assert_eq!(named, ["Leaf", "Leaf_2", "Pin"], "{answer}");
    assert_eq!(answer["showing"], "3 of 5 parts");

    // The markers are in the picture: some pixels have the marker colour.
    let mut reader = png::Decoder::new(std::io::Cursor::new(&png)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    let marked = pixels.as_chunks::<4>().0.iter().filter(|p| p[..3] == [255, 214, 64]).count();
    assert!(marked > 300, "only {marked} marker pixels");

    // Without labels, no markers and no key.
    let (plain, answer) = view_answer(&mut h, &project, serde_json::json!({ "parts": ["Base", "Pin"] }));
    assert!(answer.get("markers").is_none());
    assert_eq!(answer["showing"], "2 of 5 parts");
    assert_ne!(plain, png);
}

#[test]
fn the_model_can_look_at_the_part() {
    let _one = one_at_a_time();
    let project = example_project("view");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    assert_eq!(intercraft_tools::IMAGE_KEY, intercraft_llm::IMAGE_KEY);
    let camera_before = h.state().state.viewport.section;

    let out = std::env::temp_dir().join("intercraft-ui");
    std::fs::create_dir_all(&out).unwrap();
    let mut pictures = Vec::new();
    for (name, args) in [
        ("view_iso", serde_json::json!({})),
        ("view_front", serde_json::json!({ "view": "front", "part": "RodBracket" })),
        ("view_cut", serde_json::json!({ "view": "iso", "section": { "axis": "x", "offset": 0, "flip": false } })),
    ] {
        let png = view_through_the_tool(&mut h, &project, args);
        assert_eq!(&png[1..4], b"PNG");
        std::fs::write(out.join(format!("{name}.png")), &png).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(&png)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (viewport::SHOT_SIZE, viewport::SHOT_SIZE));
        // The part is in the picture: not every pixel is background.
        let corner = pixels[..4].to_vec();
        let drawn = pixels.as_chunks::<4>().0.iter().filter(|p| p.as_slice() != corner.as_slice()).count();
        assert!(drawn > 20_000, "{name}: only {drawn} pixels differ from the background");
        pictures.push(png);
    }
    assert_ne!(pictures[0], pictures[1]);
    assert_ne!(pictures[0], pictures[2], "the section changes the picture");
    assert_eq!(h.state().state.viewport.section, camera_before, "the user's own view is untouched");
    assert!(intercraft_tools::view_requests(&project).is_empty());
}

fn step_labels(h: &Harness<'static, App>) -> Vec<String> {
    let project = h.state().state.project.as_ref().expect("a project is loaded");
    project.project.parts[0].features.iter().map(|f| f.label.clone()).collect()
}

#[test]
fn steps_can_be_moved_renamed_and_recoded() {
    let _one = one_at_a_time();
    let project = example_project("steps");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    // Reorder: the slit before the bore, then back with undo.
    h.state_mut().state.move_step("RodBracket", "f030", -1);
    assert_eq!(step_labels(&h), ["Base block", "Clamp slit", "Rod bore", "Edge fillets"]);
    assert_eq!(h.state().state.history.undo_label(), Some("Reorder RodBracket"));
    h.state_mut().state.move_step("RodBracket", "f010", -1);
    assert!(h.state().state.worker_status.contains("already at that end"));
    h.state_mut().state.undo();
    assert_eq!(step_labels(&h)[1], "Rod bore");

    // Rename a step through the window.
    let target = RenameTarget::Step { part: "RodBracket".into(), feature: "f020".into(), label: "Rod bore".into() };
    h.state_mut().state.rename = Some((target, "Shaft bore".into(), None));
    h.step();
    h.step();
    click(&mut h, "Rename");
    assert_eq!(step_labels(&h)[1], "Shaft bore");

    // Edit the code of the fillet step in the Inspector: double the radius.
    wait_until(&mut h, "the rebuild", built);
    let before = latest_volume(h.state(), "RodBracket", "f040").unwrap();
    click(&mut h, "Code");
    h.get_by_label("Step code");
    let draft = h.state_mut().state.code_draft.as_mut().expect("the code box is open");
    assert!(draft.text.contains("fillet"));
    draft.text = draft.text.replace(r#"p["radius"]"#, r#"p["radius"] * 2"#);
    h.step();
    h.get_by_label("Not applied yet");
    shot(&mut h, "step_code");
    click(&mut h, "Apply");
    wait_until(&mut h, "the edited step to build", |app| {
        built(app) && latest_volume(app, "RodBracket", "f040").is_some_and(|v| (v - before).abs() > 1.0)
    });
    assert!(latest_volume(h.state(), "RodBracket", "f040").unwrap() < before, "a bigger fillet removes more");
    let saved = std::fs::read_to_string(project.join("RodBracket/040_fillet.py")).unwrap();
    assert!(saved.contains(r#"p["radius"] * 2"#));
    assert_eq!(h.state().state.history.undo_label(), Some("Edit 'Edge fillets'"));

    // Code the sandbox refuses is saved like any edit and shows as a failed step.
    let draft = h.state_mut().state.code_draft.as_mut().unwrap();
    draft.text = "import os\npart = part\n".to_owned();
    h.step();
    click(&mut h, "Apply");
    wait_until(&mut h, "the refused step", |app| {
        app.state.building.is_empty()
            && app.state.results.get(&("RodBracket".to_owned(), "f040".to_owned())).is_some_and(|e| !e.stale && !e.result.ok)
    });
    h.state_mut().state.undo();
    wait_until(&mut h, "the undo to rebuild", built);
}

#[test]
fn openai_compatible_server_settings() {
    let _one = one_at_a_time();
    let project = example_project("server");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    // No model yet: the chat says what is missing instead of offering to send.
    h.state_mut().state.chat.use_server("http://localhost:11434/v1", "");
    h.step();
    h.get_by_label_contains("Ollama (this computer) · no model chosen");
    h.get_by_label_contains("set the server address and a model");

    h.state_mut().state.chat.use_server("http://localhost:11434/v1", "qwen3:14b");
    h.step();
    h.get_by_label_contains("qwen3:14b · Ollama (this computer)");
    h.state_mut().settings_open = true;
    h.step();
    h.step();
    for label in ["Server", "Images", "This model can read images", "None saved for this server"] {
        assert!(h.get_all_by_label_contains(label).count() >= 1, "settings are missing {label}");
    }
    shot(&mut h, "settings_server");

    // An address that would send a key in the clear is called out.
    h.state_mut().state.chat.use_server("http://example.com/v1", "m");
    h.step();
    h.step();
    h.get_by_label_contains("must start with https://");
}

/// Drag with a given button and keys held, in small steps like a real hand.
fn drag_with(h: &mut Harness<'static, App>, button: egui::PointerButton, keys: egui::Modifiers, from: egui::Pos2, to: egui::Pos2) {
    h.event(egui::Event::ModifiersChanged(keys));
    h.event(egui::Event::PointerMoved(from));
    h.step();
    h.event(egui::Event::PointerButton { pos: from, button, pressed: true, modifiers: keys });
    h.step();
    for t in [0.25, 0.5, 0.75, 1.0] {
        h.event(egui::Event::PointerMoved(from + (to - from) * t));
        h.step();
    }
    h.event(egui::Event::PointerButton { pos: to, button, pressed: false, modifiers: keys });
    h.step();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
}

#[test]
fn alt_click_puts_a_face_in_the_chat() {
    let _one = one_at_a_time();
    let project = example_project("reference");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let rect = h.state().state.viewport.camera().4.expect("drawn");
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.step();
    let pos = rect.center();
    h.event(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::ALT });
        h.step();
    }
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    wait_until(&mut h, "the reference", |app| app.state.chat.input_text().contains("@RodBracket."));
    let input = h.state().state.chat.input_text().to_owned();
    assert!(input.starts_with("@RodBracket.face") && input.ends_with(' '), "{input:?}");
    let note = h.state().state.chat.mention_note().expect("a note for the model");
    assert!(note.contains("of part 'RodBracket'") && note.contains("\"area\""), "{note}");
}

fn right_click(h: &mut Harness<'static, App>, pos: egui::Pos2) {
    h.event(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.step();
}

#[test]
fn right_click_menu_selects_and_pins_notes_the_model_sees() {
    let _one = one_at_a_time();
    let (mut h, project) = five_part_project("pins");
    let rect = h.state().state.viewport.camera().4.expect("drawn");
    let centre = rect.center();
    let under = h.state().state.viewport.pick(centre).expect("a part in the middle").part;

    // Select from the menu.
    right_click(&mut h, centre);
    assert!(h.state().state.menu.as_ref().is_some_and(|m| m.1.is_some()), "the menu opened on a part");
    click(&mut h, "Select");
    assert_eq!(h.state().state.selected_part.as_deref(), Some(under.as_str()));
    assert!(h.state().state.menu.is_none(), "the menu closes after a choice");

    // A pin with a note, saved with the project and given to the model.
    right_click(&mut h, centre);
    click(&mut h, "Add a pin here");
    h.get_by_label("Pin note").click();
    h.run_steps(2);
    h.get_by_label("Pin note").type_text("needs room for the cable");
    h.run_steps(2);
    click(&mut h, "Save");
    assert_eq!(h.state().state.pins.len(), 1);
    assert!(project.join("pins.json").exists());
    let mut agent = intercraft_tools::ToolHost::new(project.clone());
    let seen = agent.call("get_project", &serde_json::json!({})).unwrap();
    assert_eq!(seen["pins"][0]["note"], "needs room for the cable", "{}", seen["pins"]);
    assert_eq!(seen["pins"][0]["part"], under.as_str());
    shot(&mut h, "pin");

    // Click the pin to change or delete it.
    h.run_steps(2);
    click_at(&mut h, centre);
    click(&mut h, "Delete");
    assert!(h.state().state.pins.is_empty());
    assert!(!project.join("pins.json").exists());

    // Empty space offers the view instead.
    right_click(&mut h, rect.right_bottom() - egui::vec2(15.0, 15.0));
    assert!(h.state().state.menu.as_ref().is_some_and(|m| m.1.is_none()), "nothing under the pointer");
    click(&mut h, "Orthographic view");
    assert!(h.state().state.viewport.ortho);
}

#[test]
fn the_camera_moves_like_blender() {
    let _one = one_at_a_time();
    let project = example_project("camera");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let camera = |h: &Harness<'static, App>| h.state().state.viewport.camera();
    let rect = camera(&h).4.expect("drawn");
    let (from, to) = (rect.center(), rect.center() + egui::vec2(60.0, 30.0));

    // Shift + middle drag pans: the target moves, the view doesn't turn.
    let (target, yaw, pitch, distance, _) = camera(&h);
    drag_with(&mut h, egui::PointerButton::Middle, egui::Modifiers::SHIFT, from, to);
    let after = camera(&h);
    assert!(after.0.distance(target) > 1.0 && after.1 == yaw && after.2 == pitch, "{after:?}");
    // The same with the left button, for a touchpad.
    drag_with(&mut h, egui::PointerButton::Primary, egui::Modifiers::SHIFT, from, to);
    assert!(camera(&h).0.distance(after.0) > 1.0 && camera(&h).1 == yaw);

    // Ctrl + drag zooms; dragging down moves away.
    drag_with(&mut h, egui::PointerButton::Middle, egui::Modifiers::COMMAND, from, to);
    assert!(camera(&h).3 > distance * 1.1, "{:?}", camera(&h));

    // A plain middle drag orbits.
    drag_with(&mut h, egui::PointerButton::Middle, egui::Modifiers::NONE, from, to);
    assert!(camera(&h).1 != yaw);

    // O for no perspective, numpad 7 for the top, and clicking still picks the part.
    h.hover_at(rect.center());
    h.step();
    h.key_press(egui::Key::O);
    h.key_press(egui::Key::Num7);
    h.key_press(egui::Key::F);
    h.run_steps(3);
    assert!(h.state().state.viewport.ortho);
    assert!(camera(&h).2 > 1.5, "looking down: {:?}", camera(&h));
    shot(&mut h, "ortho-top");
    let picks = |h: &Harness<'static, App>| h.state().state.viewport.pick(rect.center()).is_some_and(|hit| hit.part == "RodBracket");
    assert!(picks(&h), "a click in the middle hits the part");
    // Zooming in without perspective never cuts into the model.
    for _ in 0..3 {
        drag_with(&mut h, egui::PointerButton::Middle, egui::Modifiers::COMMAND, to, from);
    }
    assert!(picks(&h), "zoomed in: {:?}", camera(&h));
    shot(&mut h, "ortho-zoomed");
}

fn drag(h: &mut Harness<'static, App>, from: egui::Pos2, to: egui::Pos2) {
    h.hover_at(from);
    h.step();
    h.drag_at(from);
    h.step();
    // Two moves, so the pen has something between the ends.
    h.hover_at(from + (to - from) * 0.5);
    h.step();
    h.hover_at(to);
    h.step();
    h.drop_at(to);
    h.step();
    h.step();
}

#[test]
fn a_sketch_over_the_model_goes_to_the_chat() {
    let _one = one_at_a_time();
    let project = example_project("sketch");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    let tab = h.state().dock.find_tab(&Tab::Sketch).expect("the sketch tab is in the layout");
    h.state_mut().dock.set_active_tab(tab).expect("the tab can be shown");
    h.step();
    h.step();

    // Draw over the top view. The bracket is 40 x 30, centred on the origin.
    let ctx = h.ctx.clone();
    h.state_mut().state.set_sketch_backdrop(&ctx, Some("top".into()));
    h.step();
    h.step();
    let canvas = h.get_by_label("Sketch canvas").rect();
    let at = |h: &Harness<'static, App>, p: [f64; 2]| {
        // Drawing must not move the canvas, or the sketch would jump under the pen.
        assert_eq!(h.get_by_label("Sketch canvas").rect(), canvas, "the canvas moved");
        h.state().state.sketch.to_screen(canvas, p)
    };

    // A red circle where a hole should go, a blue freehand line, and an arrow.
    click(&mut h, "Circle");
    let (a, b) = (at(&h, [-10.0, 5.0]), at(&h, [-7.0, 5.0]));
    drag(&mut h, a, b);
    click(&mut h, "blue pen");
    click(&mut h, "Pen");
    let (a, b) = (at(&h, [5.0, -10.0]), at(&h, [15.0, -4.0]));
    drag(&mut h, a, b);
    click(&mut h, "red pen");
    click(&mut h, "Arrow");
    let (a, b) = (at(&h, [-25.0, 22.0]), at(&h, [-11.0, 7.0]));
    drag(&mut h, a, b);
    // A dimension across the part: drawn 40 long, marked as the 50 the user wants.
    click(&mut h, "Dimension");
    let (a, b) = (at(&h, [-20.0, -18.0]), at(&h, [20.0, -18.0]));
    drag(&mut h, a, b);
    h.get_by_label("Sketch text").type_text("50");
    h.step();
    h.key_press(egui::Key::Enter);
    h.step();
    h.step();

    let items = h.state().state.sketch.items.clone();
    assert_eq!(items.len(), 4, "{items:?}");
    assert_eq!(items[0], sketch::Item::Circle { centre: [-10.0, 5.0], radius: 3.0, colour: 0 });
    assert!(matches!(&items[1], sketch::Item::Stroke { points, colour: 3 } if points.len() >= 3));
    assert!(matches!(&items[2], sketch::Item::Line { arrow: true, colour: 0, .. }));
    assert_eq!(items[3], sketch::Item::Dimension { a: [-20.0, -18.0], b: [20.0, -18.0], text: "50".into(), colour: 0 });

    // Colours get a meaning, which also shows as a legend on the picture.
    h.get_by_label("red meaning").click();
    h.step();
    h.get_by_label("red meaning").type_text("new M4 hole");
    h.step();
    h.step();
    h.state_mut().state.sketch.meanings[3] = "keep this area clear".into();
    h.step();
    shot(&mut h, "sketch_annotated");

    // Attach: the app asks the window for a screenshot and cuts the canvas out of it.
    // If this harness doesn't deliver one by itself, hand it over the way a window would.
    click(&mut h, "Attach to chat");
    let frame = h.render().expect("render");
    let size = [frame.width() as usize, frame.height() as usize];
    if h.state().state.sketch.capture != sketch::Capture::Idle {
        let image = std::sync::Arc::new(egui::ColorImage::from_rgba_unmultiplied(size, frame.as_raw()));
        h.event(egui::Event::Screenshot { viewport_id: egui::ViewportId::ROOT, user_data: Default::default(), image });
        h.step();
        h.step();
    }
    assert_eq!(h.state().state.sketch.capture, sketch::Capture::Idle);
    let area = canvas;

    let (png, summary) = h.state().state.chat.attached_sketch().cloned().expect("the sketch is attached");
    assert!(summary.contains("drawn over the top view of the model at true scale: sketch X is model X, sketch Y is model Y"), "{summary}");
    assert!(summary.contains("Colour key: red = new M4 hole; blue = keep this area clear."), "{summary}");
    assert!(summary.contains("red circle, diameter 6 mm, centre (-10, 5)"), "{summary}");
    assert!(summary.contains("red dimension marked \"50\" between (-20, -18) and (20, -18) (drawn 40 mm long)"), "{summary}");
    h.get_by_label("Sketch attached");

    // The picture is the canvas, cut out of the window, with the drawing in it.
    assert!(png.starts_with("iVBORw0KGgo"), "base64 of a PNG header");
    let (pixels, width, height) = sketch::crop(&egui::ColorImage::from_rgba_unmultiplied(size, frame.as_raw()), area, 1.0).unwrap();
    assert_eq!((width, height), (area.width().round() as u32, area.height().round() as u32));
    let red = pixels.as_chunks::<4>().0.iter().filter(|p| p[0] > 200 && p[1] < 110 && p[2] < 110).count();
    assert!(red > 150, "the red drawing is in the picture ({red} red pixels)");
    std::fs::write(std::env::temp_dir().join("intercraft-ui").join("sketch_sent.rgba"), &pixels).unwrap();

    // Remove takes it off again.
    shot(&mut h, "sketch_attached");
    // The Send button is still on screen with the attachment showing.
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 860.0));
    assert!(window.contains_rect(h.get_by_label("Send").rect()), "Send was pushed out of view");
    click(&mut h, "Remove");
    assert!(h.state().state.chat.attached_sketch().is_none());
}

#[test]
fn the_why_shows_on_the_timeline_and_in_the_inspector() {
    let _one = one_at_a_time();
    let project = example_project("why");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let why = "Leaves 3 mm of material round the bore so the clamp stays stiff.";
    let edit = intercraft_core::FeatureEdit { why: Some(why.into()), ..Default::default() };
    h.state_mut().state.edit_project(|p| p.edit_feature("RodBracket", "f040", edit).and_then(|()| p.save())).unwrap();
    h.step();
    h.step();
    // Once on the step card and once in the Inspector, which follows the latest step.
    assert_eq!(h.get_all_by_label_contains("so the clamp stays stiff").count(), 2);
    h.get_by_label("Why:");
    h.get_by_label_contains("Asked for: Round the vertical edges.");
    shot(&mut h, "step_why");
}

#[test]
fn explain_buttons_ask_the_chat() {
    let _one = one_at_a_time();
    let project = example_project("explain");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    // No provider set up: the button is there but does nothing.
    h.state_mut().state.chat.use_server("", "");
    h.step();
    h.get_by_label("Why is it like this?").click();
    h.step();
    assert!(h.state().state.chat.last_question().is_none());

    // With a provider (a local address nothing answers on), it asks about the shown step.
    h.state_mut().state.chat.use_server("http://127.0.0.1:9/v1", "test-model");
    h.step();
    click(&mut h, "Why is it like this?");
    let asked = h.state().state.chat.last_question().unwrap_or_default().to_owned();
    assert_eq!(asked, "Explain step 4, 'Edge fillets', of RodBracket: what it does and why it is designed this way. Keep it short and plain.");
    shot(&mut h, "explain_asked");
}

#[test]
fn the_brief_tab_shows_and_edits_the_brief() {
    let _one = one_at_a_time();
    let project = example_project("brief");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let tab = h.state().dock.find_tab(&Tab::Brief).expect("the brief tab is in the layout");
    h.state_mut().dock.set_active_tab(tab).expect("the tab can be shown");
    h.step();
    h.step();
    // The example has no brief file yet.
    h.get_by_label_contains("The brief is empty");

    click(&mut h, "Edit brief");
    h.state_mut().state.brief_draft = Some("# Brief

## What it is

A clamp for an 8 mm rod.
".into());
    h.step();
    h.get_by_label("Brief text");
    click(&mut h, "Save");
    assert!(h.state().state.brief_draft.is_none());
    let saved = std::fs::read_to_string(project.join("brief.md")).unwrap();
    assert!(saved.contains("A clamp for an 8 mm rod."));
    h.step();
    h.get_by_label_contains("A clamp for an 8 mm rod.");
    assert_eq!(h.state().state.history.undo_label(), Some("Update the brief"));
    shot(&mut h, "brief_tab");
}

/// Puts the explanation level and layout back when a test that changes them ends,
/// even if it fails, so the tests after it see the usual advanced layout.
struct RestoreExperience;

impl Drop for RestoreExperience {
    fn drop(&mut self) {
        let _ = settings::Settings::update(|s| {
            s.explain = settings::Explain::Standard;
            s.layout = settings::Layout::Advanced;
            s.onboarded = true;
        });
    }
}

#[test]
fn first_run_choice_sets_up_a_beginner() {
    let _one = one_at_a_time();
    let _restore = RestoreExperience;
    let project = example_project("first-run");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    h.state_mut().first_run = true;
    // A new window takes a few frames to size itself and settle.
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "first_run");
    click(&mut h, "I'm new to CAD");
    assert!(!h.state().first_run);
    assert!(h.state().state.simple);
    assert_eq!(h.state().state.chat.explain(), settings::Explain::Beginner);
    let saved = settings::Settings::load();
    assert_eq!((saved.explain, saved.layout, saved.onboarded), (settings::Explain::Beginner, settings::Layout::Simple, true));
    assert!(h.state().state.chat.system_prompt().contains("The user is new to CAD"));

    // The simple layout hides the code and the file path, and names parameters in words.
    h.step();
    h.step();
    assert_eq!(h.query_all_by_label("Code").count(), 0, "no Code section");
    assert_eq!(h.query_all_by_label_contains("040_fillet.py").count(), 0, "no file path");
    h.get_by_label("Radius");
    h.get_by_label("Move part");
    shot(&mut h, "simple_layout");

    // Back to expert and advanced from Settings.
    h.state_mut().set_experience(settings::Explain::Expert, false);
    h.step();
    h.step();
    h.get_by_label("Code");
    assert!(h.state().state.chat.system_prompt().contains("The user knows CAD"));
}

#[test]
fn the_caption_says_what_the_model_is_doing() {
    let _one = one_at_a_time();
    let project = example_project("caption");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    let input = serde_json::json!({ "part": "RodBracket", "label": "Rod bore", "why": "Sized for the 8 mm rod." });
    let started = intercraft_llm::ChatEvent::ToolStarted { id: "t1".into(), name: "add_feature".into(), input };
    h.state_mut().state.chat.inject(started);
    h.step();
    let (text, alpha) = h.state().state.chat.caption().map(|(t, a)| (t.to_owned(), a)).expect("a caption");
    assert_eq!((text.as_str(), alpha), ("Adding Rod bore on RodBracket: Sized for the 8 mm rod.", 1.0));
    shot(&mut h, "caption");

    // After the reply it lingers, then goes.
    h.state_mut().state.chat.inject(intercraft_llm::ChatEvent::Done);
    h.step();
    assert!(h.state().state.chat.caption().is_some());

    // A change from outside the chat (say a Claude Code terminal) gets a caption too.
    let edit = intercraft_core::FeatureEdit { label: Some("Rounded edges".into()), ..Default::default() };
    let mut loaded = intercraft_core::LoadedProject::load(&project).unwrap();
    loaded.edit_feature("RodBracket", "f040", edit).unwrap();
    loaded.save().unwrap();
    wait_until(&mut h, "the outside change", |app| app.state.outside_caption.shown().is_some());
    assert_eq!(h.state().state.outside_caption.shown().unwrap().0, "Edit 'Rounded edges'");
}

#[test]
fn the_chat_shows_what_replies_cost() {
    let _one = one_at_a_time();
    let project = example_project("cost");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let chat = &mut h.state_mut().state.chat;

    // A local model is free, and says so.
    chat.use_server("http://localhost:11434/v1", "qwen3");
    assert_eq!(chat.cost_line().unwrap().0, "Free: the model runs on this computer");
    // A hosted server without prices asks for them.
    chat.use_server("https://openrouter.ai/api/v1", "some-model");
    assert!(chat.cost_line().unwrap().0.contains("Enter the server's prices"));

    // The API: costs add up per reply and per conversation.
    chat.use_provider(settings::Provider::Anthropic);
    assert!(chat.cost_line().is_none(), "nothing to say before a reply");
    chat.inject(intercraft_llm::ChatEvent::Cost(0.0125));
    chat.inject(intercraft_llm::ChatEvent::Cost(0.0225));
    chat.inject(intercraft_llm::ChatEvent::Done);
    assert_eq!(chat.cost_line().unwrap().0, "Reply ~$0.035 · chat ~$0.035");
    chat.use_provider(settings::Provider::ClaudeCode);
    assert!(chat.cost_line().unwrap().0.ends_with("(subscription)"));
    // The panel sizes itself a frame after the line first appears.
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label_contains("chat ~$0.035");
    shot(&mut h, "cost_line");
}

#[test]
fn a_part_on_a_joint_is_shown_where_the_joint_puts_it() {
    let _one = one_at_a_time();
    let project = example_project("joint");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);

    // From outside, the way a Claude Code terminal would: a copy turned 90° on a hinge.
    let mut loaded = intercraft_core::LoadedProject::load(&project).unwrap();
    loaded.duplicate_part("RodBracket", Some("Arm")).unwrap();
    loaded.save().unwrap();
    loaded
        .add_joint(intercraft_core::Joint {
            name: "Arm pivot".into(),
            kind: intercraft_core::JointKind::Hinge,
            base: "RodBracket".into(),
            part: "Arm".into(),
            origin: [0.0, 0.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            min: 0.0,
            max: 90.0,
            at: 90.0,
            why: "Swings the arm round.".into(),
            continuous: false,
            follows: None,
        })
        .unwrap();
    loaded.save().unwrap();
    wait_until(&mut h, "the turned copy", |app| built(app) && app.state.shown.contains_key("Arm"));

    // The bracket is 40 x 30 in X and Y; turned a quarter about Z the copy is 30 x 40.
    let (lo, hi) = h.state().state.viewport.visible_bounds().unwrap();
    assert!((hi[0] - lo[0] - 40.0).abs() < 0.01 && (hi[1] - lo[1] - 40.0).abs() < 0.01, "{lo:?} {hi:?}");
    h.state_mut().state.selected_part = Some("Arm".into());
    h.step();
    h.step();
    h.get_by_label("Moves on Arm pivot: hinge, 0 to 90°, now 90°");
    assert_eq!(h.state().state.outside_caption.shown().unwrap().0, "Add joint 'Arm pivot'");
}

#[test]
fn dragging_one_shaft_turns_the_one_linked_to_it() {
    let _one = one_at_a_time();
    let project = example_project("linked");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let mut loaded = intercraft_core::LoadedProject::load(&project).unwrap();
    for (name, y) in [("Small", 60.0), ("Big", 120.0)] {
        loaded.duplicate_part("RodBracket", Some(name)).unwrap();
        loaded.set_placement(name, [0.0, y, 0.0], [0.0; 3]).unwrap();
        loaded
            .add_joint(intercraft_core::Joint {
                name: format!("{name} shaft"),
                kind: intercraft_core::JointKind::Hinge,
                base: "RodBracket".into(),
                part: name.into(),
                origin: [0.0, y, 0.0],
                axis: [0.0, 0.0, 1.0],
                min: 0.0,
                max: 360.0,
                at: 0.0,
                why: String::new(),
                continuous: true,
                follows: (name == "Big").then(|| intercraft_core::Follow { joint: "Small shaft".into(), ratio: -0.25, offset: 0.0 }),
            })
            .unwrap();
    }
    loaded.save().unwrap();
    wait_until(&mut h, "the copies", |app| built(app) && app.state.shown.contains_key("Big"));
    click(&mut h, "Motion");

    // Drag the small shaft past the end of its slider and hold it there a while.
    let rail = h.get_all_by_role(egui::accesskit::Role::Slider).next().unwrap().rect();
    let press = |h: &mut Harness<'static, App>, pos: egui::Pos2, pressed: bool| {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    };
    let start = rail.left_center() + egui::vec2(4.0, 0.0);
    h.event(egui::Event::PointerMoved(start));
    h.step();
    press(&mut h, start, true);
    let end = rail.right_center() + egui::vec2(30.0, 0.0);
    for i in 0..6 {
        h.event(egui::Event::PointerMoved(end + egui::vec2(i as f32, 0.0)));
        h.step();
    }
    let shown: Vec<f64> = h.state().state.shown_project().unwrap().joints.iter().map(|j| j.at).collect();
    assert_eq!(shown, [360.0, -90.0], "one turn, not wound on at the end, and the big shaft follows");
    // Turned a quarter, the big one is 40 deep instead of 30: it reaches 20 past its centre.
    let (_, hi) = h.state().state.viewport.visible_bounds().unwrap();
    assert!((hi[1] - 140.0).abs() < 0.01, "{hi:?}");
    shot(&mut h, "motion_linked");
    press(&mut h, end, false);
    h.step();
    let saved = intercraft_core::LoadedProject::load(&project).unwrap().project;
    assert_eq!(saved.joints.iter().map(|j| j.at).collect::<Vec<_>>(), [360.0, -90.0]);
    assert_eq!(h.state().state.history.undo_label(), Some("Move 'Small shaft' to 360°"));
}

#[test]
fn joints_move_in_the_motion_panel() {
    let _one = one_at_a_time();
    let project = example_project("motion");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let mut loaded = intercraft_core::LoadedProject::load(&project).unwrap();
    loaded.duplicate_part("RodBracket", Some("Arm")).unwrap();
    loaded
        .add_joint(intercraft_core::Joint {
            name: "Arm pivot".into(),
            kind: intercraft_core::JointKind::Hinge,
            base: "RodBracket".into(),
            part: "Arm".into(),
            origin: [0.0, 0.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            min: 0.0,
            max: 90.0,
            at: 0.0,
            why: String::new(),
            continuous: false,
            follows: None,
        })
        .unwrap();
    loaded.save().unwrap();
    wait_until(&mut h, "the copy", |app| built(app) && app.state.shown.contains_key("Arm"));
    // Both parts sit on top of each other: 40 x 30 from above.
    let depth = |h: &Harness<'static, App>| {
        let (lo, hi) = h.state().state.viewport.visible_bounds().unwrap();
        hi[1] - lo[1]
    };
    let saved = || intercraft_core::LoadedProject::load(&project).unwrap().project.joints[0].at;
    assert!((depth(&h) - 30.0).abs() < 0.01);

    click(&mut h, "Motion");
    h.get_by_label_contains("Drag to move");

    // Play swings the arm round without saving anything.
    click(&mut h, "Play");
    for _ in 0..30 {
        h.step();
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(depth(&h) > 31.0, "the arm has turned: {}", depth(&h));
    shot(&mut h, "motion_playing");
    click(&mut h, "Stop");
    assert!((depth(&h) - 30.0).abs() < 0.01, "back where it is saved");
    assert_eq!(saved(), 0.0);

    // Dragging the slider previews; letting go saves.
    let rail = h.get_by_role(egui::accesskit::Role::Slider).rect();
    let press = |h: &mut Harness<'static, App>, pos: egui::Pos2, pressed: bool| {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    };
    let start = rail.left_center() + egui::vec2(4.0, 0.0);
    h.event(egui::Event::PointerMoved(start));
    h.step();
    press(&mut h, start, true);
    let end = rail.right_center() + egui::vec2(30.0, 0.0);
    h.event(egui::Event::PointerMoved(end));
    h.step();
    h.step();
    assert!((depth(&h) - 40.0).abs() < 0.01, "turned a quarter while held: {}", depth(&h));
    assert_eq!(saved(), 0.0, "nothing saved while dragging");
    press(&mut h, end, false);
    h.step();
    assert_eq!(saved(), 90.0);
    assert_eq!(h.state().state.history.undo_label(), Some("Move 'Arm pivot' to 90°"));
    // Still shown turned while the copy rebuilds, and after.
    assert!((depth(&h) - 40.0).abs() < 0.01);
    wait_until(&mut h, "the rebuild", |app| built(app) && app.state.building.is_empty());
    h.step();
    assert!((depth(&h) - 40.0).abs() < 0.01);
    shot(&mut h, "motion_panel");

    // The copy sits inside the bracket at every angle, so the range check finds a clash.
    click(&mut h, "Check");
    wait_until(&mut h, "the range check", |app| {
        matches!(app.state.motion.check("Arm pivot"), Some(motion::Check::Done(..) | motion::Check::Failed(_)))
    });
    let Some(motion::Check::Done(text, clear)) = h.state().state.motion.check("Arm pivot").cloned() else {
        panic!("the check failed: {:?}", h.state().state.motion.check("Arm pivot"));
    };
    assert!(!clear && text.starts_with("Arm and RodBracket clash from 0° to 90°"), "{text}");
    h.step();
    h.get_by_label_contains("clash from 0° to 90°");
    shot(&mut h, "motion_check");
}

#[test]
fn several_questions_in_one_reply_are_answered_together() {
    let _one = one_at_a_time();
    let project = example_project("questions");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let chat = &mut h.state_mut().state.chat;
    chat.use_server("http://127.0.0.1:9/v1", "test-model");

    let ask = |id: &str, question: &str, a: &str, b: &str| {
        let input = serde_json::json!({ "question": question, "options": [{ "label": a }, { "label": b }] });
        intercraft_llm::ChatEvent::ToolStarted { id: id.into(), name: "ask_user".into(), input }
    };
    let shown = |id: &str| intercraft_llm::ChatEvent::ToolFinished {
        id: id.into(),
        ok: true,
        output: serde_json::json!({ "shown": true }),
    };
    chat.inject(ask("q1", "What will hold it to the wall?", "Two screws", "Adhesive strip"));
    chat.inject(shown("q1"));
    chat.inject(ask("q2", "How will it be made?", "3D printed", "Cut from wood"));
    chat.inject(shown("q2"));
    chat.inject(intercraft_llm::ChatEvent::Done);
    h.step();
    h.step();

    // One answer is not enough to send.
    click(&mut h, "Two screws");
    assert!(h.state().state.chat.last_question().is_none());
    shot(&mut h, "two_questions");

    click(&mut h, "3D printed");
    let sent = h.state().state.chat.last_question().unwrap_or_default().to_owned();
    assert_eq!(sent, "What will hold it to the wall? Two screws\nHow will it be made? 3D printed");
}

#[test]
fn design_terms_and_parameter_names_are_explained() {
    let _one = one_at_a_time();
    let _restore = RestoreExperience;
    let project = example_project("glossary");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    let labels = [("radius".to_owned(), "Corner rounding".to_owned())].into_iter().collect();
    let edit = intercraft_core::FeatureEdit {
        why: Some("A fillet takes the sharp corner off so it is nicer to hold.".into()),
        labels: Some(labels),
        ..Default::default()
    };
    h.state_mut().state.edit_project(|p| p.edit_feature("RodBracket", "f040", edit).and_then(|()| p.save())).unwrap();
    h.step();

    // The step's terms come with a plain explanation, unless the user chose Expert.
    let tip = h.state().state.glossary_tip("Edge fillets").expect("fillet is explained");
    assert!(tip.starts_with("Fillet: A rounded edge."));
    h.state_mut().set_experience(settings::Explain::Expert, false);
    assert!(h.state().state.glossary_tip("Edge fillets").is_none());

    // The simple layout uses the model's plain name for the parameter.
    h.state_mut().set_experience(settings::Explain::Beginner, true);
    h.step();
    h.step();
    h.get_by_label("Corner rounding");
    // Not the code name made readable ("Radius"): the model's label wins.
    assert_eq!(h.query_all_by_label("Radius").count(), 0);
}

#[test]
fn print_check_marks_problems_on_the_part() {
    let _one = one_at_a_time();
    let project = example_project("print");
    let mut h = harness(&project);
    wait_until(&mut h, "the first build", built);
    click(&mut h, "Print check");
    wait_until(&mut h, "the print check", |app| app.state.print_check.as_ref().is_some_and(|c| !c.markers().is_empty()));
    // The bracket's 1 mm clamp slit cuts a thin bridge above the bore.
    let markers = h.state().state.print_check.as_ref().unwrap().markers();
    assert!(markers.iter().any(|(_, _, kind)| kind == "thin wall" || kind == "overhang"), "{markers:?}");
    h.get_by_label("Print check: RodBracket");
    shot(&mut h, "print_check");
    click(&mut h, "Print check");
    assert!(h.state().state.print_check.is_none());
}

/// The example bracket plus a turned copy of it on a hinge, open in the viewer.
fn hinged_copy(name: &str, size: egui::Vec2) -> (Harness<'static, App>, PathBuf) {
    let project = example_project(name);
    sandbox_dirs();
    let dir = project.clone();
    let mut h = Harness::builder().with_size(size).wgpu().build_eframe(move |cc| App::new(cc, dir).expect("app starts"));
    wait_until(&mut h, "the first build", built);
    let mut loaded = intercraft_core::LoadedProject::load(&project).unwrap();
    loaded.duplicate_part("RodBracket", Some("Arm")).unwrap();
    loaded.set_placement("Arm", [0.0, 40.0, 0.0], [0.0; 3]).unwrap();
    let joint = intercraft_core::Joint {
        name: "Arm pivot".into(),
        kind: intercraft_core::JointKind::Hinge,
        base: "RodBracket".into(),
        part: "Arm".into(),
        origin: [0.0, 20.0, 0.0],
        axis: [0.0, 0.0, 1.0],
        min: 0.0,
        max: 90.0,
        at: 0.0,
        why: String::new(),
        continuous: false,
        follows: None,
    };
    loaded.add_joint(joint).unwrap();
    loaded.save().unwrap();
    wait_until(&mut h, "the copy", |app| built(app) && app.state.shown.contains_key("Arm"));
    (h, project)
}

fn settle(h: &mut Harness<'static, App>) {
    for _ in 0..30 {
        h.step();
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn panels_keep_clear_of_the_toolbar_and_each_other() {
    let _one = one_at_a_time();
    for (size, name) in [(egui::vec2(1000.0, 640.0), "small"), (egui::vec2(1250.0, 760.0), "medium")] {
        let (mut h, _) = hinged_copy(&format!("panels-{name}"), size);
        for button in ["Motion", "Print check", "Fit check"] {
            click(&mut h, button);
        }
        settle(&mut h);
        shot(&mut h, &format!("panels_{name}_window"));
        // No egui warnings about widgets sharing an id (red boxes over the panels).
        assert!(id_clashes(&h).is_empty(), "{name}: {:#?}", id_clashes(&h));

        // The chat's own header: the model's name gives way to the buttons.
        let model = h.get_by_label_contains("effort high").rect();
        assert!(!model.intersects(h.get_by_label("New chat").rect()), "{name}: {model:?}");

        let toolbar = h.state().state.toolbar;
        let fit_title = h.query_all_by_label("Fit check").map(|n| n.rect()).find(|r| !toolbar.contains_rect(*r)).unwrap();
        let (print, motion) = if name == "small" {
            // Narrow: only the one opened last is expanded, the others are a line each.
            (h.get_by_label("Show print check").rect(), h.get_by_label("Show motion").rect())
        } else {
            (
                h.get_by_label_contains("Print check: ").rect().union(h.get_by_label_contains("g of PLA").rect()),
                h.get_by_label_contains("Drag to move").rect().union(h.get_by_label("Arm pivot").rect()),
            )
        };
        // The copy was saved from outside the app, so a review panel is showing too.
        let review = h.get_by_label_contains("to review").rect().union(h.get_by_label("Keep").rect());
        let panels = [(fit_title, "fit"), (print, "print"), (motion, "motion"), (review, "review")];
        for (i, (panel, what)) in panels.iter().enumerate() {
            assert!(!panel.intersects(toolbar), "{name}: the {what} panel covers the toolbar: {panel:?} {toolbar:?}");
            for (other, also) in &panels[i + 1..] {
                assert!(!panel.intersects(*other), "{name}: {what} {panel:?} covers {also} {other:?}");
            }
            if let Some(caption) = h.state().state.caption_rect {
                assert!(!panel.intersects(caption), "{name}: {what} {panel:?} covers the caption {caption:?}");
            }
        }
        if name == "small" {
            click(&mut h, "Show motion");
            h.run_steps(2);
            assert!(h.query_by_label_contains("Drag to move").is_some(), "the chosen panel opens");
            assert!(h.query_by_label("Show fit check").is_some(), "and the others fold away");
        }
    }
}

#[test]
fn moving_a_joint_hides_old_checks_and_needs_no_caption() {
    let _one = one_at_a_time();
    let (mut h, _) = hinged_copy("own-edit", egui::vec2(1400.0, 860.0));
    click(&mut h, "Motion");
    click(&mut h, "Fit check");
    settle(&mut h);
    assert!(!h.state().state.viewport.hide_overlays);
    click(&mut h, "Play");
    settle(&mut h);
    assert!(h.state().state.viewport.hide_overlays, "clash volumes are hidden while the joint plays");
    click(&mut h, "Stop");
    assert!(!h.state().state.viewport.hide_overlays);

    // A change made in the app says so in the status bar, not in a caption as well.
    h.state_mut().state.outside_caption = Default::default();
    let edit = intercraft_core::JointEdit { at: Some(60.0), ..Default::default() };
    h.state_mut().state.edit_project(|p| p.edit_joint("Arm pivot", edit).and_then(|()| p.save())).unwrap();
    h.step();
    assert!(h.state().state.outside_caption.shown().is_none(), "{:?}", h.state().state.outside_caption.shown());
}

#[test]
fn switching_project_leaves_nothing_of_the_old_one() {
    let _one = one_at_a_time();
    let (mut h, project) = hinged_copy("switch", egui::vec2(1400.0, 860.0));
    for name in ["Motion", "Print check", "Fit check", "Section"] {
        click(&mut h, name);
    }
    settle(&mut h);

    // A part's own folder opens the project it belongs to.
    h.state_mut().open_folder(project.join("RodBracket"));
    h.step();
    assert_eq!(h.state().state.project_dir, project.join("RodBracket").parent().unwrap());

    // A plain folder is offered to become a project, and switching clears the old one away.
    let empty = sandbox_dirs().join(format!("plain-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&empty);
    std::fs::create_dir_all(&empty).unwrap();
    h.state_mut().open_folder(empty.clone());
    h.step();
    h.step();
    shot(&mut h, "make_project_offer");
    click(&mut h, "Make it a project");
    settle(&mut h);
    let app = &h.state().state;
    assert_eq!(app.project_dir, empty);
    assert!(app.project.as_ref().unwrap().project.parts.is_empty());
    assert!(app.fit.is_none() && app.print_check.is_none() && app.viewport.section.is_none());
    assert!(!app.motion.open && app.outside_caption.shown().is_none());
    assert!(app.viewport.visible_bounds().is_none(), "no old meshes");
    shot(&mut h, "switched_project");
}

// Real model runs (docs/test-plan.md section 18). These use the real Claude Code and so
// the user's plan: they only run when asked for by name, one scenario at a time.
//
//   $env:INTERCRAFT_MODEL_RUN = "M-01"
//   cargo test -p intercraft real_model_run -- --ignored --nocapture
//
// The report is printed and saved to %TEMP%/intercraft-ui/model-run-<id>.md.
mod model_run {
    use super::*;
    use intercraft_core::{JointKind, LoadedProject, BRIEF_TEMPLATE};
    use serde_json::Value;

    struct Scenario {
        id: &'static str,
        prompt: &'static str,
        beginner: bool,
    }

    const SCENARIOS: [Scenario; 2] = [
        Scenario { id: "M-01", prompt: "a wall hook for a 20 mm broom handle", beginner: true },
        Scenario { id: "M-02", prompt: "a box with a hinged lid that opens 110°", beginner: false },
    ];

    struct Check {
        name: &'static str,
        pass: bool,
        note: String,
    }

    fn check(name: &'static str, pass: bool, note: impl Into<String>) -> Check {
        Check { name, pass, note: note.into() }
    }

    fn short(value: &Value) -> String {
        let text = value.to_string();
        if text.chars().count() > 160 {
            format!("{}...", text.chars().take(160).collect::<String>())
        } else {
            text
        }
    }

    #[test]
    #[ignore]
    fn real_model_run() {
        let _one = one_at_a_time();
        let id = std::env::var("INTERCRAFT_MODEL_RUN").expect("set INTERCRAFT_MODEL_RUN to M-01 or M-02");
        let scenario = SCENARIOS.iter().find(|s| s.id == id).expect("unknown scenario");

        let root = sandbox_dirs();
        // The real Claude Code this time, a fresh project, and the settings a new user would pick.
        std::env::remove_var("INTERCRAFT_CLAUDE_BIN");
        let (explain, layout) = if scenario.beginner { ("beginner", "simple") } else { ("standard", "advanced") };
        std::fs::write(
            root.join("config/settings.json"),
            format!(r#"{{"onboarded": true, "provider": "claude_code", "explain": "{explain}", "layout": "{layout}"}}"#),
        )
        .unwrap();
        let dir = root.join("projects").join(format!("Model run {}", scenario.id));
        let _ = std::fs::remove_dir_all(&dir);
        LoadedProject::create(&dir, &format!("Model run {}", scenario.id)).unwrap();

        let mut h = harness(&dir);
        wait_until(&mut h, "the project to open", |app| app.state.project.is_some());
        wait_until(&mut h, "Claude Code to be found", |app| app.state.chat.can_ask());

        let started = Instant::now();
        assert!(h.state_mut().state.chat.ask(scenario.prompt), "the prompt was not sent");

        let limit = Duration::from_secs(25 * 60);
        let mut rounds = 0;
        let mut timed_out = false;
        loop {
            h.step();
            std::thread::sleep(Duration::from_millis(40));
            if started.elapsed() > limit {
                h.state_mut().state.chat.stop_for_test();
                timed_out = true;
                break;
            }
            if h.state().state.chat.busy() {
                continue;
            }
            // Idle: answer any questions (as a person clicking the first option would), or stop.
            for _ in 0..20 {
                h.step();
            }
            if h.state().state.chat.busy() {
                continue;
            }
            if rounds < 5 && h.state_mut().state.chat.answer_questions_for_test() > 0 {
                rounds += 1;
                continue;
            }
            break;
        }
        // Let the last files load and the last build finish.
        for _ in 0..60 {
            h.step();
            std::thread::sleep(Duration::from_millis(40));
        }
        wait_until(&mut h, "the last build", |app| app.state.building.is_empty());
        shot(&mut h, &format!("model-run-{}", scenario.id));
        let elapsed = started.elapsed();

        let chat = &h.state().state.chat;
        let calls = chat.tool_calls_for_test();
        let loaded = LoadedProject::load(&dir).unwrap();
        let features: Vec<_> = loaded.project.parts.iter().flat_map(|p| p.features.iter().map(move |f| (&p.name, f))).collect();
        let used = |name: &str| calls.iter().filter(|c| c.1 == name && !matches!(c.3, Some((false, _)))).count();
        let order = |name: &str| calls.iter().rposition(|c| c.1 == name && !matches!(c.3, Some((false, _))));
        let last_edit = calls
            .iter()
            .rposition(|c| matches!(c.1.as_str(), "add_feature" | "edit_feature" | "set_param" | "add_joint" | "edit_joint" | "add_part"));
        let first_reply_questions = calls.iter().filter(|c| c.0 == 1 && c.1 == "ask_user").count();
        let all_built = !loaded.project.parts.is_empty()
            && loaded.project.parts.iter().all(|part| h.state().state.latest_report(part).is_some_and(|r| r.valid && r.volume > 0.0));

        let mut checks = vec![check("It finished (no timeout, no error)", !timed_out && chat.errors_for_test().is_empty(), format!("errors: {:?}", chat.errors_for_test()))];
        if scenario.id == "M-01" {
            let without_why: Vec<_> = features.iter().filter(|(_, f)| f.why.trim().is_empty()).map(|(p, f)| format!("{p}/{}", f.label)).collect();
            checks.push(check("Asked its questions together (2 or more in its first reply)", first_reply_questions >= 2, format!("{first_reply_questions} question(s) in the first reply, {} in all", used("ask_user"))));
            checks.push(check("Wrote the brief", loaded.brief.trim() != BRIEF_TEMPLATE.trim() && used("update_brief") > 0, format!("{} update_brief call(s)", used("update_brief"))));
            checks.push(check("Every step has a why", !features.is_empty() && without_why.is_empty(), format!("{} step(s); missing: {without_why:?}", features.len())));
            checks.push(check("Used fastener_info for screw holes", used("fastener_info") > 0, format!("{} call(s)", used("fastener_info"))));
            checks.push(check("Ran print_check", used("print_check") > 0, format!("{} call(s)", used("print_check"))));
            let looked_last = order("view_model").zip(last_edit).is_some_and(|(v, e)| v > e);
            checks.push(check("Looked with view_model after its last change", looked_last, format!("{} view_model call(s)", used("view_model"))));
        } else {
            let hinge = loaded.project.joints.iter().find(|j| j.kind == JointKind::Hinge);
            checks.push(check("Added a hinge joint", hinge.is_some(), format!("{:?}", loaded.project.joints.iter().map(|j| (&j.name, j.min, j.max)).collect::<Vec<_>>())));
            checks.push(check("Hinge opens about 110 degrees", hinge.is_some_and(|j| (j.max.abs() - 110.0).abs() <= 1.0 || (j.min.abs() - 110.0).abs() <= 1.0), hinge.map_or("no hinge".into(), |j| format!("range {} to {}", j.min, j.max))));
            let last_motion = calls.iter().rev().find(|c| c.1 == "check_motion").and_then(|c| c.3.clone());
            let clear = last_motion.as_ref().is_some_and(|(ok, out)| *ok && out["clear"] == true);
            checks.push(check("Ran check_motion and the last run is clear", used("check_motion") > 0 && clear, last_motion.map_or("never ran".into(), |(_, out)| short(&out))));
            let text = chat.reply_text_for_test().to_lowercase();
            checks.push(check("Explained the clearance it used", text.contains("clearance") || text.contains("gap"), "looked for 'clearance' or 'gap' in its replies"));
        }
        checks.push(check("Every part builds and is valid", all_built, format!("{} part(s)", loaded.project.parts.len())));

        let [input, cache_read, cache_write, output] = chat.usage_total_for_test();
        let mut report = format!("# Model run {} ({})\n\nPrompt: \"{}\"\n\n", scenario.id, if scenario.beginner { "Beginner" } else { "Standard" }, scenario.prompt);
        report += &format!(
            "- Time: {}m {:02}s{}\n- Question rounds answered: {rounds}\n- Models: {:?}\n- Tokens (summed Usage events): input {input}, cache read {cache_read}, cache write {cache_write}, output {output}\n- Cost counted by the panel: ${:.2} (subscription, not billed)\n- Parts: {}, steps: {}, joints: {}\n\n",
            elapsed.as_secs() / 60,
            elapsed.as_secs() % 60,
            if timed_out { " (stopped at the time limit)" } else { "" },
            chat.models_for_test(),
            chat.chat_cost_for_test(),
            loaded.project.parts.len(),
            features.len(),
            loaded.project.joints.len(),
        );
        report += "| Result | Check | Note |\n|---|---|---|\n";
        for c in &checks {
            report += &format!("| {} | {} | {} |\n", if c.pass { "pass" } else { "FAIL" }, c.name, c.note.replace('|', "/"));
        }
        report += "\n## Tool calls\n\n| Reply | Tool | Result | Input |\n|---|---|---|---|\n";
        for (reply, name, input, result) in &calls {
            let state = match result {
                Some((true, _)) => "ok",
                Some((false, _)) => "error",
                None => "no result",
            };
            report += &format!("| {reply} | {name} | {state} | {} |\n", short(input).replace('|', "/"));
        }
        report += "\n## Steps\n\n";
        for (part, f) in &features {
            report += &format!("- {part} / {}: {}\n", f.label, if f.why.is_empty() { "(no why)" } else { f.why.as_str() });
        }
        report += &format!("\n## Brief\n\n{}\n", loaded.brief);
        report += &format!("\n## What it said\n\n{}\n", chat.reply_text_for_test());

        let out = std::env::temp_dir().join("intercraft-ui");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join(format!("model-run-{}.md", scenario.id)), &report).unwrap();
        eprintln!("{report}");
    }
}
