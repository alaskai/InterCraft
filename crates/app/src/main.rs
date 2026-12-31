// A release has no console window behind it. A debug build keeps one, for its logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// InterCraft: watch an LLM (or you) edit a parametric model, one feature at a time.
// eframe/egui 0.36.2 (wgpu 30), egui_dock 0.21.1, egui_commonmark 0.25, rfd 0.18, glam 0.34, bytemuck 1, png 0.18
// Worker: Python 3.11, build123d 0.13.0, numpy 2.4.6

mod caption;
mod chat;
mod chat_store;
mod fit;
mod glossary;
mod import;
mod markers;
mod measure;
mod mention;
mod menus;
mod motion;
mod print_panel;
mod params;
mod settings;
mod sketch;
#[cfg(test)]
mod ui_tests;
mod viewport;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use egui_dock::{DockArea, DockState, TabViewer};
use intercraft_core::{HistoryInfo, LoadedProject, Part, PartKind, Pose};
use intercraft_geo::{ExportFormat, FeatureResult, GeoEvent, GeometryBackend, Mesh, PythonWorker, Report};
use viewport::Viewport;

const POLL_INTERVAL: Duration = Duration::from_millis(400);

// One colour per part, cycled.
const PART_COLORS: [[f32; 3]; 4] = [
    [0.22, 0.42, 0.70],
    [0.80, 0.45, 0.13],
    [0.25, 0.58, 0.36],
    [0.55, 0.35, 0.65],
];
// Reference parts are grey so they read as "not ours to change".
const REFERENCE_COLOR: [f32; 3] = [0.45, 0.45, 0.47];

fn main() -> eframe::Result {
    // A folder on the command line wins, then the most recent project, then the example.
    let project_dir = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| {
        settings::Settings::load()
            .recent_projects
            .iter()
            .map(PathBuf::from)
            .find(|p| p.join("project.json").exists())
            .unwrap_or_else(menus::first_project)
    });

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 680.0])
            .with_maximized(true)
            .with_title("InterCraft"),
        ..Default::default()
    };
    eframe::run_native(
        "InterCraft",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, project_dir)?))),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Tab {
    Viewport,
    Parts,
    Inspector,
    Timeline,
    Chat,
    Sketch,
    Brief,
}

struct App {
    dock: DockState<Tab>,
    state: State,
    settings_open: bool,
    help_open: bool,
    new_project: Option<menus::NewProjectDialog>,
    /// A folder picked with File > Open that isn't a project yet, offered to make into one.
    make_project: Option<PathBuf>,
    /// Window focus last frame, to notice when the user comes back to this window.
    was_focused: bool,
    /// The window title needs the new project's name.
    title_dirty: bool,
    /// The "new to CAD?" question hasn't been answered yet.
    first_run: bool,
}

/// Latest result for one feature. `stale` means a rebuild is running and
/// this result has not been confirmed by it yet.
struct Entry {
    result: FeatureResult,
    stale: bool,
    /// Where the build that made it placed the part.
    pose: Option<Pose>,
}

/// The tool panels down the right of the view.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Fit,
    Print,
    Motion,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Fit => "fit check",
            Tool::Print => "print check",
            Tool::Motion => "motion",
        }
    }
}

/// A view narrower than this has room for only one tool panel at a time.
const NARROW_VIEW: f32 = 640.0;

/// How long a delete can be undone from the message over the view.
const UNDO_SHOWN: Duration = Duration::from_secs(12);

/// Something to see where the user is working: a failure, which stays until it is
/// dismissed, or a delete that can be taken back for a little while.
struct Alert {
    text: String,
    undo: Option<Undo>,
    since: Instant,
}

enum Undo {
    /// Undo the latest change, offered only while it is still that one.
    Change(u64),
    /// Put a deleted pin back where it was in the list. Pins aren't in the history.
    Pin(usize, intercraft_core::pins::Pin),
}

/// A pin note being written (no index) or changed.
struct PinEdit {
    index: Option<usize>,
    part: String,
    /// In the part's own frame.
    at: [f64; 3],
    note: String,
    /// The note as it was when the editor opened.
    original: String,
    /// Why the last save didn't happen, shown in the editor.
    error: Option<String>,
    /// Where on screen to show the editor.
    screen: egui::Pos2,
    /// Focus the note on the next frame: the editor has just opened.
    focus: bool,
}

impl PinEdit {
    /// Typed but not saved, so it mustn't be thrown away.
    fn unsaved(&self) -> bool {
        self.note.trim() != self.original.trim()
    }
}

/// Everything that changes whether a pin is hidden.
type PinView = (Option<[f32; 16]>, Option<u64>, usize, usize);

struct State {
    project_dir: PathBuf,
    project: Option<LoadedProject>,
    project_error: Option<String>,
    last_mtime: Option<SystemTime>,
    last_poll: Instant,

    worker: Option<PythonWorker>,
    worker_status: String,
    building: HashSet<String>,
    /// Parts sent to the worker, in order. It answers in order, so the front is the
    /// part it is on, and the one to blame if it stops.
    sent: VecDeque<String>,
    /// Parts that were being built when the worker stopped, and how many times.
    crashed: HashMap<String, u32>,

    /// (part, feature id) -> result
    results: HashMap<(String, String), Entry>,
    /// Part whose steps the timeline shows.
    selected_part: Option<String>,
    /// Step of the selected part being inspected. None follows the latest step.
    selected_step: Option<String>,
    /// Mesh file currently on screen for each part.
    shown: HashMap<String, PathBuf>,
    /// Where each build sent to the worker places its part, oldest first. The worker
    /// answers in order, so the front is the build whose results are arriving.
    poses: HashMap<String, VecDeque<Pose>>,
    /// Where the mesh on screen was built, so the viewer can move it to where the
    /// part should be now (a joint being dragged, or a change still rebuilding).
    mesh_pose: HashMap<String, Pose>,
    /// The Motion panel: joint sliders and Play.
    motion: motion::Motion,
    /// Where the viewport toolbar was drawn last frame, so panels can keep clear of it.
    toolbar: egui::Rect,
    /// The app itself is saving a change, so it needs no caption.
    own_edit: bool,
    /// An Alt-click on the model waiting for the worker to say what was hit: (request, part).
    reference: Option<(u64, String)>,
    /// Changes made outside the app (by the model, or by hand) not yet kept or undone:
    /// the history entry from before them, if there was one.
    review: Option<Option<u64>>,
    /// Part names when the review began, to tell new parts apart.
    review_before: std::collections::BTreeSet<String>,
    /// The tool panel opened last: the one kept expanded when the view is narrow.
    tool_focus: Tool,
    /// Where the caption over the view was drawn, if it showed.
    caption_rect: Option<egui::Rect>,
    /// The failure or undoable delete shown over the view.
    alert: Option<Alert>,
    /// Which pins the model hides from the camera, and for what view that was worked out.
    pins_behind: Vec<bool>,
    pins_checked: Option<(Instant, PinView)>,
    /// The user's notes stuck on the model (pins.json).
    pins: Vec<intercraft_core::pins::Pin>,
    /// The right-click menu: where it opened, what was under the pointer, and whether
    /// it opened this frame (so the click that opened it doesn't close it).
    menu: Option<(egui::Pos2, Option<viewport::Hit>, bool)>,
    /// A pin being written or edited.
    pin_edit: Option<PinEdit>,
    hidden: HashSet<String>,
    /// Undo history of the open project, refreshed on every reload.
    history: HistoryInfo,
    /// A parameter being dragged in the Inspector, previewed but not saved yet.
    param_drag: Option<params::ParamDrag>,
    /// The Rename window: what is being renamed, the name typed so far, and any error.
    rename: Option<(RenameTarget, String, Option<String>)>,
    /// A step's code being edited in the Inspector, not applied yet.
    code_draft: Option<CodeDraft>,
    /// The simple layout: code, file paths and raw parameter names hidden.
    simple: bool,
    /// Changes that arrive from outside the chat panel (a Claude Code terminal, an
    /// edit in another program), captioned from their undo history label.
    outside_caption: caption::Caption,
    /// The brief as typed in its tab, while editing.
    brief_draft: Option<String>,
    brief_markdown: egui_commonmark::CommonMarkCache,

    viewport: Viewport,
    chat: chat::ChatPanel,
    measure: measure::MeasureTool,
    /// The fit check panel, while it is open.
    fit: Option<fit::FitCheck>,
    /// The print check panel for the selected part, while it is open.
    print_check: Option<print_panel::PrintCheck>,
    /// A STEP file being read, or waiting to be split or kept whole.
    import: Option<import::Import>,
    /// The selection the parts list last showed, so a new one opens its group.
    listed_selection: Option<String>,
    sketch: sketch::Sketch,

    exports_pending: usize,
    exported: Vec<String>,
    /// Project name currently in the window title.
    shown_name: Option<String>,
    /// Folder of the last finished export, for the "Show" button.
    export_dir: Option<PathBuf>,
}

impl App {
    /// Escape closes the dialog on top, and nothing underneath reacts to it as well.
    fn close_on_escape(&mut self, ctx: &egui::Context) {
        let importing = self.state.import.as_ref().is_some_and(|i| !matches!(i.stage, import::Stage::Splitting(..)));
        let dialog = self.state.rename.is_some()
            || importing
            || self.make_project.is_some()
            || self.new_project.is_some()
            || self.state.pin_edit.is_some()
            || self.help_open
            || self.settings_open;
        // An open list or menu takes Escape first.
        if !dialog || egui::Popup::is_any_open(ctx) || !ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            return;
        }
        if self.state.rename.is_some() {
            self.state.rename = None;
        } else if importing {
            self.state.import = None;
        } else if self.make_project.is_some() {
            self.make_project = None;
        } else if self.new_project.is_some() {
            self.new_project = None;
        } else if let Some(edit) = &mut self.state.pin_edit {
            if edit.unsaved() {
                edit.error = Some("Not saved yet. Save it, or press Cancel to throw it away.".to_owned());
            } else {
                self.state.pin_edit = None;
            }
        } else if self.help_open {
            self.help_open = false;
        } else {
            self.settings_open = false;
        }
    }

    fn new(cc: &eframe::CreationContext<'_>, project_dir: PathBuf) -> anyhow::Result<Self> {
        let render_state = cc
            .wgpu_render_state
            .clone()
            .ok_or_else(|| anyhow::anyhow!("InterCraft needs the wgpu renderer"))?;

        let ctx = cc.egui_ctx.clone();
        let (worker, worker_status) = match PythonWorker::spawn(move || ctx.request_repaint()) {
            Ok(w) => (Some(w), "Starting geometry worker...".to_owned()),
            Err(e) => (None, format!("Worker failed to start: {e:#}")),
        };

        let saved = settings::Settings::load();
        let simple = saved.layout == settings::Layout::Simple;
        let dock = menus::default_dock(simple);
        cc.egui_ctx.set_theme(saved.theme_preference());
        settings::readable_text(&cc.egui_ctx);

        let mut state = State {
            project_dir: project_dir.clone(),
            project: None,
            project_error: None,
            last_mtime: None,
            last_poll: Instant::now(),
            worker,
            worker_status,
            building: HashSet::new(),
            sent: VecDeque::new(),
            crashed: HashMap::new(),
            results: HashMap::new(),
            selected_part: None,
            selected_step: None,
            shown: HashMap::new(),
            poses: HashMap::new(),
            mesh_pose: HashMap::new(),
            motion: motion::Motion::default(),
            toolbar: egui::Rect::NOTHING,
            own_edit: false,
            reference: None,
            review: None,
            review_before: Default::default(),
            tool_focus: Tool::Fit,
            caption_rect: None,
            alert: None,
            pins_behind: Vec::new(),
            pins_checked: None,
            pins: Vec::new(),
            menu: None,
            pin_edit: None,
            hidden: HashSet::new(),
            history: HistoryInfo::default(),
            param_drag: None,
            rename: None,
            code_draft: None,
            simple,
            outside_caption: Default::default(),
            brief_draft: None,
            brief_markdown: Default::default(),
            viewport: Viewport::new(render_state),
            chat: chat::ChatPanel::new(cc.egui_ctx.clone(), project_dir.clone()),
            measure: measure::MeasureTool::default(),
            fit: None,
            print_check: None,
            import: None,
            listed_selection: None,
            sketch: sketch::Sketch::default(),
            exports_pending: 0,
            exported: Vec::new(),
            shown_name: None,
            export_dir: None,
        };
        // Lets an MCP server started by another app (Claude Code, Cursor...) edit this project.
        if let Err(e) = intercraft_tools::record_active_project(&state.project_dir) {
            state.worker_status = format!("{} (couldn't record the open project: {e:#})", state.worker_status);
        }
        let _ = settings::Settings::remember_project(&state.project_dir);
        state.reload_project();
        let first_run = !saved.onboarded;
        Ok(Self { dock, state, settings_open: false, help_open: false, new_project: None, make_project: None, was_focused: true, title_dirty: true, first_run })
    }

    /// Switch to another project folder.
    pub(crate) fn open(&mut self, dir: PathBuf) {
        match self.state.open_project(dir) {
            Ok(()) => self.title_dirty = true,
            Err(e) => self.state.fail(format!("Couldn't open that project: {e:#}")),
        }
    }

    fn update_title(&self, ctx: &egui::Context) {
        let name = self.state.project.as_ref().map(|p| p.project.name.clone());
        let title = match name {
            Some(name) => format!("{name} - InterCraft"),
            None => "InterCraft".to_owned(),
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // The window the user last came back to decides which project an MCP client
        // (a Claude Code terminal) edits, not the window that happened to open last.
        let focused = ctx.input(|i| i.focused);
        if focused && !self.was_focused {
            let _ = intercraft_tools::record_active_project(&self.state.project_dir);
        }
        self.was_focused = focused;
        if std::mem::take(&mut self.state.chat.wants_settings) {
            self.settings_open = true;
        }
        // A screenshot only ever arrives because the sketch panel asked for one.
        let screenshot = ctx.input(|i| {
            i.events.iter().find_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None })
        });
        if let Some(image) = screenshot {
            self.state.attach_sketch(&image, ctx.pixels_per_point());
        }
        self.state.drain_worker_events();
        // Follow the part the chat model is editing, so its steps show as they land.
        if let Some(part) = self.state.chat.poll() {
            self.state.selected_part = Some(part);
            self.state.selected_step = None;
        }
        self.state.poll_files();
        self.state.send_preview();
        self.state.fix_selection();
        self.state.sync_meshes();
        self.state.update_motion(ctx);
        // Both of these need the meshes of the latest build, so they come after the sync.
        self.state.run_fit();
        self.state.run_print_check();
        self.state.run_motion_check();
        self.state.serve_views();
        // The project name can also change on disk, so check it after each reload.
        if std::mem::take(&mut self.title_dirty) || self.state.project_renamed() {
            self.update_title(ctx);
        }
        // Keeps the file polling ticking while nothing else is happening.
        ctx.request_repaint_after(POLL_INTERVAL);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if !self.state.building.is_empty() || self.state.exports_pending > 0 {
                    ui.spinner();
                }
                // The worker's version belongs in About, not in the bar all the time.
                let status = &self.state.worker_status;
                ui.label(if status.starts_with("Geometry worker ready") { "Ready" } else { status.as_str() });
                if let Some(dir) = &self.state.export_dir {
                    if ui.small_button("Show files").clicked() {
                        menus::reveal(dir);
                    }
                }
                if let Some(err) = &self.state.project_error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
            });
        });
        self.close_on_escape(&ctx);
        self.settings_window(&ctx);
        self.help_window(&ctx);
        self.first_run_window(&ctx);
        self.new_project_window(&ctx);
        self.make_project_window(&ctx);
        self.state.import_window(&ctx);
        self.state.rename_window(&ctx);
        DockArea::new(&mut self.dock)
            .show_close_buttons(false)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            .show_inside(ui, &mut self.state);
    }
}

impl State {
    /// Load another project, clearing everything from the current one. The current
    /// project stays open if the new one can't be loaded.
    fn open_project(&mut self, dir: PathBuf) -> anyhow::Result<()> {
        let mut loaded = LoadedProject::load(&dir)?;
        // So a hand edit made before any change in InterCraft can still be undone. A
        // folder that can't be written to still opens.
        let _ = loaded.start_history();
        // Results from builds still running for the old project would land on the new one.
        if !self.building.is_empty() {
            if let Some(worker) = self.worker.as_mut() {
                worker.restart()?;
            }
        }
        self.project_dir = dir.clone();
        self.results.clear();
        self.building.clear();
        self.shown.clear();
        self.poses.clear();
        self.mesh_pose.clear();
        self.end_review();
        self.alert = None;
        self.pins_checked = None;
        self.menu = None;
        self.pin_edit = None;
        // Nothing from the old project may stay on screen: its checks, overlays,
        // section, picks, caption or half-made edits.
        self.motion = motion::Motion::default();
        self.fit = None;
        self.print_check = None;
        self.viewport.set_overlays(&[]);
        self.viewport.section = None;
        self.measure.clear();
        self.outside_caption = Default::default();
        self.param_drag = None;
        self.code_draft = None;
        self.brief_draft = None;
        self.rename = None;
        self.import = None;
        self.hidden.clear();
        self.selected_part = None;
        self.selected_step = None;
        self.export_dir = None;
        self.viewport.retain_meshes(|_| false);
        let _ = intercraft_tools::record_active_project(&dir);
        let _ = settings::Settings::remember_project(&dir);
        self.chat.set_project(dir, &loaded.project.name);
        self.worker_status = format!("Opened {}", loaded.project.name);
        self.last_mtime = loaded.latest_mtime();
        self.project_error = None;
        self.history = loaded.history();
        self.project = Some(loaded);
        self.rebuild_all();
        Ok(())
    }

    /// Pick a STEP file and add it to the project as a new part.
    fn import_step_dialog(&mut self) {
        let Some(file) = rfd::FileDialog::new()
            .set_title("Import a STEP file")
            .add_filter("STEP", &["step", "stp", "STEP", "STP"])
            .pick_file()
        else {
            return;
        };
        self.start_import(&file);
    }

    /// Read a STEP file to see what's in it. One body is imported straight away; for
    /// several, the import window asks whether to split them into a group.
    fn start_import(&mut self, file: &std::path::Path) {
        // A file that's missing or too big gets its plain error from the normal import.
        let too_big = std::fs::metadata(file).map_or(true, |m| m.len() > intercraft_core::MAX_IMPORT_BYTES);
        if too_big {
            return self.import_step(file);
        }
        let sent = self.worker.as_mut().map(|w| w.request_step_contents(file));
        match sent {
            Some(Ok(id)) => self.import = Some(import::Import { file: file.to_owned(), stage: import::Stage::Reading(id) }),
            // Without a worker there's nothing to read it with, so keep it whole.
            _ => self.import_step(file),
        }
    }

    fn import_window(&mut self, ctx: &egui::Context) {
        let Some(choice) = self.import.as_ref().and_then(|i| i.window(ctx)) else { return };
        let Some(current) = self.import.take() else { return };
        match (choice, current.stage) {
            (import::Choice::Whole, _) => self.import_step(&current.file),
            (import::Choice::Split, import::Stage::Asking(bodies, paths)) => {
                let file = current.file;
                let result = (|| {
                    let loaded = self.project.as_ref().ok_or_else(|| anyhow::anyhow!("no project is open"))?;
                    let nested: Vec<(String, Vec<String>)> = bodies.into_iter().zip(paths).collect();
                    let split = loaded.plan_split_import_nested(&file, &nested)?;
                    std::fs::create_dir_all(&split.folder)?;
                    let files: Vec<PathBuf> = split.parts.iter().map(|(_, source)| self.project_dir.join(source)).collect();
                    let worker = self.worker.as_mut().ok_or_else(|| anyhow::anyhow!("the geometry worker isn't running"))?;
                    let id = worker.request_split_step(&file, &files)?;
                    Ok::<_, anyhow::Error>(import::Stage::Splitting(id, split, 0))
                })();
                let stage = result.unwrap_or_else(|e| import::Stage::Failed(format!("{e:#}")));
                self.import = Some(import::Import { file, stage });
            }
            _ => {}
        }
    }

    /// The worker answered a request for the import in progress.
    fn import_answer(&mut self, data: Result<serde_json::Value, String>) {
        let Some(current) = self.import.take() else { return };
        let data = match data {
            Ok(data) => data,
            Err(error) => {
                let first = error.lines().last().unwrap_or_default().to_owned();
                self.import = Some(import::Import { file: current.file, stage: import::Stage::Failed(first) });
                return;
            }
        };
        match current.stage {
            import::Stage::Reading(_) => {
                let bodies: Vec<String> = data["bodies"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|b| b["name"].as_str().unwrap_or_default().to_owned())
                    .collect();
                let paths: Vec<Vec<String>> = data["bodies"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|b| b["path"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_owned)).collect())
                    .collect();
                if bodies.len() > 1 {
                    self.import = Some(import::Import { file: current.file, stage: import::Stage::Asking(bodies, paths) });
                } else if bodies.is_empty() {
                    let error = "the file has no solid bodies, only surfaces or sketches".to_owned();
                    self.import = Some(import::Import { file: current.file, stage: import::Stage::Failed(error) });
                } else {
                    self.import_step(&current.file);
                }
            }
            import::Stage::Splitting(_, split, _) => {
                let result = self.edit_project(|p| p.add_split_import(&split).and_then(|()| p.save()));
                match result {
                    Ok(()) => {
                        self.worker_status = format!(
                            "Imported {} parts from {} into the group '{}'. Ctrl+Z undoes it.",
                            split.parts.len(),
                            current.file.display(),
                            split.group
                        );
                        self.selected_part = split.parts.first().map(|(name, _)| name.clone());
                        self.selected_step = None;
                    }
                    Err(e) => {
                        let stage = import::Stage::Failed(format!("{e:#}"));
                        self.import = Some(import::Import { file: current.file, stage });
                    }
                }
            }
            stage => self.import = Some(import::Import { file: current.file, stage }),
        }
    }

    fn import_step(&mut self, file: &std::path::Path) {
        let result = self.edit_project(|p| {
            let name = p.import_step(file)?;
            p.save()?;
            Ok(name)
        });
        match result {
            Ok(name) => {
                self.worker_status = format!("Imported {} as the part '{name}'", file.display());
                self.selected_part = Some(name);
                self.selected_step = None;
            }
            Err(e) => self.fail(format!("Import failed: {e:#}")),
        }
    }

    fn set_part_kind(&mut self, name: &str, kind: PartKind) {
        if let Err(e) = self.edit_project(|p| p.set_kind(name, kind).and_then(|()| p.save())) {
            self.fail(format!("Couldn't change '{name}': {e:#}"));
        }
    }

    pub(crate) fn delete_part(&mut self, name: &str) {
        match self.edit_project(|p| p.remove_part(name).and_then(|()| p.save())) {
            Ok(()) => {
                self.hidden.remove(name);
                self.deleted(format!("Deleted '{name}'."));
            }
            Err(e) => self.fail(format!("Couldn't delete '{name}': {e:#}")),
        }
    }

    fn delete_step(&mut self, part: &str, id: &str) {
        match self.edit_project(|p| p.delete_feature(part, id).and_then(|()| p.save())) {
            Ok(()) => self.deleted(format!("Deleted a step from '{part}'.")),
            Err(e) => self.fail(format!("Couldn't delete that step: {e:#}")),
        }
    }

    pub(crate) fn undo(&mut self) {
        self.worker_status = match self.edit_project(|p| p.undo()) {
            Ok(label) => format!("Undid: {label}"),
            Err(e) => capitalise(&format!("{e:#}")),
        };
    }

    pub(crate) fn redo(&mut self) {
        self.worker_status = match self.edit_project(|p| p.redo()) {
            Ok(label) => format!("Redid: {label}"),
            Err(e) => capitalise(&format!("{e:#}")),
        };
    }

    /// Jump to a point in the history (Edit > History).
    pub(crate) fn go_to(&mut self, number: u64) {
        if let Err(e) = self.edit_project(|p| p.go_to(number)) {
            self.fail(format!("Couldn't go back: {e:#}"));
        } else if let Some(entry) = self.history.entries.iter().find(|e| e.number == number) {
            self.worker_status = format!("Went to: {}", entry.label);
        }
    }

    /// Change the project the same way the tools do: under the project lock and
    /// starting from the files as they are now, so a change the model made a moment
    /// ago is never overwritten. Reloads afterwards.
    pub(crate) fn edit_project<T>(&mut self, change: impl FnOnce(&mut LoadedProject) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let lock = intercraft_core::try_lock(&self.project_dir)?;
        if lock.is_none() {
            anyhow::bail!("the model is changing this project right now. Try again when it has finished");
        }
        let mut loaded = LoadedProject::load(&self.project_dir)?;
        let result = change(&mut loaded);
        drop(lock);
        // The user's own change accepts what was being reviewed: Undo all must never
        // take their edits along with the model's.
        if result.is_ok() {
            self.end_review();
        }
        // The status bar already says what changed; the caption is for changes from elsewhere.
        self.own_edit = true;
        self.reload_project();
        self.own_edit = false;
        result
    }

    /// Save a parameter edited in the Inspector. One edit, one undo step.
    pub(crate) fn commit_param(&mut self, edit: params::ParamCommit) {
        let params::ParamCommit { part, field, value } = edit;
        let shown = value.as_f64().map_or_else(|| value.to_string(), measure::mm);
        let name = field.label();
        let result = self.edit_project(|p| {
            match &field {
                params::Field::Param { feature, name } => p.set_param(&part, feature, name, value)?,
                params::Field::Position(axis) | params::Field::Rotation(axis) => {
                    let current = p.part(&part)?;
                    let (mut position, mut rotation) = (current.position, current.rotation);
                    let number = value.as_f64().unwrap_or(0.0);
                    match field {
                        params::Field::Position(_) => position[*axis] = number,
                        _ => rotation[*axis] = number,
                    }
                    p.set_placement(&part, position, rotation)?;
                }
            }
            p.save()
        });
        match result {
            Ok(()) => self.worker_status = format!("Set {name} = {shown}. Ctrl+Z undoes it."),
            Err(e) => self.fail(format!("Couldn't change {name}: {e:#}")),
        }
    }

    fn rename_part(&mut self, old: &str, new: &str) -> anyhow::Result<()> {
        self.edit_project(|p| p.rename_part(old, new).and_then(|()| p.save()))?;
        if self.hidden.remove(old) {
            self.hidden.insert(new.to_owned());
        }
        if self.selected_part.as_deref() == Some(old) {
            self.selected_part = Some(new.to_owned());
        }
        self.worker_status = format!("Renamed '{old}' to '{new}'");
        Ok(())
    }

    pub(crate) fn duplicate_part(&mut self, name: &str) {
        let result = self.edit_project(|p| {
            let copy = p.duplicate_part(name, None)?;
            p.save()?;
            Ok(copy)
        });
        match result {
            Ok(copy) => {
                self.worker_status = format!("Copied '{name}' as '{copy}'. Move it with Placement in the Inspector.");
                self.selected_part = Some(copy);
                self.selected_step = None;
            }
            Err(e) => self.fail(format!("Couldn't copy '{name}': {e:#}")),
        }
    }

    fn rename_step(&mut self, part: &str, feature: &str, label: &str) -> anyhow::Result<()> {
        let edit = intercraft_core::FeatureEdit { label: Some(label.to_owned()), ..Default::default() };
        self.edit_project(|p| p.edit_feature(part, feature, edit).and_then(|()| p.save()))?;
        self.worker_status = format!("Renamed the step to '{label}'");
        Ok(())
    }

    /// Move a step one place earlier (-1) or later (+1) on the timeline.
    pub(crate) fn move_step(&mut self, part: &str, feature: &str, by: isize) {
        let result = self.edit_project(|p| {
            let features = &p.part(part)?.features;
            let from = features.iter().position(|f| f.id == feature).ok_or_else(|| anyhow::anyhow!("that step is gone"))?;
            let to = from.checked_add_signed(by).filter(|to| *to < features.len());
            let to = to.ok_or_else(|| anyhow::anyhow!("it is already at that end"))?;
            // After the step it swaps with when moving later, after the one before that when moving earlier.
            let after = if by > 0 { Some(features[to].id.clone()) } else { to.checked_sub(1).map(|i| features[i].id.clone()) };
            p.move_feature(part, feature, after.as_deref())?;
            p.save()
        });
        match result {
            Ok(()) => self.worker_status = "Moved the step. Ctrl+Z undoes it.".to_owned(),
            Err(e) => self.fail(format!("Couldn't move that step: {e:#}")),
        }
    }

    /// Save code edited in the Inspector and rebuild from that step.
    pub(crate) fn apply_code(&mut self, part: &str, feature: &str, code: String) {
        let edit = intercraft_core::FeatureEdit { code: Some(code), ..Default::default() };
        match self.edit_project(|p| p.edit_feature(part, feature, edit).and_then(|()| p.save())) {
            Ok(()) => {
                // The next frame starts a fresh draft from what was saved.
                self.code_draft = None;
                self.worker_status = "Applied the code. Ctrl+Z undoes it.".to_owned();
            }
            Err(e) => self.fail(format!("Couldn't apply the code: {e:#}")),
        }
    }

    /// The small window for typing a new name for a part or a step.
    fn rename_window(&mut self, ctx: &egui::Context) {
        let focused = egui::Id::new("rename window focused");
        let Some((target, mut name, mut error)) = self.rename.take() else {
            ctx.data_mut(|d| d.remove::<bool>(focused));
            return;
        };
        let (title, hint, current) = match &target {
            RenameTarget::Part(part) => ("Rename part", "Letters, digits, _ and -", part.clone()),
            RenameTarget::Group(group) => ("Rename or move group", "Name, or a path like Printer/Extruder", group.clone()),
            RenameTarget::PartGroup(part) => {
                let now = self.project.as_ref().and_then(|p| p.part(part).ok()).and_then(|p| p.group.clone());
                ("Move to group", "Group name, or a path like Printer/Extruder. Empty for none", now.unwrap_or_default())
            }
            RenameTarget::Step { label, .. } => ("Rename step", "A short name for the step", label.clone()),
        };
        let grouping = matches!(target, RenameTarget::PartGroup(_));
        let groups: Vec<String> = if grouping { self.project.as_ref().map(|p| p.groups()).unwrap_or_default() } else { Vec::new() };
        let mut open = true;
        let mut done = false;
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut name).hint_text(hint).desired_width(280.0));
                if menus::first_time(ui.ctx(), focused) {
                    field.request_focus();
                }
                // The groups there are, to pick one without typing.
                if !groups.is_empty() {
                    egui::ScrollArea::vertical().id_salt("group choices").max_height(140.0).show(ui, |ui| {
                        for group in &groups {
                            if ui.selectable_label(name.trim() == group, group).clicked() {
                                name = group.clone();
                            }
                        }
                    });
                }
                if let Some(error) = &error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button(if grouping { "Move" } else { "Rename" }).clicked() || enter {
                    if name.trim() == current {
                        done = true;
                    } else {
                        let result = match &target {
                            RenameTarget::Part(part) => self.rename_part(part, name.trim()),
                            RenameTarget::Group(group) => self.rename_group(group, name.trim()),
                            RenameTarget::PartGroup(part) => self.set_part_group(part, name.trim()),
                            RenameTarget::Step { part, feature, .. } => self.rename_step(part, feature, name.trim()),
                        };
                        match result {
                            Ok(()) => done = true,
                            Err(e) => error = Some(capitalise(&format!("{e:#}"))),
                        }
                    }
                }
            });
        if open && !done {
            self.rename = Some((target, name, error));
        }
    }

    /// While a parameter is dragged, rebuild the part with the dragged value without
    /// saving it. A new preview goes out only when the last one has finished, so a
    /// fast drag never queues up a backlog of builds.
    fn send_preview(&mut self) {
        // Dragging a value is the user's own edit, and its previews mustn't draw outlines.
        if self.param_drag.is_some() {
            self.end_review();
        }
        let Some(drag) = &mut self.param_drag else { return };
        if drag.sent == Some(drag.value) || self.building.contains(&drag.part) {
            return;
        }
        let (Some(loaded), Some(worker)) = (&self.project, &mut self.worker) else { return };
        let Ok(part) = loaded.part(&drag.part) else { return };
        let mut part = part.clone();
        if !drag.apply(&mut part) {
            return;
        }
        if worker.rebuild(intercraft_tools::request_for(&loaded.dir, &loaded.project, &part)).is_ok() {
            self.poses.entry(part.name.clone()).or_default().push_back(loaded.project.shown_pose(&part));
            for ((name, _), entry) in self.results.iter_mut() {
                if *name == part.name {
                    entry.stale = true;
                }
            }
            self.sent.push_back(part.name.clone());
            self.building.insert(part.name);
            drag.sent = Some(drag.value);
        }
    }

    fn set_visible(&mut self, name: &str, visible: bool) {
        self.viewport.set_visible(name, visible);
        if visible {
            self.hidden.remove(name);
        } else {
            self.hidden.insert(name.to_owned());
        }
    }

    fn show_all(&mut self) {
        for name in std::mem::take(&mut self.hidden) {
            self.viewport.set_visible(&name, true);
        }
    }

    /// Toolbar, keyboard shortcuts and the measuring tool, drawn over the 3D view.
    fn viewport_overlay(&mut self, ui: &mut egui::Ui, input: viewport::ViewportInput) {
        let rect = input.rect;
        let typing = ui.ctx().egui_wants_keyboard_input();
        if input.hover.is_some() && !typing {
            if ui.input(|i| i.key_pressed(egui::Key::M)) {
                self.measure.toggle();
            }
            if ui.input(|i| i.key_pressed(egui::Key::F)) {
                self.viewport.fit();
            }
            if ui.input(|i| i.key_pressed(egui::Key::E)) {
                self.viewport.show_edges = !self.viewport.show_edges;
            }
            if ui.input(|i| i.key_pressed(egui::Key::S)) {
                self.viewport.toggle_section();
            }
            if ui.input(|i| i.key_pressed(egui::Key::H)) {
                if let Some(name) = self.selected_part.clone() {
                    let hidden = self.hidden.contains(&name);
                    self.set_visible(&name, hidden);
                }
            }
            // Blender's numpad: 5 (or O) for no perspective, 1, 3 and 7 for front, right
            // and top, with Ctrl for the opposite side.
            if ui.input(|i| i.key_pressed(egui::Key::Num5) || (i.key_pressed(egui::Key::O) && !i.modifiers.command)) {
                self.viewport.ortho = !self.viewport.ortho;
            }
            let ctrl = ui.input(|i| i.modifiers.command);
            for (key, view, opposite) in [(egui::Key::Num1, "front", "back"), (egui::Key::Num3, "right", "left"), (egui::Key::Num7, "top", "bottom")] {
                if ui.input(|i| i.key_pressed(key)) {
                    if let Some((yaw, pitch)) = view_direction(if ctrl { opposite } else { view }) {
                        self.viewport.look_from(yaw, pitch);
                    }
                }
            }
        }
        if self.measure.active && !typing && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.measure.picks.is_empty() {
                self.measure.toggle();
            } else {
                self.measure.clear();
            }
        }

        let bar = egui::Rect::from_min_size(rect.left_top() + egui::vec2(8.0, 8.0), egui::vec2((rect.width() - 16.0).max(80.0), 30.0));
        let used = ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| {
                // Wraps onto a second row in a narrow window rather than running off the edge.
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Zoom to fit").on_hover_text("Fit the model in the view (F, or double click)").clicked() {
                        self.viewport.fit();
                    }
                    if ui.selectable_label(self.measure.active, "Measure").on_hover_text("Measure (M)").clicked() {
                        self.measure.toggle();
                    }
                    if ui.selectable_label(self.viewport.show_edges, "Edges").on_hover_text("Show edges (E)").clicked() {
                        self.viewport.show_edges = !self.viewport.show_edges;
                    }
                    let ortho_tip = "No perspective, like a drawing (O or numpad 5). Numpad 1, 3 and 7 look from the front, right and top; Ctrl for the other side.";
                    if ui.selectable_label(self.viewport.ortho, "Ortho").on_hover_text(ortho_tip).clicked() {
                        self.viewport.ortho = !self.viewport.ortho;
                    }
                    let printing = self.print_check.is_some();
                    if ui.selectable_label(printing, "Print check").on_hover_text("Check the selected part for 3D printing").clicked() {
                        self.toggle_print_check();
                    }
                    if ui.selectable_label(self.fit.is_some(), "Fit check").on_hover_text("Find clashes and gaps between parts").clicked() {
                        self.toggle_fit();
                    }
                    let cutting = self.viewport.section.is_some();
                    if ui.selectable_label(cutting, "Section").on_hover_text("Cut the model open (S)").clicked() {
                        self.viewport.toggle_section();
                    }
                    let has_joints = self.project.as_ref().is_some_and(|p| !p.project.joints.is_empty());
                    if (has_joints || self.motion.open)
                        && ui.selectable_label(self.motion.open, "Motion").on_hover_text("Move the hinges and sliders").clicked()
                    {
                        self.motion.open = !self.motion.open;
                        if self.motion.open {
                            self.tool_focus = Tool::Motion;
                        } else {
                            self.motion.stop();
                        }
                    }
                    if !self.hidden.is_empty() {
                        let text = format!("Show all ({} hidden)", self.hidden.len());
                        if ui.button(text).clicked() {
                            self.show_all();
                        }
                    }
                });
            });
        });
        self.toolbar = used.response.rect;

        self.section_panel(ui, rect);
        let column = self.tool_column(ui, rect);
        // Everything along the bottom keeps to the left of the tool panels.
        let right = column.map_or(rect.right(), |c| c.left() - 8.0);
        self.caption_ui(ui, rect, right);
        self.review_panel(ui, rect, right);
        self.pins_ui(ui, rect);
        self.alert_ui(ui, rect, right);
        self.empty_view_ui(ui, rect, right);
        if let Some(pos) = input.context {
            self.menu = Some((pos, self.viewport.pick(pos), true));
            // A note being written is never thrown away by opening the menu.
            if self.pin_edit.as_ref().is_some_and(|e| !e.unsaved()) {
                self.pin_edit = None;
            }
        }
        self.viewport_menu(ui);

        // Alt + click points the chat at a face, edge or corner; Alt alone shows which.
        if !self.measure.active && ui.input(|i| i.modifiers.alt) {
            if let Some(hit) = input.hover.and_then(|p| self.viewport.pick(p)) {
                self.viewport.draw_hit(&ui.painter_at(rect), &hit, egui::Color32::from_rgb(120, 200, 255));
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            }
            if let Some(hit) = input.clicked.and_then(|p| self.viewport.pick(p)) {
                self.request_reference(hit);
            }
        }

        if !self.measure.active {
            return;
        }
        self.measure.hover = input.hover.and_then(|p| self.viewport.pick(p));
        if input.hover.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if let Some(hit) = input.clicked.and_then(|pos| self.viewport.pick(pos)) {
            self.measure_hit(hit);
        }

        let painter = ui.painter_at(rect);
        let first = egui::Color32::from_rgb(240, 150, 40);
        let second = egui::Color32::from_rgb(40, 190, 230);
        if let Some(hover) = &self.measure.hover {
            self.viewport.draw_hit(&painter, hover, egui::Color32::from_white_alpha(200));
        }
        for (i, picked) in self.measure.picks.iter().enumerate() {
            self.viewport.draw_hit(&painter, &picked.hit, if i == 0 { first } else { second });
        }
        if let Some((a, b)) = self.measure.line() {
            if let (Some(sa), Some(sb)) = (self.viewport.project(a), self.viewport.project(b)) {
                painter.line_segment([sa, sb], egui::Stroke::new(2.0, egui::Color32::WHITE));
                painter.circle_filled(sa, 3.0, first);
                painter.circle_filled(sb, 3.0, second);
                if let Some(text) = self.measure.distance_text() {
                    let galley = painter.layout_no_wrap(text, egui::FontId::proportional(14.0), egui::Color32::WHITE);
                    let mid = sa + (sb - sa) * 0.5;
                    let label = egui::Rect::from_center_size(mid, galley.size() + egui::vec2(10.0, 6.0));
                    painter.rect_filled(label, 4.0, egui::Color32::from_black_alpha(190));
                    painter.galley(label.min + egui::vec2(5.0, 3.0), galley, egui::Color32::WHITE);
                }
            }
        }

        let width = (right - rect.left() - 16.0).clamp(200.0, 320.0);
        let panel = egui::Rect::from_min_size(egui::pos2(rect.left() + 8.0, self.below_toolbar(rect)), egui::vec2(width, 170.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(panel), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(width - 20.0);
                self.measure.panel_ui(ui);
            });
        });
    }

    /// Draw the pictures a model has asked for with the `view_model` tool. Requests
    /// arrive as files, so an MCP server in another process can ask too.
    fn serve_views(&mut self) {
        let Some(loaded) = &self.project else { return };
        let Some(request) = intercraft_tools::view_requests(&loaded.dir).into_iter().next() else { return };
        // The picture must show the model's latest edit, so wait until it is built.
        let settled = self.building.is_empty() && self.param_drag.is_none() && loaded.latest_mtime() == self.last_mtime;
        if !settled && request.age < Duration::from_secs(10) {
            return;
        }
        match self.take_view(&request) {
            Ok((png, legend)) => intercraft_tools::answer_view(&loaded.dir, &request.id, Ok(&png), legend.as_ref()),
            Err(e) => intercraft_tools::answer_view(&loaded.dir, &request.id, Err(&format!("{e:#}")), None),
        }
    }

    fn take_view(&self, request: &intercraft_tools::ViewRequest) -> anyhow::Result<(Vec<u8>, Option<serde_json::Value>)> {
        let direction = view_direction(&request.view);
        let section = request.section.map(|(axis, offset, flip)| viewport::Section { axis, offset: offset as f32, flip });
        // Side views are drawn flat, like a drawing. The angled ones keep perspective.
        let flat = direction.is_some() && request.view != "iso";
        let shot = viewport::Shot { direction, only: request.parts.clone(), labels: request.labels, section, flat };
        let mut snapshot = self.viewport.snapshot(&shot)?;
        let legend = request.labels.then(|| markers::draw(&mut snapshot.pixels, viewport::SHOT_SIZE, &snapshot.marks));
        Ok((encode_png(&snapshot.pixels, viewport::SHOT_SIZE, viewport::SHOT_SIZE)?, legend))
    }

    /// The project's design brief: shown as formatted text, editable on request.
    fn brief_ui(&mut self, ui: &mut egui::Ui) {
        let Some(loaded) = &self.project else {
            ui.weak("No project loaded.");
            return;
        };
        let saved = loaded.brief.clone();
        let mut save = None;
        match &mut self.brief_draft {
            Some(draft) => {
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        save = Some(draft.clone());
                    }
                    if ui.button("Cancel").clicked() {
                        save = Some(saved.clone());
                    }
                    ui.weak("Markdown: '## ' starts a section.");
                });
                let editor = egui::TextEdit::multiline(draft).code_editor().desired_width(f32::INFINITY).desired_rows(20);
                ui.add(editor).widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Brief text"));
            }
            None => {
                ui.horizontal(|ui| {
                    if ui.button("Edit brief").on_hover_text("Change the brief yourself. The model keeps it up to date too.").clicked() {
                        self.brief_draft = Some(saved.clone());
                    }
                    ui.weak("What the project is, how it will be made, key sizes, decisions and open items.");
                });
                ui.separator();
                let blank = saved.trim().is_empty() || saved.trim() == intercraft_core::BRIEF_TEMPLATE.trim();
                if blank {
                    ui.weak("The brief is empty. Describe what you want to make in the chat and the model will fill it in with you, or press Edit brief.");
                } else {
                    egui_commonmark::CommonMarkViewer::new().show(ui, &mut self.brief_markdown, &saved);
                }
            }
        }
        if let Some(text) = save {
            if text == saved {
                self.brief_draft = None;
                return;
            }
            match self.edit_project(|p| p.set_brief(text).and_then(|()| p.save())) {
                Ok(()) => {
                    self.brief_draft = None;
                    self.worker_status = "Saved the brief. Ctrl+Z undoes it.".to_owned();
                }
                Err(e) => self.fail(format!("Couldn't save the brief: {e:#}")),
            }
        }
    }

    /// Explanations of the design terms in some text, unless the user asked for the
    /// terse experience.
    fn glossary_tip(&self, text: &str) -> Option<String> {
        if self.chat.explain() == settings::Explain::Expert {
            return None;
        }
        glossary::hover_for(text)
    }

    /// Send a question to the chat for the user, and say so if it can't go yet.
    pub(crate) fn ask_chat(&mut self, question: &str) {
        if !self.chat.ask(question) {
            self.worker_status = "The chat can't take a question right now. Set it up in Settings, or wait for the reply.".to_owned();
        }
    }

    /// Put a flat view of the model behind the sketch, or take it away.
    pub(crate) fn set_sketch_backdrop(&mut self, ctx: &egui::Context, view: Option<String>) {
        let Some(view) = view else {
            self.sketch.backdrop = None;
            return;
        };
        let shot = viewport::Shot { direction: view_direction(&view), only: Vec::new(), labels: false, section: None, flat: true };
        match (self.viewport.flat_frame(), self.viewport.snapshot(&shot)) {
            (Some((centre, half)), Ok(pixels)) => {
                self.sketch.set_backdrop(ctx, &view, &pixels.pixels, viewport::SHOT_SIZE, centre, half);
                self.worker_status = format!("Drawing over the {view} view, at true scale.");
            }
            (_, Err(e)) => self.fail(format!("Couldn't draw over the {view} view: {e:#}")),
            (None, _) => self.worker_status = "There is no built part to draw over yet.".to_owned(),
        }
    }

    /// The screenshot asked for by Attach to chat has arrived: cut the sketch out of
    /// it and hand it to the chat with the written summary.
    pub(crate) fn attach_sketch(&mut self, image: &egui::ColorImage, pixels_per_point: f32) {
        let sketch::Capture::Waiting(area) = self.sketch.capture else { return };
        self.sketch.capture = sketch::Capture::Idle;
        let png = sketch::crop(image, area, pixels_per_point).and_then(|(pixels, width, height)| encode_png(&pixels, width, height).ok());
        match png {
            Some(png) => {
                self.chat.attach_sketch(intercraft_tools::base64(&png), self.sketch.describe());
                self.worker_status = "The sketch is attached. Type what you want in the chat and send.".to_owned();
            }
            None => self.worker_status = "Couldn't take a picture of the sketch.".to_owned(),
        }
    }

    pub(crate) fn toggle_print_check(&mut self) {
        self.print_check = match (&self.print_check, &self.selected_part) {
            (None, Some(part)) => Some(print_panel::PrintCheck::new(part.clone())),
            (None, None) => {
                self.worker_status = "Select a part to check it for printing.".to_owned();
                None
            }
            (Some(_), _) => None,
        };
        if self.print_check.is_some() {
            self.tool_focus = Tool::Print;
        }
    }

    /// Send the print check once the part has been built.
    fn run_print_check(&mut self) {
        let Some(check) = &mut self.print_check else { return };
        // Follow the selection, so the check is always about the part in view.
        if let Some(selected) = self.selected_part.as_ref().filter(|s| **s != check.part) {
            *check = print_panel::PrintCheck::new(selected.clone());
        }
        if !check.wants_run() || !self.building.is_empty() || self.param_drag.is_some() {
            return;
        }
        let Some(key) = self.shown.get(&check.part).and_then(|p| Mesh::key_of(p)) else {
            check.result(Err("This part hasn't built yet.".to_owned()));
            return;
        };
        match self.worker.as_mut().map(|w| w.request_print_check(&key, 1.2, [0.0, 0.0, 1.0])) {
            Some(Ok(id)) => check.sent(id),
            Some(Err(e)) => check.result(Err(format!("{e:#}"))),
            None => check.result(Err("The geometry worker isn't running.".to_owned())),
        }
    }

    /// Fit check, Print check and Motion, stacked in one scrolling column down the right
    /// of the view so they never cover each other. In a narrow view only the one opened
    /// last is expanded, so the model stays in sight. Returns the column's area.
    fn tool_column(&mut self, ui: &mut egui::Ui, rect: egui::Rect) -> Option<egui::Rect> {
        let open: Vec<Tool> = [(Tool::Fit, self.fit.is_some()), (Tool::Print, self.print_check.is_some()), (Tool::Motion, self.motion.open)]
            .into_iter()
            .filter_map(|(tool, open)| open.then_some(tool))
            .collect();
        if self.motion.open {
            if let Some(project) = self.shown_project().map(|p| p.into_owned()) {
                self.draw_joint_axes(ui, rect, &project);
            }
        }
        let view = ui.painter_at(rect);
        self.print_markers(&view);
        let last = *open.last()?;
        let focus = if open.contains(&self.tool_focus) { self.tool_focus } else { last };
        let narrow = rect.width() < NARROW_VIEW;
        let top = self.right_column_top(rect) + if self.viewport.section.is_some() { 74.0 } else { 0.0 };
        let width = (rect.width() - 16.0).min(320.0);
        let column = egui::Rect::from_min_max(egui::pos2(rect.right() - width - 8.0, top), rect.right_bottom() - egui::vec2(8.0, 8.0));
        let (mut question, mut moved) = (None, None);
        ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
            egui::ScrollArea::vertical().id_salt("tool column").auto_shrink([false, true]).show(ui, |ui| {
                for &tool in &open {
                    ui.push_id(tool.name(), |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            if narrow && tool != focus {
                                if ui.button(format!("Show {}", tool.name())).clicked() {
                                    self.tool_focus = tool;
                                }
                                return;
                            }
                            ui.set_width(ui.available_width());
                            match tool {
                                Tool::Fit => self.fit_contents(ui, &view),
                                Tool::Print => question = self.print_contents(ui),
                                Tool::Motion => moved = self.motion_contents(ui),
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
            });
        });
        if let Some(question) = question {
            self.ask_chat(&question);
        }
        if let Some(motion::MotionAction::Set(name, value)) = moved {
            self.set_joint(&name, value);
        }
        Some(column)
    }

    /// Numbered markers on what the print check found.
    fn print_markers(&mut self, painter: &egui::Painter) {
        let Some(check) = &mut self.print_check else { return };
        if self.viewport.hide_overlays {
            return;
        }
        for (number, at, kind) in check.markers() {
            let Some(spot) = self.viewport.project(at) else { continue };
            let colour = match kind.as_str() {
                "thin wall" => egui::Color32::from_rgb(235, 80, 80),
                "small hole" => egui::Color32::from_rgb(240, 160, 50),
                _ => egui::Color32::from_rgb(190, 130, 240),
            };
            painter.circle(spot, 9.0, colour, egui::Stroke::new(1.5, egui::Color32::WHITE));
            painter.text(spot, egui::Align2::CENTER_CENTER, number.to_string(), egui::FontId::proportional(11.0), egui::Color32::WHITE);
        }
    }

    /// The print check's findings. Returns a question for the chat, if one was asked.
    fn print_contents(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let can_ask = self.chat.can_ask();
        if let Some(print_panel::PrintAction::Ask(question)) = self.print_check.as_mut()?.panel_ui(ui, can_ask) {
            return Some(question);
        }
        None
    }

    /// The fit check's results, with the gap of the row under the pointer drawn in the view.
    fn fit_contents(&mut self, ui: &mut egui::Ui, view: &egui::Painter) {
        let Some(fit) = &mut self.fit else { return };
        let hovered = fit.panel_ui(ui);
        if let Some((a, b)) = hovered.filter(|_| !self.viewport.hide_overlays) {
            if let (Some(sa), Some(sb)) = (self.viewport.project(a), self.viewport.project(b)) {
                view.line_segment([sa, sb], egui::Stroke::new(2.0, egui::Color32::WHITE));
                view.circle_filled(sa, 3.5, egui::Color32::from_rgb(240, 150, 40));
                view.circle_filled(sb, 3.5, egui::Color32::from_rgb(40, 190, 230));
            }
        }
    }

    /// Joint sliders and Play.
    fn motion_contents(&mut self, ui: &mut egui::Ui) -> Option<motion::MotionAction> {
        let loaded = self.project.as_ref()?;
        self.motion.panel_ui(ui, &loaded.project)
    }

    /// Keep a joint where it was dragged to.
    fn set_joint(&mut self, name: &str, value: f64) {
        let unit = self.project.as_ref().and_then(|p| p.project.joint(name)).map_or("", |j| j.kind.unit());
        let edit = intercraft_core::JointEdit { at: Some(value), ..Default::default() };
        match self.edit_project(|p| p.edit_joint(name, edit).and_then(|()| p.save())) {
            Ok(()) => self.worker_status = format!("Moved {name} to {}{unit}. Ctrl+Z undoes it.", measure::mm(value)),
            Err(e) => self.fail(format!("Couldn't move {name}: {e:#}")),
        }
    }

    /// The project as shown right now: saved, or with a joint being dragged or played.
    fn shown_project(&self) -> Option<std::borrow::Cow<'_, intercraft_core::Project>> {
        let loaded = self.project.as_ref()?;
        let Some((name, value)) = self.motion.preview(&loaded.project) else {
            return Some(std::borrow::Cow::Borrowed(&loaded.project));
        };
        let mut project = loaded.project.clone();
        project.move_joint(&name, value);
        Some(std::borrow::Cow::Owned(project))
    }

    /// Move each mesh from where it was built to where its part is shown now. Only
    /// differs while a joint is dragged or played, or while a change is rebuilding.
    fn update_motion(&mut self, ctx: &egui::Context) {
        let Some(project) = self.shown_project() else { return };
        let moves: Vec<(String, glam::Mat4)> = project
            .parts
            .iter()
            .filter_map(|part| {
                let built = self.mesh_pose.get(&part.name)?;
                Some((part.name.clone(), mat4(&built.inverse().then(&project.shown_pose(part)))))
            })
            .collect();
        let previewing = self.motion.preview(&project).is_some();
        drop(project);
        // Clash volumes and print markers belong to where the parts were checked.
        self.viewport.hide_overlays = previewing;
        for (name, motion) in moves {
            self.viewport.set_motion(&name, motion);
        }
        if self.motion.animating() {
            ctx.request_repaint();
        }
    }

    /// Send a joint's range check once every part has finished building, using the
    /// meshes on screen and the pose each was built at.
    fn run_motion_check(&mut self) {
        let Some(name) = self.motion.wanted_check() else { return };
        if !self.building.is_empty() || self.param_drag.is_some() {
            return;
        }
        let Some(loaded) = &self.project else { return };
        let Some(joint) = loaded.project.joint(&name).cloned() else { return };
        let built: Vec<(String, String, Pose)> = loaded
            .project
            .parts
            .iter()
            .filter_map(|p| {
                let key = Mesh::key_of(self.shown.get(&p.name)?)?;
                Some((p.name.clone(), key, *self.mesh_pose.get(&p.name)?))
            })
            .collect();
        let moving = loaded.project.moved_by(&joint.name);
        if built.len() < 2 || !moving.iter().all(|m| built.iter().any(|(n, _, _)| n == m)) {
            let error = "every part needs to build first".to_owned();
            self.motion.set_check(&name, motion::Check::Failed(error));
            return;
        }
        let range = intercraft_tools::motion::range_of(&loaded.project, &joint.name);
        let values = intercraft_tools::motion::sweep_values(range, intercraft_tools::motion::DEFAULT_STEPS);
        let parts = intercraft_tools::motion::sweep_parts(&loaded.project, &joint.name, &values, &built);
        let check = match self.worker.as_mut().map(|w| w.request_sweep(&parts, &values)) {
            Some(Ok(id)) => motion::Check::Sent(id),
            Some(Err(e)) => motion::Check::Failed(format!("{e:#}")),
            None => motion::Check::Failed("the geometry worker isn't running".to_owned()),
        };
        self.motion.set_check(&name, check);
    }

    /// Each joint's axis as a dashed line through its pivot, labelled with its name.
    fn draw_joint_axes(&self, ui: &egui::Ui, rect: egui::Rect, project: &intercraft_core::Project) {
        let painter = ui.painter_at(rect);
        let reach = self
            .viewport
            .visible_bounds()
            .map_or(20.0, |(lo, hi)| (glam::Vec3::from(hi) - glam::Vec3::from(lo)).length() as f64 * 0.35);
        let colour = egui::Color32::from_rgb(250, 190, 60);
        for joint in &project.joints {
            // The axis rides along with whatever moves the base.
            let carry = project.motion_of(&joint.base);
            let origin = carry.apply(joint.origin);
            let length = joint.axis.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-9);
            let dir = carry.turn(joint.axis.map(|v| v / length));
            let at = |s: f64| [0, 1, 2].map(|i| (origin[i] + dir[i] * s) as f32);
            let (Some(a), Some(b), Some(o)) = (self.viewport.project(at(-reach)), self.viewport.project(at(reach)), self.viewport.project(at(0.0))) else {
                continue;
            };
            painter.add(egui::Shape::dashed_line(&[a, b], egui::Stroke::new(2.0, colour), 7.0, 5.0));
            painter.circle(o, 4.0, colour, egui::Stroke::new(1.0, egui::Color32::BLACK));
            painter.text(o + egui::vec2(8.0, -8.0), egui::Align2::LEFT_BOTTOM, &joint.name, egui::FontId::proportional(12.0), colour);
        }
    }

    pub(crate) fn toggle_fit(&mut self) {
        self.fit = match self.fit {
            None => Some(fit::FitCheck::default()),
            Some(_) => None,
        };
        if self.fit.is_some() {
            self.tool_focus = Tool::Fit;
        }
        self.viewport.set_overlays(&[]);
    }

    /// Send the fit check once everything it needs has been built.
    fn run_fit(&mut self) {
        let Some(fit) = &mut self.fit else { return };
        if !fit.wants_run() || !self.building.is_empty() || self.param_drag.is_some() {
            return;
        }
        // What is on screen: visible parts, at the step being shown.
        let mut parts: Vec<(String, String)> = self
            .shown
            .iter()
            .filter(|(name, _)| !self.hidden.contains(*name))
            .filter_map(|(name, path)| Some((name.clone(), Mesh::key_of(path)?)))
            .collect();
        parts.sort();
        if parts.len() < 2 {
            fit.result(Err("A fit check needs at least two visible parts.".to_owned()));
            return;
        }
        match self.worker.as_mut().map(|w| w.request_fit(&parts)) {
            Some(Ok(id)) => fit.sent(id),
            Some(Err(e)) => fit.result(Err(format!("{e:#}"))),
            None => fit.result(Err("The geometry worker isn't running.".to_owned())),
        }
    }

    /// Just under the toolbar, wherever it ended up.
    fn below_toolbar(&self, rect: egui::Rect) -> f32 {
        self.toolbar.bottom().max(rect.top() + 38.0) + 8.0
    }

    /// Where the panels down the right side start: level with the toolbar when there
    /// is room beside it, otherwise under it, so they never cover its buttons.
    fn right_column_top(&self, rect: egui::Rect) -> f32 {
        let room = self.toolbar.right() + 8.0 + 330.0 <= rect.right();
        if room || self.toolbar.is_negative() { rect.top() + 8.0 } else { self.below_toolbar(rect) }
    }

    /// What is being done to the model right now, at the bottom of the 3D view.
    fn caption_ui(&mut self, ui: &egui::Ui, rect: egui::Rect, right: f32) {
        self.caption_rect = None;
        let Some((text, alpha)) = self.chat.caption().or_else(|| self.outside_caption.shown()) else { return };
        let painter = ui.painter_at(rect);
        let area = egui::Rect::from_min_max(rect.min, egui::pos2(right, rect.bottom()));
        let width = (area.width() - 40.0).clamp(120.0, 640.0);
        let galley = painter.layout(text.to_owned(), egui::FontId::proportional(15.0), egui::Color32::WHITE.gamma_multiply(alpha), width);
        let size = galley.size() + egui::vec2(24.0, 14.0);
        let plate = egui::Rect::from_center_size(area.center_bottom() - egui::vec2(0.0, 26.0 + size.y / 2.0), size);
        self.caption_rect = Some(plate);
        painter.rect_filled(plate, 8.0, egui::Color32::from_black_alpha((200.0 * alpha) as u8));
        painter.galley(plate.min + egui::vec2(12.0, 7.0), galley, egui::Color32::WHITE);
        // Keep drawing while it fades.
        if alpha < 1.0 {
            ui.ctx().request_repaint();
        }
    }

    /// Controls for the section plane, in the top right corner of the viewport.
    fn section_panel(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let (Some(mut section), Some((lo, hi))) = (self.viewport.section, self.viewport.visible_bounds()) else {
            return;
        };
        let panel = egui::Rect::from_min_size(egui::pos2(rect.right() - 268.0, self.right_column_top(rect)), egui::vec2(260.0, 90.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(panel), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Cut along");
                    for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                        if ui.selectable_label(section.axis == axis, name).clicked() && section.axis != axis {
                            section = self.viewport.section_across(axis).unwrap_or(section);
                        }
                    }
                    if ui.selectable_label(section.flip, "Flip").on_hover_text("Cut away the other side").clicked() {
                        section.flip = !section.flip;
                    }
                });
                // A little past each end, so the plane can clear the model completely.
                let (a, b) = (lo[section.axis], hi[section.axis]);
                let margin = ((b - a) * 0.02).max(0.1);
                ui.spacing_mut().slider_width = 170.0;
                ui.add(
                    egui::Slider::new(&mut section.offset, (a - margin)..=(b + margin))
                        .suffix(" mm")
                        .max_decimals(1),
                );
            });
        });
        self.viewport.section = Some(section);
    }

    /// Write parts to the project's exports folder, using the viewer's own worker.
    fn export(&mut self, parts: &[String], format: ExportFormat) {
        let (Some(loaded), Some(worker)) = (&self.project, &mut self.worker) else {
            self.fail("Export needs the geometry worker, which isn't running.".to_owned());
            return;
        };
        let dir = loaded.dir.join("exports");
        let ext = if format == ExportFormat::Step { "step" } else { "stl" };
        if self.exports_pending == 0 {
            self.exported.clear();
        }
        let mut failed = None;
        for name in parts {
            let Ok(part) = loaded.part(name) else { continue };
            let request = intercraft_tools::rest_request(&loaded.dir, part);
            match worker.request_export(request, format, &dir.join(format!("{}.{ext}", part.name))) {
                Ok(()) => self.exports_pending += 1,
                Err(e) => failed = Some(format!("Export failed: {e:#}")),
            }
        }
        if self.exports_pending > 0 {
            self.worker_status = format!("Exporting {}...", plural(self.exports_pending, "file"));
        }
        if let Some(text) = failed {
            self.fail(text);
        }
    }

    /// True once after the loaded project's name changes.
    fn project_renamed(&mut self) -> bool {
        let name = self.project.as_ref().map(|p| p.project.name.clone());
        if name != self.shown_name {
            self.shown_name = name;
            return true;
        }
        false
    }

    fn reload_project(&mut self) {
        match LoadedProject::load(&self.project_dir) {
            Ok(mut loaded) => {
                if self.project.is_none() {
                    let _ = loaded.start_history();
                }
                self.last_mtime = loaded.latest_mtime();
                self.project_error = None;
                let history = loaded.history();
                // A new change that the chat panel didn't make: say what it was.
                let newest = history.entries.iter().find(|e| Some(e.number) == history.head);
                // Not on the first load, and not for history that was already there.
                let reloading = self.project.is_some();
                let fresh = reloading && !self.own_edit && newest.is_some_and(|e| self.history.head.is_none_or(|old| e.number > old));
                // The first change from outside starts a review: old outlines are kept
                // until the user keeps the changes or undoes them.
                if fresh && self.review.is_none() {
                    self.review = Some(self.history.head);
                    self.viewport.ghosting = true;
                    let parts = self.project.iter().flat_map(|p| &p.project.parts);
                    self.review_before = parts.map(|p| p.name.clone()).collect();
                }
                if let (true, false, Some(entry)) = (fresh, self.chat.busy(), newest) {
                    self.outside_caption.set(entry.label.clone());
                    self.outside_caption.finish();
                }
                self.history = history;
                self.pins = intercraft_core::pins::load(&loaded.dir);
                self.project = Some(loaded);
                // Picks point at shapes that are about to change.
                self.measure.clear();
                // An open fit check runs again once the rebuild has finished.
                if let Some(fit) = &mut self.fit {
                    fit.invalidate();
                    self.viewport.set_overlays(&[]);
                }
                if let Some(check) = &mut self.print_check {
                    check.invalidate();
                }
                self.motion.invalidate();
                self.rebuild_all();
            }
            // Keep showing the last good project. A half-saved file shouldn't blank the view.
            Err(e) => self.project_error = Some(format!("{e:#}")),
        }
    }

    fn rebuild_all(&mut self) {
        let (Some(loaded), Some(worker)) = (&self.project, &mut self.worker) else { return };

        for entry in self.results.values_mut() {
            entry.stale = true;
        }
        let mut failed = None;
        for part in &loaded.project.parts {
            // Stopped the worker twice: leave it, so the rest of the model still builds.
            if self.crashed.get(&part.name).is_some_and(|n| *n >= 2) {
                continue;
            }
            match worker.rebuild(intercraft_tools::request_for(&loaded.dir, &loaded.project, part)) {
                Ok(()) => {
                    self.poses.entry(part.name.clone()).or_default().push_back(loaded.project.shown_pose(part));
                    self.sent.push_back(part.name.clone());
                    self.building.insert(part.name.clone());
                }
                Err(e) => failed = Some(format!("Worker error: {e:#}")),
            }
        }
        if let Some(text) = failed {
            self.fail(text);
        }
    }

    fn poll_files(&mut self) {
        if self.last_poll.elapsed() < POLL_INTERVAL {
            return;
        }
        self.last_poll = Instant::now();

        let changed = match &self.project {
            Some(loaded) => loaded.latest_mtime() != self.last_mtime,
            // First load failed, so keep trying until the files are fixed.
            None => true,
        };
        if changed {
            self.reload_project();
        }
    }

    /// The worker process ended, usually out of memory on a big part. Start a new one
    /// and build what was left, skipping a part that has stopped it twice, so one
    /// heavy part can't keep the rest of the model from showing.
    fn worker_stopped(&mut self) {
        let culprit = self.sent.front().cloned();
        self.sent.clear();
        self.building.clear();
        self.poses.clear();
        if let Some(import) = self.import.as_mut().filter(|i| i.busy()) {
            import.stage = import::Stage::Failed("the geometry worker stopped, most likely out of memory".to_owned());
        }
        let strikes = culprit.as_ref().map_or(0, |name| {
            let n = self.crashed.entry(name.clone()).or_insert(0);
            *n += 1;
            *n
        });
        if let (Some(name), true) = (&culprit, strikes >= 2) {
            for ((part, _), entry) in self.results.iter_mut() {
                if part == name && entry.stale {
                    entry.stale = false;
                    entry.result.ok = false;
                    entry.result.error = Some(
                        "The geometry worker ran out of memory building this part, twice, so it was left out. Close other programs, or simplify or delete the part.".to_owned(),
                    );
                }
            }
        }
        let restarted = self.worker.as_mut().map(|w| w.restart());
        self.worker_status = match (restarted, &culprit) {
            (Some(Ok(())), Some(name)) if strikes >= 2 => {
                format!("The geometry worker stopped twice on '{name}' (most likely out of memory), so that part was skipped. The rest is building.")
            }
            (Some(Ok(())), Some(name)) => format!("The geometry worker stopped while building '{name}' and restarted. Building the rest."),
            (Some(Ok(())), None) => "The geometry worker stopped and restarted.".to_owned(),
            (Some(Err(e)), _) => {
                self.worker = None;
                format!("The geometry worker stopped and couldn't restart: {e:#}")
            }
            (None, _) => "Geometry worker stopped".to_owned(),
        };
        if self.worker.is_some() {
            self.rebuild_all();
        }
    }

    fn drain_worker_events(&mut self) {
        // A step that never finishes (usually an endless loop) would freeze the view forever.
        if let Some(worker) = self.worker.as_ref().filter(|w| w.stuck()) {
            let message = intercraft_geo::stuck_message(worker.current_timeout(), worker.importing());
            // Only the part the worker was on is to blame; the rest were waiting behind it.
            let culprit = self.sent.front().cloned();
            for ((part, _), entry) in self.results.iter_mut() {
                if entry.stale && culprit.as_ref() == Some(part) {
                    entry.stale = false;
                    entry.result.ok = false;
                    entry.result.error = Some(message.clone());
                }
            }
            if let Some(name) = &culprit {
                // It would only time out again, so leave it until it's changed.
                self.crashed.insert(name.clone(), 2);
            }
            self.sent.clear();
            self.building.clear();
            self.poses.clear();
            if let Some(import) = self.import.as_mut().filter(|i| i.busy()) {
                import.stage = import::Stage::Failed(message.clone());
            }
            if let Some(worker) = self.worker.as_mut() {
                self.worker_status = match worker.restart() {
                    Ok(()) => "A build step took too long and was stopped. The geometry worker restarted.".to_owned(),
                    Err(e) => format!("Worker restart failed: {e:#}"),
                };
            }
            self.rebuild_all();
        }
        loop {
            let Some(event) = self.worker.as_mut().and_then(|w| w.try_recv()) else { break };
            match event {
                GeoEvent::Ready { build123d } => {
                    self.worker_status = format!("Geometry worker ready (build123d {build123d})");
                }
                GeoEvent::Feature(result) => {
                    let key = (result.part.clone(), result.feature_id.clone());
                    let pose = self.poses.get(&result.part).and_then(|q| q.front()).copied();
                    self.results.insert(key, Entry { result, stale: false, pose });
                }
                GeoEvent::Done { part } => {
                    if let Some(queue) = self.poses.get_mut(&part) {
                        queue.pop_front();
                    }
                    if let Some(at) = self.sent.iter().position(|p| *p == part) {
                        self.sent.remove(at);
                    }
                    self.crashed.remove(&part);
                    // Still building if another change to it is queued behind this one.
                    if !self.sent.contains(&part) {
                        self.building.remove(&part);
                    }
                    // Anything still stale was removed from the project or sits after a failure.
                    self.results.retain(|(p, _), e| p != &part || !e.stale);
                }
                GeoEvent::Measured { id, data } => self.measure.result(id, Ok(data)),
                GeoEvent::Info { id, data } if self.import.as_ref().is_some_and(|i| i.waiting_for(id)) => {
                    self.import_answer(Ok(data));
                }
                GeoEvent::Error { id: Some(id), error } if self.import.as_ref().is_some_and(|i| i.waiting_for(id)) => {
                    self.import_answer(Err(error));
                }
                GeoEvent::Progress { id } if self.import.is_some() => {
                    if let Some(import) = self.import.as_mut() {
                        import.progress(id);
                    }
                }
                GeoEvent::Info { id, data } if self.reference.as_ref().is_some_and(|(r, _)| *r == id) => {
                    let (_, part) = self.reference.take().unwrap_or_default();
                    if let Some(item) = mention::reference(&part, &data) {
                        self.worker_status = format!("Added {} to the chat message.", item.name);
                        self.chat.add_reference(item);
                    }
                }
                GeoEvent::Error { id: Some(id), error } if self.reference.as_ref().is_some_and(|(r, _)| *r == id) => {
                    self.reference = None;
                    self.fail(format!("Couldn't look that up: {error}"));
                }
                GeoEvent::Info { id, data } => {
                    if let Some(check) = self.print_check.as_mut().filter(|c| c.waiting_for(id)) {
                        check.result(Ok(data));
                    } else if let Some(name) = self.motion.checking(id) {
                        let joint = self.project.as_ref().and_then(|p| p.project.joint(&name).cloned());
                        if let Some(joint) = joint {
                            let range = self.project.as_ref().map(|p| intercraft_tools::motion::range_of(&p.project, &name));
                            let Some(range) = range else { continue };
                            let found = intercraft_tools::motion::summarise(&joint, range, &data);
                            let text = found["summary"].as_str().unwrap_or_default();
                            // The panel row already names the joint.
                            let text = text.strip_prefix(&format!("{name}: ")).unwrap_or(text).to_owned();
                            self.motion.set_check(&name, motion::Check::Done(text, found["clear"] == true));
                        }
                    }
                }
                GeoEvent::Error { id: Some(id), error } if self.motion.checking(id).is_some() => {
                    if let Some(name) = self.motion.checking(id) {
                        self.motion.set_check(&name, motion::Check::Failed(error));
                    }
                }
                GeoEvent::Error { id: Some(id), error } if self.print_check.as_ref().is_some_and(|c| c.waiting_for(id)) => {
                    if let Some(check) = &mut self.print_check {
                        check.result(Err(error));
                    }
                }
                GeoEvent::Inspected { .. } | GeoEvent::Progress { .. } => {}
                GeoEvent::Fitted { id, data } => {
                    if let Some(fit) = self.fit.as_mut().filter(|f| f.waiting_for(id)) {
                        let meshes: Vec<Mesh> = fit::overlap_meshes(&data).iter().filter_map(|p| Mesh::load(p).ok()).collect();
                        self.viewport.set_overlays(&meshes);
                        fit.result(Ok(data));
                    }
                }
                GeoEvent::Error { id: Some(id), error } if self.fit.as_ref().is_some_and(|f| f.waiting_for(id)) => {
                    if let Some(fit) = &mut self.fit {
                        fit.result(Err(error));
                    }
                }
                GeoEvent::Error { id: Some(id), error } if self.measure.waiting_for(id) => {
                    self.measure.result(id, Err(error));
                }
                GeoEvent::Error { error, .. } if self.exports_pending > 0 => {
                    self.exports_pending -= 1;
                    let first = error.lines().next().unwrap_or_default();
                    self.fail(format!("Export failed: {first}"));
                }
                GeoEvent::Error { error, .. } => self.fail(format!("Worker error: {error}")),
                GeoEvent::Exported { path } => {
                    self.exports_pending = self.exports_pending.saturating_sub(1);
                    if let Some(name) = path.file_name() {
                        self.exported.push(name.to_string_lossy().into_owned());
                    }
                    if self.exports_pending == 0 {
                        self.worker_status = format!("Exported {}", self.exported.join(", "));
                        self.export_dir = path.parent().map(PathBuf::from);
                    }
                }
                GeoEvent::Exited => {
                    self.worker_stopped();
                    break;
                }
            }
        }
    }

    /// Work out which mesh each part should show and upload any that changed.
    /// Add a picked point to the measurement.
    fn measure_hit(&mut self, hit: viewport::Hit) {
        let Some(key) = self.shown.get(&hit.part).and_then(|p| Mesh::key_of(p)) else { return };
        let (a, b) = self.measure.click(hit, key);
        match self.worker.as_mut().map(|w| w.request_measure(a, b)) {
            Some(Ok(id)) => self.measure.sent(id),
            Some(Err(e)) => self.fail(format!("Measure failed: {e:#}")),
            None => self.fail("Measuring needs the geometry worker, which isn't running.".to_owned()),
        }
    }

    /// The right-click menu over the 3D view: what you can do with the part under the
    /// pointer, or with the view when there is none.
    fn viewport_menu(&mut self, ui: &mut egui::Ui) {
        let Some((pos, hit, opened)) = self.menu.clone() else { return };
        if let Some(menu) = self.menu.as_mut() {
            menu.2 = false;
        }
        let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let pin_blocked = if self.pin_edit.as_ref().is_some_and(PinEdit::unsaved) {
            Some("Save or cancel the note you're writing first.")
        } else if self.pins.len() >= intercraft_core::pins::MAX_PINS {
            Some("This project has all the pins it can hold. Delete one first.")
        } else {
            None
        };
        let area = egui::Area::new(egui::Id::new("viewport_menu")).order(egui::Order::Foreground).fixed_pos(pos).show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_min_width(170.0);
                let mut item = |ui: &mut egui::Ui, text: &str| {
                    let clicked = ui.add(egui::Button::new(text).frame(false)).clicked();
                    close |= clicked;
                    clicked
                };
                match &hit {
                    Some(hit) => {
                        let part = hit.part.clone();
                        ui.weak(&part);
                        if item(ui, "Select") {
                            self.selected_part = Some(part.clone());
                            self.selected_step = None;
                        }
                        if item(ui, "Add to chat message") {
                            self.request_reference(hit.clone());
                        }
                        if let Some(why) = pin_blocked {
                            ui.add_enabled(false, egui::Button::new("Add a pin here").frame(false));
                            ui.weak(why);
                        } else if item(ui, "Add a pin here") {
                            if let Some(at) = self.part_local(&part, hit.pos) {
                                let (note, original) = (String::new(), String::new());
                                self.pin_edit = Some(PinEdit { index: None, part: part.clone(), at, note, original, error: None, screen: pos, focus: true });
                            }
                        }
                        if item(ui, "Measure from here") {
                            if !self.measure.active {
                                self.measure.toggle();
                            }
                            self.measure_hit(hit.clone());
                        }
                        if item(ui, "Hide") {
                            self.set_visible(&part, false);
                        }
                        if item(ui, "Show only this") {
                            self.isolate(std::slice::from_ref(&part));
                        }
                    }
                    None => {
                        if item(ui, "Fit view") {
                            self.viewport.fit();
                        }
                        let ortho = if self.viewport.ortho { "Perspective view" } else { "Orthographic view" };
                        if item(ui, ortho) {
                            self.viewport.ortho = !self.viewport.ortho;
                        }
                        if !self.hidden.is_empty() && item(ui, "Show all") {
                            self.show_all();
                        }
                    }
                }
            });
        });
        // A click anywhere else closes it, but not the click that opened it.
        let inside = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| area.response.rect.contains(p));
        let elsewhere = ui.input(|i| i.pointer.any_pressed()) && !inside && !opened;
        if close || elsewhere {
            self.menu = None;
        }
    }

    /// A point in the assembly, in a part's own frame, so a pin moves with its part.
    fn part_local(&self, part: &str, at: [f32; 3]) -> Option<[f64; 3]> {
        let project = &self.project.as_ref()?.project;
        let part = project.parts.iter().find(|p| p.name == part)?;
        Some(project.shown_pose(part).inverse().apply(at.map(f64::from)))
    }

    /// Pins drawn over the model, with their notes on hover. Click one to edit it.
    fn pins_ui(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        self.check_pins_behind(ui.ctx());
        let Some(loaded) = &self.project else { return };
        let mut clicked = None;
        for (i, pin) in self.pins.iter().enumerate() {
            if self.hidden.contains(&pin.part) {
                continue;
            }
            let Some(at) = pin.shown_at(&loaded.project) else { continue };
            let Some(screen) = self.viewport.project(at.map(|v| v as f32)) else { continue };
            if !rect.contains(screen) {
                continue;
            }
            let dot = egui::Rect::from_center_size(screen, egui::vec2(18.0, 18.0));
            let response = ui.interact(dot, ui.id().with(("pin", i)), egui::Sense::click());
            let painter = ui.painter_at(rect);
            let behind = self.pins_behind.get(i).copied().unwrap_or(false);
            let fill = if response.hovered() { egui::Color32::from_rgb(255, 190, 70) } else { egui::Color32::from_rgb(240, 160, 40) };
            // Faded when the model is in front of it, so it doesn't look stuck to this side.
            let fade = |c: egui::Color32| if behind && !response.hovered() { c.gamma_multiply(0.35) } else { c };
            painter.circle(screen, 9.0, fade(fill), egui::Stroke::new(1.5, fade(egui::Color32::from_black_alpha(200))));
            painter.text(screen, egui::Align2::CENTER_CENTER, (i + 1).to_string(), egui::FontId::proportional(11.0), fade(egui::Color32::BLACK));
            if response.clicked() {
                clicked = Some((i, screen));
            }
            let side = if behind { " Behind the model." } else { "" };
            response.on_hover_text(format!("{} (on {}).{side} Click to edit.", pin.note, pin.part));
        }
        if let Some((i, screen)) = clicked {
            self.open_pin(i, screen);
        }
        self.pin_editor(ui);
    }

    /// The small window for writing or changing a pin's note.
    fn pin_editor(&mut self, ui: &mut egui::Ui) {
        let Some(edit) = self.pin_edit.as_mut() else { return };
        let (mut save, mut delete, mut cancel) = (false, false, false);
        egui::Area::new(egui::Id::new("pin_editor")).order(egui::Order::Foreground).fixed_pos(edit.screen + egui::vec2(12.0, 12.0)).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(260.0);
                ui.weak(format!("Pin on {}. You and the model both see it.", edit.part));
                let field = ui.add(
                    egui::TextEdit::multiline(&mut edit.note)
                        .hint_text("For example: needs room for the cable here")
                        .desired_rows(2)
                        .char_limit(intercraft_core::pins::MAX_NOTE_CHARS),
                );
                field.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Pin note"));
                if std::mem::take(&mut edit.focus) {
                    field.request_focus();
                }
                if let Some(error) = &edit.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.horizontal(|ui| {
                    save = ui.add_enabled(!edit.note.trim().is_empty(), egui::Button::new("Save")).clicked();
                    if edit.index.is_some() {
                        delete = ui.button("Delete").clicked();
                    }
                    cancel = ui.button("Cancel").clicked();
                });
            });
        });
        if cancel {
            self.pin_edit = None;
            return;
        }
        let Some(edit) = self.pin_edit.as_ref().filter(|_| save || delete) else { return };
        let mut pins = self.pins.clone();
        let pin = intercraft_core::pins::Pin { part: edit.part.clone(), at: edit.at, note: edit.note.trim().to_owned() };
        let mut removed = None;
        match edit.index.filter(|&i| i < pins.len()) {
            Some(i) if delete => removed = Some((i, pins.remove(i))),
            Some(i) => pins[i] = pin,
            None => pins.push(pin),
        }
        match intercraft_core::pins::save(&self.project_dir, &pins) {
            Ok(()) => {
                self.pins = pins;
                self.pin_edit = None;
                if let Some((at, pin)) = removed {
                    self.alert = Some(Alert { text: "Deleted the pin.".to_owned(), undo: Some(Undo::Pin(at, pin)), since: Instant::now() });
                }
            }
            // The editor stays open with the note, so nothing typed is lost.
            Err(e) => {
                if let Some(edit) = self.pin_edit.as_mut() {
                    edit.error = Some(format!("Couldn't save the pin: {e:#}"));
                }
            }
        }
    }

    /// Something went wrong where the user is working: say so over the view until it
    /// is dismissed, as well as in the status bar.
    pub(crate) fn fail(&mut self, text: String) {
        self.alert = Some(Alert { text: text.clone(), undo: None, since: Instant::now() });
        self.worker_status = text;
    }

    /// Something was deleted: offer to take it back right there.
    fn deleted(&mut self, text: String) {
        self.worker_status = format!("{text} Ctrl+Z brings it back.");
        if let Some(head) = self.history.head {
            self.alert = Some(Alert { text, undo: Some(Undo::Change(head)), since: Instant::now() });
        }
    }

    /// The failure or undoable delete, at the top of the view.
    fn alert_ui(&mut self, ui: &mut egui::Ui, rect: egui::Rect, right: f32) {
        let Some(alert) = &self.alert else { return };
        // Undo must take back that delete and nothing else.
        let moved_on = matches!(alert.undo, Some(Undo::Change(head)) if self.history.head != Some(head));
        if moved_on || (alert.undo.is_some() && alert.since.elapsed() > UNDO_SHOWN) {
            self.alert = None;
            return;
        }
        let top = self.below_toolbar(rect) + if self.measure.active { 180.0 } else { 0.0 };
        let width = (right - rect.left() - 40.0).clamp(180.0, 460.0);
        let (mut undo, mut dismiss, mut hovered) = (false, false, false);
        egui::Area::new(egui::Id::new("alert"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_TOP)
            .fixed_pos(egui::pos2((rect.left() + right) / 2.0, top))
            .show(ui.ctx(), |ui| {
                let frame = egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(width);
                    ui.horizontal_wrapped(|ui| {
                        if alert.undo.is_some() {
                            ui.label(&alert.text);
                            undo = ui.button("Undo delete").clicked();
                        } else {
                            ui.colored_label(ui.visuals().error_fg_color, &alert.text);
                        }
                        dismiss = ui.button("Dismiss").clicked();
                    });
                });
                hovered = frame.response.contains_pointer();
            });
        if hovered {
            // Resting the pointer on it keeps it there.
            if let Some(alert) = &mut self.alert {
                alert.since = Instant::now();
            }
        }
        if undo {
            match self.alert.take().and_then(|a| a.undo) {
                Some(Undo::Change(_)) => self.undo(),
                Some(Undo::Pin(at, pin)) => self.restore_pin(at, pin),
                None => {}
            }
        } else if dismiss {
            self.alert = None;
        }
    }

    fn restore_pin(&mut self, at: usize, pin: intercraft_core::pins::Pin) {
        let mut pins = self.pins.clone();
        pins.insert(at.min(pins.len()), pin);
        match intercraft_core::pins::save(&self.project_dir, &pins) {
            Ok(()) => self.pins = pins,
            Err(e) => self.fail(format!("Couldn't bring the pin back: {e:#}")),
        }
    }

    /// Open a pin's note, unless another note is being written.
    fn open_pin(&mut self, i: usize, screen: egui::Pos2) {
        let Some(pin) = self.pins.get(i) else { return };
        match &mut self.pin_edit {
            Some(edit) if edit.unsaved() => {
                if edit.index != Some(i) {
                    edit.error = Some("Save or cancel this note first.".to_owned());
                }
            }
            _ => {
                let (note, original) = (pin.note.clone(), pin.note.clone());
                self.pin_edit = Some(PinEdit { index: Some(i), part: pin.part.clone(), at: pin.at, note, original, error: None, screen, focus: true });
            }
        }
    }

    /// Work out which pins are behind the model, when the view has changed.
    fn check_pins_behind(&mut self, ctx: &egui::Context) {
        let view: PinView = (self.viewport.view_key(), self.history.head, self.hidden.len(), self.pins.len());
        match &self.pins_checked {
            Some((_, seen)) if *seen == view => {}
            // Casting a ray through a big model isn't free, so not on every frame of an orbit.
            Some((at, _)) if at.elapsed() < Duration::from_millis(150) => ctx.request_repaint_after(Duration::from_millis(150)),
            _ => {
                let Some(loaded) = &self.project else { return };
                let places = self.pins.iter().map(|p| p.shown_at(&loaded.project));
                self.pins_behind = places.map(|at| at.is_some_and(|a| self.viewport.occluded(a.map(|v| v as f32)))).collect();
                self.pins_checked = Some((Instant::now(), view));
            }
        }
    }

    /// The changes since the review began, newest last: exactly what Undo all takes back.
    fn review_changes(&self) -> Vec<String> {
        let (Some(from), Some(head)) = (self.review, self.history.head) else { return Vec::new() };
        let after = self.history.entries.iter().filter(|e| from.is_none_or(|f| e.number > f) && e.number <= head);
        after.map(|e| e.label.clone()).collect()
    }

    /// Parts that weren't there when the review began.
    fn new_parts(&self) -> Vec<String> {
        if self.review.is_none() {
            return Vec::new();
        }
        let parts = self.project.iter().flat_map(|p| &p.project.parts);
        parts.filter(|p| !self.review_before.contains(&p.name)).map(|p| p.name.clone()).collect()
    }

    /// What changed since the review started: keep it, or undo all of it.
    fn review_panel(&mut self, ui: &mut egui::Ui, rect: egui::Rect, right: f32) {
        let Some(from) = self.review else { return };
        let changes = self.review_changes();
        if changes.is_empty() {
            // Undone some other way: there is nothing left to look at.
            self.end_review();
            return;
        }
        let added = self.new_parts();
        let painter = ui.painter_at(rect);
        for name in &added {
            let spot = self.viewport.part_centre(name).and_then(|c| self.viewport.project(c.into()));
            // Never on top of the tool panels.
            if let Some(spot) = spot.filter(|s| rect.contains(*s) && s.x + 17.0 < right) {
                let tag = egui::Rect::from_center_size(spot, egui::vec2(34.0, 18.0));
                painter.rect_filled(tag, 4.0, egui::Color32::from_rgb(40, 120, 60));
                painter.text(spot, egui::Align2::CENTER_CENTER, "new", egui::FontId::proportional(12.0), egui::Color32::WHITE);
            }
        }
        let outlined = self.viewport.ghost_count();
        let busy = self.chat.busy();
        let width = (right - rect.left() - 36.0).clamp(180.0, 300.0);
        let (mut keep, mut undo) = (false, false);
        egui::Area::new(egui::Id::new("review"))
            .order(egui::Order::Middle)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(rect.left() + 8.0, rect.bottom() - 96.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(width);
                    ui.strong(format!("{} to review", plural(changes.len(), "change")));
                    for label in changes.iter().rev().take(3) {
                        ui.label(format!("• {label}"));
                    }
                    if changes.len() > 3 {
                        ui.weak(format!("and {} earlier", changes.len() - 3));
                    }
                    if outlined > 0 {
                        ui.weak("Orange outline: how changed parts were.");
                    }
                    if !added.is_empty() {
                        ui.weak(format!("New: {}", added.join(", ")));
                    }
                    if busy {
                        ui.weak("Undo all waits for the reply to finish.");
                    }
                    ui.horizontal_wrapped(|ui| {
                        keep = ui.button("Keep").on_hover_text("Keep the changes and close the review").clicked();
                        let why = if busy { "Wait for the reply to finish" } else { "There is nothing earlier to go back to" };
                        undo = ui
                            .add_enabled(from.is_some() && !busy, egui::Button::new("Undo all"))
                            .on_hover_text("Take back every change listed above")
                            .on_disabled_hover_text(why)
                            .clicked();
                        if outlined > 0 {
                            let shown = self.viewport.show_ghosts;
                            if ui.button(if shown { "Hide outline" } else { "Show outline" }).clicked() {
                                self.viewport.show_ghosts = !shown;
                            }
                        }
                    });
                });
            });
        if keep || undo {
            self.end_review();
        }
        if let (true, Some(number)) = (undo, from) {
            self.go_to(number);
        }
    }

    fn end_review(&mut self) {
        self.review = None;
        self.review_before.clear();
        self.viewport.clear_ghosts();
    }

    /// Ask the worker what an Alt-click hit, for a reference in the chat.
    fn request_reference(&mut self, hit: viewport::Hit) {
        let Some(key) = self.shown.get(&hit.part).and_then(|p| Mesh::key_of(p)) else { return };
        let (kind, index, point) = match hit.target {
            viewport::Target::Corner(i) => ("vertex", Some(i), None),
            viewport::Target::Edge(i) => ("edge", Some(i), None),
            viewport::Target::Surface => ("face_at", None, Some(hit.pos)),
        };
        match self.worker.as_mut().map(|w| w.request_reference(&key, kind, index, point)) {
            Some(Ok(id)) => self.reference = Some((id, hit.part)),
            Some(Err(e)) => self.fail(format!("Couldn't look that up: {e:#}")),
            None => self.fail("Pointing at the model needs the geometry worker, which isn't running.".to_owned()),
        }
    }

    /// Every part and group the chat can @ mention, with what the model is told about each.
    fn mentionables(&self) -> Vec<mention::Mentionable> {
        let Some(loaded) = &self.project else { return Vec::new() };
        let mm = |v: f64| format!("{}", (v * 10.0).round() / 10.0);
        let mut items: Vec<mention::Mentionable> = loaded
            .project
            .parts
            .iter()
            .map(|part| {
                let group = part.group.clone().unwrap_or_default();
                // The newest step that built gives the size and where the part is.
                let report = steps(part)
                    .iter()
                    .filter_map(|step| self.results.get(&(part.name.clone(), step.id.to_owned())))
                    .filter(|e| e.result.ok)
                    .filter_map(|e| e.result.report.as_ref())
                    .last();
                let mut about = format!("part '{}'", part.name);
                if !group.is_empty() {
                    about += &format!(" in group '{group}'");
                }
                if let Some(r) = report {
                    let size: Vec<String> = (0..3).map(|i| mm(r.bbox_max[i] - r.bbox_min[i])).collect();
                    let centre: Vec<String> = (0..3).map(|i| mm((r.bbox_max[i] + r.bbox_min[i]) / 2.0)).collect();
                    about += &format!(", {} mm, centred at ({})", size.join(" x "), centre.join(", "));
                }
                mention::Mentionable { name: part.name.clone(), hint: group, about }
            })
            .collect();
        for group in loaded.groups() {
            let count = loaded.project.parts.iter().filter(|p| intercraft_core::in_group(p.group.as_deref(), &group)).count();
            let about = format!("group '{group}' ({count} parts)");
            items.push(mention::Mentionable { name: group, hint: "group".to_owned(), about });
        }
        items
    }

    fn sync_meshes(&mut self) {
        if let Some(error) = self.viewport.take_gpu_error() {
            let said = if self.viewport.gpu_lost() {
                // Every change is already saved, so restarting loses nothing.
                "The graphics card stopped responding. Your work is saved; close InterCraft and open it again.".to_owned()
            } else {
                let first = error.lines().next().unwrap_or_default().to_owned();
                format!("The graphics card reported an error and the app carried on ({first}). If parts look wrong, hide some or reopen the project.")
            };
            self.fail(said);
        }
        let Some(loaded) = &self.project else { return };

        let mut failed = None;
        for (i, part) in loaded.project.parts.iter().enumerate() {
            let mut wanted = None;
            let mut wanted_pose = None;
            for step in steps(part) {
                let key = (part.name.clone(), step.id.to_owned());
                match self.results.get(&key) {
                    Some(Entry { result, stale: false, pose }) if result.ok => {
                        wanted = result.mesh.clone();
                        wanted_pose = *pose;
                    }
                    _ => break,
                }
                if self.is_selected_step(&part.name, step.id) {
                    break;
                }
            }

            // Nothing fresh yet: leave the old mesh up instead of flickering.
            let Some(path) = wanted else { continue };
            if self.shown.get(&part.name) == Some(&path) {
                continue;
            }
            match Mesh::load(&path) {
                Ok(mesh) => {
                    let slot = color_slot(&loaded.project.parts, i);
                    if !self.viewport.set_mesh(&part.name, mesh, part_color(part.kind, slot)) {
                        // Marked as shown anyway, so it isn't tried again every frame.
                        failed = Some(format!(
                            "Not enough graphics memory to show '{}'. Hide or delete some parts, or close other programs, then reopen the project.",
                            part.name
                        ));
                    }
                    if self.hidden.contains(&part.name) {
                        self.viewport.set_visible(&part.name, false);
                    }
                    self.shown.insert(part.name.clone(), path);
                    match wanted_pose {
                        Some(pose) => self.mesh_pose.insert(part.name.clone(), pose),
                        None => self.mesh_pose.remove(&part.name),
                    };
                }
                Err(e) => failed = Some(format!("Mesh load failed: {e:#}")),
            }
        }

        let names: HashSet<&str> = loaded.project.parts.iter().map(|p| p.name.as_str()).collect();
        self.viewport.retain_meshes(|name| names.contains(name));
        self.shown.retain(|name, _| names.contains(name.as_str()));
        self.mesh_pose.retain(|name, _| names.contains(name.as_str()));
        self.hidden.retain(|name| names.contains(name.as_str()));
        if let Some(text) = failed {
            self.fail(text);
        }
    }

    /// Keep the selection pointing at things that still exist after a reload.
    fn fix_selection(&mut self) {
        let Some(loaded) = &self.project else { return };
        let parts = &loaded.project.parts;
        let part = self
            .selected_part
            .as_ref()
            .and_then(|name| parts.iter().find(|p| &p.name == name))
            .or(parts.first());
        let still_there = |step: &String| part.is_some_and(|p| steps(p).iter().any(|s| s.id == step));
        if !self.selected_step.as_ref().is_none_or(still_there) {
            self.selected_step = None;
        }
        self.selected_part = part.map(|p| p.name.clone());
    }

    fn is_selected_step(&self, part: &str, feature_id: &str) -> bool {
        self.selected_part.as_deref() == Some(part)
            && self.selected_step.as_deref() == Some(feature_id)
    }

    fn selected_part(&self) -> Option<(usize, &Part)> {
        let name = self.selected_part.as_ref()?;
        let parts = &self.project.as_ref()?.project.parts;
        parts.iter().enumerate().find(|(_, p)| &p.name == name)
    }

    /// Overall state of a part: failed beats rebuilding beats built.
    fn part_status(&self, ui: &egui::Ui, part: &Part) -> (egui::Color32, &'static str) {
        let steps = steps(part);
        if steps.is_empty() {
            return (ui.visuals().weak_text_color(), "No steps yet");
        }
        let mut status = (settings::good_color(ui.visuals()), "Built");
        for step in &steps {
            match self.results.get(&(part.name.clone(), step.id.to_owned())) {
                Some(e) if !e.stale && !e.result.ok => {
                    return (ui.visuals().error_fg_color, "A step failed");
                }
                Some(e) if !e.stale => {}
                _ => status = (ui.visuals().weak_text_color(), "Rebuilding"),
            }
        }
        status
    }

    fn latest_report(&self, part: &Part) -> Option<&Report> {
        let last = steps(part).pop()?;
        let entry = self.results.get(&(part.name.clone(), last.id.to_owned()))?;
        entry.result.report.as_ref()
    }

    fn parts_ui(&mut self, ui: &mut egui::Ui) {
        let Some(loaded) = &self.project else {
            ui.label("No project loaded.");
            return;
        };
        ui.heading(&loaded.project.name);
        ui.weak(format!("Units: {}", loaded.project.units));
        ui.separator();
        if loaded.project.parts.is_empty() {
            ui.weak("No parts yet. Describe one in the chat, or import a STEP file.");
        }

        let mut action = None;
        // A new selection (say, a click in the 3D view) opens its group so it can be seen.
        let reveal = (self.listed_selection != self.selected_part).then(|| self.selected_part.clone()).flatten();
        let parts = &loaded.project.parts;
        let mut drawn_groups: HashSet<&str> = HashSet::new();
        for (i, part) in parts.iter().enumerate() {
            let Some(group) = part.group.as_deref() else {
                self.part_row(ui, i, part, reveal.as_deref(), &mut action);
                continue;
            };
            // A group is drawn where its first part sits, with everything in it inside.
            let top = group.split('/').next().unwrap_or(group);
            if drawn_groups.insert(top) {
                self.group_rows(ui, parts, top, reveal.as_deref(), &mut action);
            }
        }
        self.listed_selection = self.selected_part.clone();
        ui.add_space(6.0);
        if ui.button("Import STEP...").on_hover_text("Add a part from a STEP file").clicked() {
            action = Some(PartAction::Import);
        }
        // The pins as a list: another way to them, from the keyboard too.
        if !self.pins.is_empty() {
            ui.add_space(6.0);
            ui.strong("Pins");
            for (i, pin) in self.pins.iter().enumerate() {
                let mut note: String = pin.note.chars().take(36).collect();
                if note.len() < pin.note.len() {
                    note.push('…');
                }
                let row = ui.button(format!("{}. {note}", i + 1)).on_hover_text(format!("{} (on {})", pin.note, pin.part));
                if row.clicked() {
                    action = Some(PartAction::OpenPin(i, row.rect.right_top()));
                }
            }
        }
        // Delete removes the selected part while the pointer is over this list.
        let typing = ui.ctx().egui_wants_keyboard_input();
        if ui.ui_contains_pointer() && !typing && ui.input(|i| i.key_pressed(egui::Key::Delete)) {
            if let Some(name) = self.selected_part.clone() {
                action = Some(PartAction::Delete(name));
            }
        }

        match action {
            Some(PartAction::OpenPin(i, screen)) => self.open_pin(i, screen),
            Some(PartAction::Select(name)) => {
                if self.selected_part.as_ref() != Some(&name) {
                    self.selected_part = Some(name.clone());
                    self.selected_step = None;
                }
                // Picked in the list, so it's already in view.
                self.listed_selection = Some(name);
            }
            Some(PartAction::Visible(name, visible)) => self.set_visible(&name, visible),
            Some(PartAction::Isolate(name)) => self.isolate(&[name]),
            Some(PartAction::GroupVisible(names, visible)) => {
                for name in names {
                    self.set_visible(&name, visible);
                }
            }
            Some(PartAction::GroupIsolate(names)) => self.isolate(&names),
            Some(PartAction::GroupRename(group)) => self.rename = Some((RenameTarget::Group(group.clone()), group, None)),
            Some(PartAction::GroupDelete(group)) => self.delete_group(&group),
            Some(PartAction::Ungroup(group)) => {
                if let Err(e) = self.rename_group(&group, "") {
                    self.fail(format!("Couldn't ungroup '{group}': {e:#}"));
                }
            }
            Some(PartAction::PartGroup(part, group)) => self.rename = Some((RenameTarget::PartGroup(part), group, None)),
            Some(PartAction::GroupMove(group, position, rotation)) => self.move_group(&group, position, rotation),
            Some(PartAction::ShowAll) => self.show_all(),
            Some(PartAction::Kind(name, kind)) => self.set_part_kind(&name, kind),
            Some(PartAction::Delete(name)) => self.delete_part(&name),
            Some(PartAction::Rename(name)) => self.rename = Some((RenameTarget::Part(name.clone()), name, None)),
            Some(PartAction::Duplicate(name)) => self.duplicate_part(&name),
            Some(PartAction::Explain(name)) => self.ask_chat(&explain_part(&name)),
            Some(PartAction::Import) => self.import_step_dialog(),
            None => {}
        }
    }

    /// What the Inspector and Timeline say when there is no part to show.
    fn no_part_text(&self, timeline: bool) -> &'static str {
        if self.project.as_ref().is_some_and(|p| p.project.parts.is_empty()) {
            if timeline { "The timeline fills in as parts are made." } else { "A part's details show here once there is one." }
        } else {
            "Select a part to see its steps."
        }
    }

    /// A project with nothing in it yet: say where to start.
    fn empty_view_ui(&mut self, ui: &mut egui::Ui, rect: egui::Rect, right: f32) {
        let empty = self.project.as_ref().is_some_and(|p| p.project.parts.is_empty());
        if !empty || self.import.is_some() {
            return;
        }
        let mut describe = false;
        egui::Area::new(egui::Id::new("empty view"))
            .order(egui::Order::Middle)
            .pivot(egui::Align2::CENTER_CENTER)
            .fixed_pos(egui::pos2((rect.left() + right) / 2.0, rect.center().y))
            .show(ui.ctx(), |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(egui::RichText::new("Nothing here yet").heading());
                    ui.label("Describe a part in the chat, or import a STEP file.");
                    describe = ui.button("Describe a part").clicked();
                });
            });
        if describe {
            self.chat.focus_input();
        }
    }

    /// Show only these parts.
    fn isolate(&mut self, keep: &[String]) {
        let names: Vec<String> = self.project.iter().flat_map(|p| &p.project.parts).map(|p| p.name.clone()).collect();
        for other in names {
            let visible = keep.contains(&other);
            self.set_visible(&other, visible);
        }
    }

    fn delete_group(&mut self, group: &str) {
        let names: Vec<String> = self.project.iter().flat_map(|p| &p.project.parts).filter(|p| intercraft_core::in_group(p.group.as_deref(), group)).map(|p| p.name.clone()).collect();
        match self.edit_project(|p| p.remove_group(group).and_then(|()| p.save())) {
            Ok(()) => {
                for name in &names {
                    self.hidden.remove(name);
                }
                self.deleted(format!("Deleted the group '{group}' ({} parts).", names.len()));
            }
            Err(e) => self.fail(format!("Couldn't delete '{group}': {e:#}")),
        }
    }

    fn move_group(&mut self, group: &str, position: [f64; 3], rotation: [f64; 3]) {
        match self.edit_project(|p| p.move_group(group, position, rotation).and_then(|()| p.save())) {
            Ok(()) => self.worker_status = format!("Moved the group '{group}'. Ctrl+Z undoes it."),
            Err(e) => self.fail(format!("Couldn't move '{group}': {e:#}")),
        }
    }

    fn rename_group(&mut self, old: &str, new: &str) -> anyhow::Result<()> {
        self.edit_project(|p| p.rename_group(old, new).and_then(|()| p.save()))?;
        self.worker_status = if new.is_empty() { format!("Ungrouped '{old}'. Ctrl+Z undoes it.") } else { format!("Group '{old}' is now '{new}'") };
        Ok(())
    }

    fn set_part_group(&mut self, part: &str, group: &str) -> anyhow::Result<()> {
        let parts = [part.to_owned()];
        self.edit_project(|p| p.set_group(&parts, Some(group).filter(|g| !g.is_empty())).and_then(|()| p.save()))?;
        self.worker_status = if group.is_empty() { format!("Took '{part}' out of its group") } else { format!("Put '{part}' in the group '{group}'") };
        Ok(())
    }

    /// A group in the parts list: a header for the whole group, then its parts and the
    /// groups inside it, each where its first part sits.
    fn group_rows(&self, ui: &mut egui::Ui, parts: &[Part], group: &str, reveal: Option<&str>, action: &mut Option<PartAction>) {
        let members: Vec<(usize, &Part)> =
            parts.iter().enumerate().filter(|(_, p)| intercraft_core::in_group(p.group.as_deref(), group)).collect();
        let Some(&(first, first_part)) = members.first() else { return };
        let all_hidden = members.iter().all(|(_, p)| self.hidden.contains(&p.name));
        let holds_reveal = reveal.is_some_and(|r| members.iter().any(|(_, p)| p.name == r));
        let names: Vec<String> = members.iter().map(|(_, p)| p.name.clone()).collect();
        let label = group.rsplit('/').next().unwrap_or(group);
        let id = ui.make_persistent_id(("part group", group));
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
        if holds_reveal {
            state.set_open(true);
        }
        let header = state.show_header(ui, |ui| {
            // The eye hides or shows everything in the group at once.
            if eye_button(ui, !all_hidden, group).clicked() {
                *action = Some(PartAction::GroupVisible(names.clone(), all_hidden));
            }
            let [r, g, b] = part_color(first_part.kind, color_slot(parts, first)).map(|c| (c * 255.0) as u8);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            let swatch = egui::Color32::from_rgb(r, g, b);
            ui.painter().rect_filled(rect, 2.0, if all_hidden { swatch.gamma_multiply(0.35) } else { swatch });
            let title = egui::RichText::new(format!("{label}  ({})", members.len())).strong();
            let title = if all_hidden { title.color(ui.visuals().weak_text_color()) } else { title };
            ui.add(egui::Label::new(title).sense(egui::Sense::click()))
        });
        let (_, header, _) = header.body(|ui| {
            let mut drawn: HashSet<&str> = HashSet::new();
            for (i, member) in &members {
                let inside = member.group.as_deref().unwrap_or(group);
                if inside == group {
                    self.part_row(ui, *i, member, reveal, action);
                    continue;
                }
                // One level further down: "A/B/C" seen from "A" is the group "A/B".
                let next = inside[group.len() + 1..].split('/').next().unwrap_or_default();
                let child = &inside[..group.len() + 1 + next.len()];
                if drawn.insert(child) {
                    self.group_rows(ui, parts, child, reveal, action);
                }
            }
        });
        header.inner.on_hover_text("A group. Right-click for actions on everything in it.").context_menu(|ui| {
            if ui.button(if all_hidden { "Show group" } else { "Hide group" }).clicked() {
                *action = Some(PartAction::GroupVisible(names.clone(), all_hidden));
                ui.close();
            }
            if ui.button("Show only this group").clicked() {
                *action = Some(PartAction::GroupIsolate(names.clone()));
                ui.close();
            }
            ui.separator();
            // Many CAD programs export with Y up; here Z is up.
            if ui.button("Stand upright (Y up to Z up)").on_hover_text("Turns the whole group 90° about X").clicked() {
                *action = Some(PartAction::GroupMove(group.to_owned(), [0.0; 3], [90.0, 0.0, 0.0]));
                ui.close();
            }
            if ui.button("Turn 90° about Z").clicked() {
                *action = Some(PartAction::GroupMove(group.to_owned(), [0.0; 3], [0.0, 0.0, 90.0]));
                ui.close();
            }
            let lowest = members.iter().filter_map(|(_, p)| self.latest_report(p)).map(|r| r.bbox_min[2]).reduce(f64::min);
            let floor = ui.add_enabled(lowest.is_some_and(|z| z.abs() > 1e-6), egui::Button::new("Rest on the floor"));
            let floor = floor.on_disabled_hover_text("It already sits on the floor, or nothing in it has built yet");
            if floor.on_hover_text("Moves the group up or down so its lowest point sits at Z = 0").clicked() {
                *action = Some(PartAction::GroupMove(group.to_owned(), [0.0, 0.0, -lowest.unwrap_or(0.0)], [0.0; 3]));
                ui.close();
            }
            ui.separator();
            if ui.button("Rename or move group...").on_hover_text("Type a path like Printer/Extruder to put it inside another group").clicked() {
                *action = Some(PartAction::GroupRename(group.to_owned()));
                ui.close();
            }
            if ui.button("Ungroup").on_hover_text("Its parts and groups move up one level. Nothing is deleted").clicked() {
                *action = Some(PartAction::Ungroup(group.to_owned()));
                ui.close();
            }
            if ui.button(format!("Delete group ({} parts)", names.len())).clicked() {
                *action = Some(PartAction::GroupDelete(group.to_owned()));
                ui.close();
            }
        });
    }

    /// One row of the parts list: eye, colour, name, status, and its right-click menu.
    fn part_row(&self, ui: &mut egui::Ui, i: usize, part: &Part, reveal: Option<&str>, action: &mut Option<PartAction>) {
        {
            let selected = self.selected_part.as_ref() == Some(&part.name);
            let hidden = self.hidden.contains(&part.name);
            let fill = if selected {
                ui.visuals().selection.bg_fill.gamma_multiply(0.35)
            } else {
                egui::Color32::TRANSPARENT
            };
            // The row senses clicks before its contents are added, so the eye button
            // sits on top of it and gets its own clicks.
            let row = ui
                .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(6, 4))
                        .corner_radius(4.0)
                        .fill(fill)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                if eye_button(ui, !hidden, &part.name).clicked() {
                                    *action = Some(PartAction::Visible(part.name.clone(), hidden));
                                }
                                // Same colour as in the viewport, so parts are easy to match up.
                                let slot = self.project.as_ref().map_or(i, |p| color_slot(&p.project.parts, i));
                                let [r, g, b] = part_color(part.kind, slot).map(|c| (c * 255.0) as u8);
                                let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                                let swatch = egui::Color32::from_rgb(r, g, b);
                                let swatch = if hidden { swatch.gamma_multiply(0.35) } else { swatch };
                                ui.painter().rect_filled(rect, 2.0, swatch);
                                let name = egui::RichText::new(&part.name).strong();
                                ui.label(if hidden { name.color(ui.visuals().weak_text_color()) } else { name });
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let (color, hint) = self.part_status(ui, part);
                                    paint_dot(ui, color, hint);
                                });
                            });
                            let kind = match part.kind {
                                PartKind::Design => "design",
                                PartKind::Reference => "reference",
                            };
                            let mut detail = format!("{kind} · {}", plural(steps(part).len(), "step"));
                            if let Some(r) = self.latest_report(part) {
                                detail += &format!(" · {:.1} mm³", r.volume);
                            }
                            if hidden {
                                detail += " · hidden";
                            }
                            if self.review.is_some() && !self.review_before.contains(&part.name) {
                                detail += " · new";
                            }
                            // The dot's meaning in words too, for whoever can't tell the colours apart.
                            let state = self.part_status(ui, part).1;
                            ui.horizontal_wrapped(|ui| {
                                ui.weak(detail);
                                match state {
                                    "A step failed" => {
                                        ui.colored_label(ui.visuals().error_fg_color, "failed");
                                    }
                                    "Rebuilding" => {
                                        ui.weak("rebuilding");
                                    }
                                    _ => {}
                                }
                            });
                        });
                })
                .response;
            if row.clicked() {
                *action = Some(PartAction::Select(part.name.clone()));
            }
            if reveal == Some(part.name.as_str()) {
                row.scroll_to_me(None);
            }
            row.context_menu(|ui| {
                let name = part.name.clone();
                if ui.button(if hidden { "Show" } else { "Hide" }).clicked() {
                    *action = Some(PartAction::Visible(name.clone(), hidden));
                    ui.close();
                }
                if ui.button("Show only this").clicked() {
                    *action = Some(PartAction::Isolate(name.clone()));
                    ui.close();
                }
                if ui.add_enabled(!self.hidden.is_empty(), egui::Button::new("Show all")).clicked() {
                    *action = Some(PartAction::ShowAll);
                    ui.close();
                }
                ui.separator();
                if ui.button("Rename...").clicked() {
                    *action = Some(PartAction::Rename(name.clone()));
                    ui.close();
                }
                let ready = self.chat.can_ask();
                if ui.add_enabled(ready, egui::Button::new("Explain this part")).on_disabled_hover_text("Set up a chat provider in Settings first, or wait for the current reply").clicked() {
                    *action = Some(PartAction::Explain(name.clone()));
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    *action = Some(PartAction::Duplicate(name.clone()));
                    ui.close();
                }
                if ui.button("Move to group...").on_hover_text("Put this part in a group, new or existing, to keep the list tidy").clicked() {
                    *action = Some(PartAction::PartGroup(name.clone(), part.group.clone().unwrap_or_default()));
                    ui.close();
                }
                let (label, kind) = match part.kind {
                    PartKind::Design => ("Lock as reference", PartKind::Reference),
                    PartKind::Reference => ("Unlock for editing", PartKind::Design),
                };
                if ui.button(label).clicked() {
                    *action = Some(PartAction::Kind(name.clone(), kind));
                    ui.close();
                }
                ui.separator();
                if ui.add(egui::Button::new("Delete part").shortcut_text("Del")).clicked() {
                    *action = Some(PartAction::Delete(name));
                    ui.close();
                }
            });
        }
    }

    fn inspector_ui(&mut self, ui: &mut egui::Ui) {
        let mut drag = self.param_drag.take();
        let mut draft = self.code_draft.take();
        let action = self.inspector_contents(ui, &mut drag, &mut draft);
        self.param_drag = drag;
        self.code_draft = draft;
        match action {
            Some(InspectorAction::Param(commit)) => self.commit_param(commit),
            Some(InspectorAction::Code { part, feature, code }) => self.apply_code(&part, &feature, code),
            Some(InspectorAction::Ask(question)) => self.ask_chat(&question),
            None => {}
        }
    }

    /// Draws the Inspector. Returns an edit to save, if there was one.
    fn inspector_contents(
        &self,
        ui: &mut egui::Ui,
        drag: &mut Option<params::ParamDrag>,
        draft: &mut Option<CodeDraft>,
    ) -> Option<InspectorAction> {
        let Some((_, part)) = self.selected_part() else {
            ui.weak(self.no_part_text(false));
            return None;
        };
        let mut commit = None;
        // Where the part sits in the assembly. Open by itself once the part has been moved.
        // In the simple layout moving a part is tucked away until asked for.
        let (title, open) = if self.simple { ("Move part", false) } else { ("Placement", part.placement().is_some()) };
        egui::CollapsingHeader::new(title)
            .id_salt(("placement", &part.name))
            .default_open(open)
            .show(ui, |ui| {
                egui::Grid::new("placement").num_columns(2).show(ui, |ui| {
                    commit = params::placement_rows(ui, part, drag).map(InspectorAction::Param);
                });
                ui.weak("X, Y, Z in mm, then degrees about each axis.");
                if self.project.as_ref().is_some_and(|p| p.project.joint_moving(&part.name).is_some()) {
                    ui.weak("This is where it sits with its joint at 0.");
                }
            });
        if let Some(joint) = self.project.as_ref().and_then(|p| p.project.joint_moving(&part.name)) {
            let line = ui.label(format!("Moves on {}", joint.summary()));
            if !joint.why.is_empty() {
                line.on_hover_text(&joint.why);
            }
        }

        // Follow the latest step unless one is picked on the timeline.
        let steps = steps(part);
        let index = match &self.selected_step {
            Some(id) => steps.iter().position(|s| s.id == id),
            None => steps.len().checked_sub(1),
        };
        let Some(index) = index else {
            ui.weak("This part has no steps yet.");
            return commit;
        };
        let step = &steps[index];

        ui.weak(format!(
            "{} · step {} of {}{}",
            part.name,
            index + 1,
            steps.len(),
            if self.selected_step.is_none() { " (latest)" } else { "" }
        ));
        ui.horizontal(|ui| {
            let heading = ui.heading(&step.label);
            if let Some(tip) = self.glossary_tip(&step.label) {
                heading.on_hover_text(tip);
            }
            let ready = self.chat.can_ask();
            let hint = if ready {
                "Ask the model what this step does and why it is designed this way"
            } else {
                "Set up a chat provider in Settings first, or wait for the current reply"
            };
            if ui.add_enabled(ready, egui::Button::new("Why is it like this?").small()).on_hover_text(hint).on_disabled_hover_text(hint).clicked() {
                commit = Some(InspectorAction::Ask(explain_step(&part.name, index + 1, &step.label)));
            }
        });
        if !self.simple {
            ui.weak(step.file);
        }
        if !step.why.is_empty() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.strong("Why:");
                let why = ui.label(step.why);
                if let Some(tip) = self.glossary_tip(step.why) {
                    why.on_hover_text(tip);
                }
            });
        }
        if !step.prompt.is_empty() {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(format!("Asked for: {}", step.prompt)).italics().weak());
        }

        if let Some(params) = step.params.filter(|p| !p.is_empty()) {
            ui.separator();
            let editable = part.kind == PartKind::Design;
            egui::Grid::new("params").num_columns(2).show(ui, |ui| {
                for (name, value) in params {
                    let key = (part.name.as_str(), step.id);
                    let label = step.labels.and_then(|l| l.get(name)).map(String::as_str);
                    if let Some(edit) = params::param_row(ui, key, name, value, editable, drag, self.simple, label) {
                        commit = Some(InspectorAction::Param(edit));
                    }
                }
            });
            if drag.as_ref().is_some_and(|d| d.part == part.name) {
                ui.weak("Previewing. Let go to save.");
            }
        }

        if let Some(code) = step.code.filter(|_| !self.simple) {
            let editable = part.kind == PartKind::Design;
            egui::CollapsingHeader::new("Code").id_salt("step code").show(ui, |ui| {
                if let Some(code) = code_editor(ui, draft, (&part.name, step.id), code, editable) {
                    commit = Some(InspectorAction::Code { part: part.name.clone(), feature: step.id.to_owned(), code });
                }
            });
        }

        ui.separator();
        let Some(entry) = self.results.get(&(part.name.clone(), step.id.to_owned())) else {
            ui.weak("Not built yet.");
            return commit;
        };
        let result = &entry.result;
        if let Some(error) = &result.error {
            ui.colored_label(ui.visuals().error_fg_color, "Build failed");
            ui.monospace(error);
        }
        if let Some(r) = &result.report {
            egui::Grid::new("report").num_columns(2).show(ui, |ui| {
                ui.label("Volume");
                ui.monospace(format!("{:.1} mm³", r.volume));
                ui.end_row();
                if let Some(before) = r.volume_before {
                    ui.label("Change");
                    ui.monospace(format!("{:+.1} mm³", r.volume - before));
                    ui.end_row();
                }
                ui.label("Size (X Y Z)");
                ui.monospace(format!(
                    "{} x {} x {} mm",
                    trim_mm(r.bbox_max[0] - r.bbox_min[0]),
                    trim_mm(r.bbox_max[1] - r.bbox_min[1]),
                    trim_mm(r.bbox_max[2] - r.bbox_min[2])
                ));
                ui.end_row();
                // Counts and timings are for people who know CAD. A bad solid is shown to everyone.
                if !self.simple {
                    ui.label("Faces / edges");
                    ui.monospace(format!("{} / {}", r.faces, r.edges));
                    ui.end_row();
                }
                if !self.simple || !r.valid {
                    ui.label("Valid solid");
                    ui.monospace(if r.valid { "yes" } else { "NO" });
                    ui.end_row();
                }
                if r.faces_not_drawn > 0 {
                    ui.label("Not drawn").on_hover_text("Faces that couldn't be turned into triangles for the view. They are still part of the shape, so measuring and export are not affected.");
                    ui.monospace(format!("{} faces", r.faces_not_drawn));
                    ui.end_row();
                }
                if !self.simple {
                    ui.label("Build time");
                    ui.monospace(if result.cached {
                        "cached".to_owned()
                    } else {
                        format!("{:.0} ms", result.ms)
                    });
                    ui.end_row();
                }
            });
        }
        commit
    }

    /// One card per step of the selected part, oldest on the left.
    fn timeline_ui(&mut self, ui: &mut egui::Ui) {
        let Some((_, part)) = self.selected_part() else {
            ui.weak(self.no_part_text(true));
            return;
        };
        ui.horizontal(|ui| {
            ui.strong(&part.name);
            ui.weak(format!(
                "{}. Click a step to see the part as it was then.",
                plural(steps(part).len(), "step")
            ));
        });
        ui.add_space(4.0);

        let part_name = part.name.clone();
        let editable = part.kind == PartKind::Design;
        let features = part.features.len();
        let first_feature = steps(part).len() - features;
        let mut clicked = None;
        let mut delete = None;
        let mut shift = None;
        let mut rename = None;
        // "Latest" stays at the right edge, so it is never scrolled out of sight.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            let latest = step_card(ui, self.selected_step.is_none(), |ui| {
                ui.strong("Latest");
                ui.weak("Show the current part");
            });
            if latest.clicked() {
                clicked = Some(None);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
        egui::ScrollArea::horizontal().auto_shrink([false, true]).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (i, step) in steps(part).iter().enumerate() {
                    let entry = self.results.get(&(part.name.clone(), step.id.to_owned()));
                    let selected = self.selected_step.as_deref() == Some(step.id);
                    let response = step_card(ui, selected, |ui| {
                        ui.horizontal(|ui| {
                            let (color, hint) = status_dot(ui, entry);
                            paint_dot(ui, color, hint);
                            ui.strong(format!("{}  {}", i + 1, step.label));
                        });
                        match status_dot(ui, entry).1 {
                            "Failed" => {
                                ui.colored_label(ui.visuals().error_fg_color, "Failed");
                            }
                            "Rebuilding" => {
                                ui.weak("Rebuilding");
                            }
                            _ => {}
                        }
                        if let Some(text) = entry.and_then(|e| volume_delta(&e.result)) {
                            ui.weak(text);
                        }
                        // The reason teaches more than the request, so it wins when there is one.
                        let shown = [step.why, step.prompt].into_iter().find(|t| !t.is_empty()).unwrap_or("(no prompt recorded)");
                        let text = egui::RichText::new(shorten(shown, 90)).italics().weak();
                        ui.add(egui::Label::new(text).wrap());
                    });
                    let mut hover = [step.why, step.prompt].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
                    if let Some(tip) = self.glossary_tip(&format!("{} {}", step.label, step.why)) {
                        hover = if hover.is_empty() { tip } else { format!("{hover}\n\n{tip}") };
                    }
                    let response = if hover.is_empty() { response } else { response.on_hover_text(hover) };
                    if response.clicked() {
                        clicked = Some(if selected { None } else { Some(step.id.to_owned()) });
                    }
                    response.context_menu(|ui| {
                        if step.id == intercraft_geo::IMPORT_STEP_ID {
                            ui.weak("This is the imported shape.\nDelete the part to remove it.");
                            return;
                        }
                        // Position among the features, which is what can be reordered.
                        let at = i - first_feature;
                        ui.add_enabled_ui(editable, |ui| {
                            if ui.add_enabled(at > 0, egui::Button::new("Move earlier")).clicked() {
                                shift = Some((step.id.to_owned(), -1));
                                ui.close();
                            }
                            if ui.add_enabled(at + 1 < features, egui::Button::new("Move later")).clicked() {
                                shift = Some((step.id.to_owned(), 1));
                                ui.close();
                            }
                            if ui.button("Rename...").clicked() {
                                rename = Some((step.id.to_owned(), step.label.clone()));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Delete step").clicked() {
                                delete = Some(step.id.to_owned());
                                ui.close();
                            }
                        });
                    });
                }

            });
        });
            });
        });
        if let Some(step) = clicked {
            self.selected_step = step;
        }
        if let Some(id) = delete {
            self.delete_step(&part_name, &id);
        }
        if let Some((id, by)) = shift {
            self.move_step(&part_name, &id, by);
        }
        if let Some((feature, label)) = rename {
            let target = RenameTarget::Step { part: part_name, feature, label: label.clone() };
            self.rename = Some((target, label, None));
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RenameTarget {
    Part(String),
    Group(String),
    /// Which group a part is in.
    PartGroup(String),
    Step { part: String, feature: String, label: String },
}

/// An edit made in the Inspector, saved once the panel is drawn.
enum InspectorAction {
    Param(params::ParamCommit),
    Code { part: String, feature: String, code: String },
    /// A question for the chat, from an Explain button.
    Ask(String),
}

/// What the Explain buttons ask. Plain and short, so the answer suits a beginner.
fn explain_step(part: &str, number: usize, label: &str) -> String {
    format!("Explain step {number}, '{label}', of {part}: what it does and why it is designed this way. Keep it short and plain.")
}

fn explain_part(part: &str) -> String {
    format!("Explain the part '{part}': what it is for, how its steps build it up, and the main design choices. Keep it short and plain.")
}

/// A step's snippet as typed in the Inspector, until it is applied.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CodeDraft {
    part: String,
    feature: String,
    /// The saved code this draft started from.
    original: String,
    pub(crate) text: String,
}

/// The code box of the selected step. Returns the code to save when Apply is pressed.
fn code_editor(
    ui: &mut egui::Ui,
    draft: &mut Option<CodeDraft>,
    (part, feature): (&str, &str),
    saved: &str,
    editable: bool,
) -> Option<String> {
    // Start again from the saved code when another step is picked, or when the file
    // changed and nothing has been typed here.
    let stale = draft.as_ref().is_none_or(|d| {
        d.part != part || d.feature != feature || (d.text == d.original && d.original != saved)
    });
    if stale {
        *draft = Some(CodeDraft { part: part.into(), feature: feature.into(), original: saved.into(), text: saved.into() });
    }
    let d = draft.as_mut()?;
    let edited = d.text != d.original;

    let rows = d.text.lines().count().clamp(4, 18);
    let editor = egui::TextEdit::multiline(&mut d.text).code_editor().desired_rows(rows).desired_width(f32::INFINITY);
    let response = ui.add_enabled(editable, editor);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, editable, "Step code"));
    if !editable {
        ui.weak("Unlock the part to change its code.");
        return None;
    }
    if d.original != saved {
        ui.colored_label(ui.visuals().warn_fg_color, "This step changed while you were editing it.");
        if ui.small_button("Load the new version").clicked() {
            *draft = None;
            return None;
        }
    }
    let mut apply = false;
    ui.horizontal(|ui| {
        let shortcut = response.has_focus() && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
        apply = ui.add_enabled(edited, egui::Button::new("Apply")).on_hover_text("Save and rebuild (Ctrl+Enter)").clicked()
            || (edited && shortcut);
        if ui.add_enabled(edited, egui::Button::new("Revert")).clicked() {
            d.text = d.original.clone();
        }
        if edited {
            ui.weak("Not applied yet");
        }
    });
    ui.weak("build123d. Reads and reassigns `part`. Parameters are in `p`.");
    apply.then(|| d.text.clone())
}

/// Camera direction of a named view, as (yaw, pitch) in radians. None for the user's own view.
fn view_direction(view: &str) -> Option<(f32, f32)> {
    let degrees = |yaw: f32, pitch: f32| Some((yaw.to_radians(), pitch.to_radians()));
    match view {
        "iso" => degrees(-50.0, 28.0),
        "front" => degrees(-90.0, 0.0),
        "back" => degrees(90.0, 0.0),
        "right" => degrees(0.0, 0.0),
        "left" => degrees(180.0, 0.0),
        // Just off straight down, where the camera's "up" would be undefined.
        "top" => degrees(-90.0, 89.9),
        "bottom" => degrees(-90.0, -89.9),
        _ => None,
    }
}

fn encode_png(pixels: &[u8], width: u32, height: u32) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(bytes)
}

/// What a click in the parts list asked for, applied once the list is drawn.
enum PartAction {
    /// A pin picked from the list, and where to open its note.
    OpenPin(usize, egui::Pos2),
    Select(String),
    Visible(String, bool),
    Isolate(String),
    GroupVisible(Vec<String>, bool),
    GroupIsolate(Vec<String>),
    GroupRename(String),
    GroupDelete(String),
    Ungroup(String),
    /// A part, and the group it is in now, to be typed over.
    PartGroup(String, String),
    GroupMove(String, [f64; 3], [f64; 3]),
    ShowAll,
    Kind(String, PartKind),
    Delete(String),
    Rename(String),
    Duplicate(String),
    Explain(String),
    Import,
}

/// An eye, crossed out when the part is hidden. Drawn by hand so it needs no icon font.
fn eye_button(ui: &mut egui::Ui, visible: bool, part: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, 16.0), egui::Sense::click());
    let visuals = ui.visuals();
    let color = if response.hovered() {
        visuals.strong_text_color()
    } else if visible {
        visuals.text_color()
    } else {
        visuals.weak_text_color()
    };
    let stroke = egui::Stroke::new(1.3, color);
    let c = rect.center();
    let (w, h) = (7.0_f32, 4.0_f32);
    let lid = |x: f32| h * (1.0 - (x / w).powi(2));
    let mut points: Vec<egui::Pos2> = (0..=16).map(|i| -w + 2.0 * w * i as f32 / 16.0).map(|x| c + egui::vec2(x, -lid(x))).collect();
    points.extend((1..16).map(|i| w - 2.0 * w * i as f32 / 16.0).map(|x| c + egui::vec2(x, lid(x))));
    ui.painter().add(egui::Shape::closed_line(points, stroke));
    if visible {
        ui.painter().circle_filled(c, 2.2, color);
    } else {
        ui.painter().line_segment([c + egui::vec2(-w, h + 1.5), c + egui::vec2(w, -h - 1.5)], stroke);
    }
    let action = if visible { "Hide" } else { "Show" };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{action} {part}")));
    response.on_hover_text(format!("{action} (H)"))
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// One step of a part as the panels show it: the imported file, or a feature.
struct Step<'a> {
    id: &'a str,
    label: String,
    prompt: &'a str,
    /// The design reason, if the model gave one.
    why: &'a str,
    /// Plain names for the parameters.
    labels: Option<&'a std::collections::BTreeMap<String, String>>,
    file: &'a str,
    params: Option<&'a intercraft_core::Params>,
    /// The snippet. An imported shape has none.
    code: Option<&'a str>,
}

fn steps(part: &Part) -> Vec<Step<'_>> {
    let mut list = Vec::with_capacity(part.features.len() + 1);
    if let Some(source) = &part.source {
        let name = source.rsplit('/').next().unwrap_or(source);
        list.push(Step {
            id: intercraft_geo::IMPORT_STEP_ID,
            label: format!("Imported {name}"),
            prompt: "Starting shape from an imported STEP file.",
            why: "",
            labels: None,
            file: source,
            params: None,
            code: None,
        });
    }
    list.extend(part.features.iter().map(|f| Step {
        id: &f.id,
        label: f.label.clone(),
        prompt: &f.prompt,
        why: &f.why,
        labels: Some(&f.labels),
        file: &f.file,
        params: Some(&f.params),
        code: Some(&f.code),
    }));
    list
}

fn step_card(ui: &mut egui::Ui, selected: bool, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let visuals = ui.visuals();
    let stroke = if selected {
        egui::Stroke::new(1.5, visuals.selection.stroke.color)
    } else {
        visuals.widgets.noninteractive.bg_stroke
    };
    egui::Frame::new()
        .fill(visuals.faint_bg_color)
        .stroke(stroke)
        .corner_radius(6.0)
        .inner_margin(8)
        .show(ui, |ui| {
            ui.set_width(150.0);
            ui.set_min_height(70.0);
            // The timeline row is horizontal, so stack the card's own contents.
            ui.vertical(add);
        })
        .response
        .interact(egui::Sense::click())
}

fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}...", text[..cut].trim_end()),
        None => text.to_owned(),
    }
}

/// 8.2 stays 8.2, 60.00 becomes 60. Keeps sizes short in narrow panels.
fn trim_mm(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
}

/// A pose as a GPU matrix. Rounding noise counts as no move, so a part that isn't
/// moving is drawn exactly as built.
fn mat4(pose: &Pose) -> glam::Mat4 {
    let r = &pose.rot;
    let still = (0..3).all(|i| (0..3).all(|j| (r[i][j] - if i == j { 1.0 } else { 0.0 }).abs() < 1e-9))
        && pose.pos.iter().all(|v| v.abs() < 1e-9);
    if still {
        return glam::Mat4::IDENTITY;
    }
    let col = |j: usize| glam::Vec4::new(r[0][j] as f32, r[1][j] as f32, r[2][j] as f32, 0.0);
    let [x, y, z] = pose.pos.map(|v| v as f32);
    glam::Mat4::from_cols(col(0), col(1), col(2), glam::Vec4::new(x, y, z, 1.0))
}

/// The colour slot of a part: its place in the list, or for a part in a group, the
/// place of the group's first part, so an imported assembly is one colour.
fn color_slot(parts: &[Part], index: usize) -> usize {
    // Only imports share a colour: design parts tidied into a group keep their own.
    let part = &parts[index];
    match part.group.as_deref().filter(|_| part.source.is_some()) {
        Some(group) => {
            let top = group.split('/').next().unwrap_or(group);
            let same = |p: &Part| p.source.is_some() && intercraft_core::in_group(p.group.as_deref(), top);
            parts.iter().position(same).unwrap_or(index)
        }
        None => index,
    }
}

fn part_color(kind: PartKind, index: usize) -> [f32; 3] {
    match kind {
        PartKind::Reference => REFERENCE_COLOR,
        PartKind::Design => PART_COLORS[index % PART_COLORS.len()],
    }
}

fn paint_dot(ui: &mut egui::Ui, color: egui::Color32, hint: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("Status: {hint}")));
    response.on_hover_text(hint);
}

fn status_dot(ui: &egui::Ui, entry: Option<&Entry>) -> (egui::Color32, &'static str) {
    match entry {
        Some(e) if e.stale => (ui.visuals().weak_text_color(), "Rebuilding"),
        Some(e) if e.result.ok => (settings::good_color(ui.visuals()), "Built"),
        Some(_) => (ui.visuals().error_fg_color, "Failed"),
        None => (ui.visuals().weak_text_color(), "Not built"),
    }
}

/// Volume change caused by one feature, e.g. "-813.3 mm³".
fn volume_delta(result: &FeatureResult) -> Option<String> {
    let report = result.report.as_ref()?;
    Some(match report.volume_before {
        Some(before) => format!("{:+.1} mm³", report.volume - before),
        None => format!("{:.1} mm³", report.volume),
    })
}

impl TabViewer for State {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::new(*tab)
    }

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        format!("{tab:?}").into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Viewport => {
                let input = self.viewport.ui(ui);
                self.viewport_overlay(ui, input);
            }
            Tab::Parts => self.parts_ui(ui),
            Tab::Inspector => self.inspector_ui(ui),
            Tab::Brief => self.brief_ui(ui),
            Tab::Timeline => self.timeline_ui(ui),
            Tab::Chat => {
                let context = self
                    .selected_part
                    .as_ref()
                    .map(|part| format!("Viewer note: the user has part '{part}' selected"));
                if self.chat.wants_mentions() {
                    let items = self.mentionables();
                    self.chat.set_mentionables(items);
                }
                self.chat.ui(ui, context);
            }
            Tab::Sketch => {
                let can_attach = !self.chat.busy();
                if let Some(sketch::SketchAction::Backdrop(view)) = self.sketch.ui(ui, can_attach) {
                    let ctx = ui.ctx().clone();
                    self.set_sketch_backdrop(&ctx, view);
                }
            }
        }
    }

    fn is_closeable(&self, _tab: &Tab) -> bool {
        false
    }

    // The viewport draws its own background, edge to edge.
    // Every tab, the viewport included, gets the panel background, so the dock's
    // margin around the 3D view matches the rest of the window.
    fn clear_background(&self, _tab: &Tab) -> bool {
        true
    }

    fn scroll_bars(&self, tab: &Tab) -> [bool; 2] {
        // These two manage their own scrolling.
        if matches!(tab, Tab::Viewport | Tab::Chat | Tab::Sketch) { [false, false] } else { [true, true] }
    }
}
