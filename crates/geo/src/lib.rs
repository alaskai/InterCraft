// intercraft-geo: geometry backend trait and the Python (build123d) worker client.
// bytemuck 1, serde 1, serde_json 1, anyhow 1

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct FeatureInput {
    pub id: String,
    pub code: String,
    pub params: serde_json::Map<String, serde_json::Value>,
    /// For a part's first step: a STEP file (already checked to be inside the
    /// project's imports folder) that becomes the starting shape.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub import: Option<PathBuf>,
}

impl FeatureInput {
    pub fn snippet(id: &str, code: &str, params: &serde_json::Map<String, serde_json::Value>) -> Self {
        Self { id: id.to_owned(), code: code.to_owned(), params: params.clone(), import: None }
    }

    pub fn import(path: PathBuf) -> Self {
        Self { id: IMPORT_STEP_ID.to_owned(), code: String::new(), params: Default::default(), import: Some(path) }
    }
}

/// Feature id of the imported-file step at the start of an imported part.
pub const IMPORT_STEP_ID: &str = "import";

#[derive(Debug, Clone)]
pub struct RebuildRequest {
    pub part: String,
    pub features: Vec<FeatureInput>,
    /// Where the part sits in the assembly: x, y, z in mm, then rotation about
    /// X, Y and Z in degrees. Every step is shown, measured and exported there.
    pub placement: Option<[f64; 6]>,
}

/// Numbers reported after every feature. All lengths in mm.
#[derive(Debug, Clone, Deserialize)]
pub struct Report {
    pub volume: f64,
    pub volume_before: Option<f64>,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub faces: u32,
    pub edges: u32,
    pub valid: bool,
    /// Faces OpenCascade couldn't mesh, left out of the picture but still in the shape.
    #[serde(default)]
    pub faces_not_drawn: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FeatureResult {
    pub part: String,
    pub feature_id: String,
    pub index: usize,
    pub ok: bool,
    #[serde(default)]
    pub cached: bool,
    pub mesh: Option<PathBuf>,
    pub report: Option<Report>,
    pub error: Option<String>,
    pub ms: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum GeoEvent {
    Ready { build123d: String },
    Feature(FeatureResult),
    Done { part: String },
    Exported { path: PathBuf },
    Measured { id: u64, data: serde_json::Value },
    Inspected { id: u64, data: serde_json::Value },
    Fitted { id: u64, data: serde_json::Value },
    /// An answer that isn't about a shape, such as fastener sizes.
    Info { id: u64, data: serde_json::Value },
    /// A long job is still going (one step of a motion check done).
    Progress { id: u64 },
    Error {
        #[serde(default)]
        id: Option<u64>,
        error: String,
    },
    /// The worker process ended. Not sent by the worker itself.
    #[serde(skip)]
    Exited,
}

/// Anything that can turn a feature list into geometry.
/// Results arrive as events so the UI can show each step as it lands.
pub trait GeometryBackend {
    fn rebuild(&mut self, req: RebuildRequest) -> Result<()>;
    fn try_recv(&mut self) -> Option<GeoEvent>;
}

/// A single build step that runs longer than this is treated as stuck (usually an
/// endless loop in a snippet) and the worker is restarted. 60 s, or
/// INTERCRAFT_BUILD_TIMEOUT seconds (the tests use a short one).
pub fn build_timeout() -> Duration {
    static TIMEOUT: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *TIMEOUT.get_or_init(|| {
        let secs = std::env::var("INTERCRAFT_BUILD_TIMEOUT").ok().and_then(|v| v.parse().ok());
        Duration::from_secs(secs.unwrap_or(60).max(1))
    })
}

/// Per-process memory cap, so a runaway snippet can't swallow the whole machine.
#[cfg(windows)]
const MEMORY_LIMIT: usize = 4 << 30;

/// Loading OpenCascade takes a few seconds, more on a cold disk. Not a build step.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

/// Reading and meshing a big imported assembly can take minutes, and that isn't a
/// stuck snippet. The worker still reports between stages, so this is per stage.
pub const IMPORT_TIMEOUT: Duration = Duration::from_secs(600);

type Wake = Arc<dyn Fn() + Send + Sync>;

pub struct PythonWorker {
    child: Child,
    /// Requests go to a writer thread. Writing to the pipe straight from the UI would
    /// block it whenever the worker is busy and the pipe is full, freezing the window.
    requests: std::sync::mpsc::Sender<String>,
    events: Receiver<GeoEvent>,
    cache_dir: PathBuf,
    next_id: u64,
    wake: Wake,
    /// Requests sent but not finished yet.
    in_flight: u32,
    /// When the worker last showed progress (a request sent while idle, or any event).
    last_progress: Instant,
    /// The worker has finished loading and said so.
    ready: bool,
    /// Something in flight reads an imported file, so allow IMPORT_TIMEOUT.
    slow: bool,
    #[cfg(windows)]
    _job: Option<job::Job>,
}

impl PythonWorker {
    /// `wake` is called from the reader thread whenever an event arrives.
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Self::start(Arc::new(wake))
    }

    /// Kill the worker and start a fresh one. Used when a build is stuck.
    pub fn restart(&mut self) -> Result<()> {
        let fresh = Self::start(self.wake.clone())?;
        *self = fresh; // dropping the old one kills it
        Ok(())
    }

    /// End the worker process now, as running out of memory would. For tests.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        // Ending a process takes a moment; without the wait it can still finish a quick build.
        let _ = self.child.wait();
    }

    /// True when a build has gone longer than `build_timeout()` without any progress.
    pub fn stuck(&self) -> bool {
        self.in_flight > 0 && self.last_progress.elapsed() > self.current_timeout()
    }

    /// Whether the OS memory cap is in force (Windows job object). False elsewhere.
    pub fn memory_capped(&self) -> bool {
        #[cfg(windows)]
        return self._job.is_some();
        #[cfg(not(windows))]
        false
    }

    /// How long the worker may go quiet before it counts as stuck, right now.
    pub fn current_timeout(&self) -> Duration {
        if !self.ready {
            STARTUP_TIMEOUT
        } else if self.slow {
            IMPORT_TIMEOUT.max(build_timeout())
        } else {
            build_timeout()
        }
    }

    /// Whether a request in flight reads an imported file.
    pub fn importing(&self) -> bool {
        self.slow
    }

    fn start(wake: Wake) -> Result<Self> {
        let python = find_python();
        let script = find_worker_script();
        if !script.exists() {
            bail!("worker script not found at {}. Keep the worker folder next to the program", script.display());
        }

        let mut cmd = Command::new(&python);
        cmd.arg(&script)
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("starting the geometry worker with {}. Keep the python folder next to the program, or install Python 3.11 with the packages in worker/requirements.lock", python.display()))?;
        #[cfg(windows)]
        let job = job::Job::limit(&child, MEMORY_LIMIT);
        let mut stdin = child.stdin.take().context("worker stdin")?;
        let stdout = child.stdout.take().context("worker stdout")?;

        // Ends when the worker is dropped (the sender goes) or its pipe breaks; a dead
        // worker shows up as GeoEvent::Exited from the reader below.
        let (requests, outgoing) = channel::<String>();
        std::thread::spawn(move || {
            for line in outgoing {
                if writeln!(stdin, "{line}").and_then(|()| stdin.flush()).is_err() {
                    return;
                }
            }
        });

        let (tx, events) = channel();
        let reader_wake = wake.clone();
        std::thread::spawn(move || {
            let wake = reader_wake;
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let event = serde_json::from_str::<GeoEvent>(&line).unwrap_or_else(|e| {
                    GeoEvent::Error { id: None, error: format!("bad worker message: {e}: {line}") }
                });
                if tx.send(event).is_err() {
                    return;
                }
                wake();
            }
            let _ = tx.send(GeoEvent::Exited);
            wake();
        });

        let cache_dir = std::env::temp_dir().join("intercraft-cache");
        Ok(Self {
            child,
            requests,
            events,
            cache_dir,
            next_id: 1,
            wake,
            in_flight: 0,
            last_progress: Instant::now(),
            ready: false,
            slow: false,
            #[cfg(windows)]
            _job: job,
        })
    }

    /// Bookkeeping for the stuck check, applied to every event.
    fn track(&mut self, event: &GeoEvent) {
        self.last_progress = Instant::now();
        if matches!(event, GeoEvent::Ready { .. }) {
            self.ready = true;
        }
        if matches!(
            event,
            GeoEvent::Done { .. }
                | GeoEvent::Exported { .. }
                | GeoEvent::Measured { .. }
                | GeoEvent::Inspected { .. }
                | GeoEvent::Fitted { .. }
                | GeoEvent::Info { .. }
                | GeoEvent::Error { .. }
        ) {
            self.in_flight = self.in_flight.saturating_sub(1);
            if self.in_flight == 0 {
                self.slow = false;
            }
        }
    }
}

/// What to tell the user when the worker went quiet for `timeout`.
pub fn stuck_message(timeout: Duration, importing: bool) -> String {
    let cause = if importing {
        "The imported file may be too big or too detailed to load"
    } else {
        "An endless loop in a snippet is the usual cause"
    };
    format!("A build step ran for over {} s and was stopped. {cause}.", timeout.as_secs())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Step,
    Stl,
}

impl PythonWorker {
    fn send(&mut self, mut msg: serde_json::Value) -> Result<()> {
        msg["id"] = self.next_id.into();
        msg["cache_dir"] = serde_json::json!(self.cache_dir);
        self.next_id += 1;
        if self.in_flight == 0 {
            self.last_progress = Instant::now();
        }
        self.in_flight += 1;
        let imports = msg["features"].as_array().is_some_and(|f| f.iter().any(|f| f.get("import").is_some()));
        // `nearby` meshes every part it checks, the first time it sees it, which for
        // a detailed import takes as long as reading it did.
        if imports || msg.get("step").is_some() || msg["cmd"] == "nearby" {
            self.slow = true;
        }
        self.requests.send(msg.to_string()).context("the geometry worker has stopped")
    }

    fn recv_blocking(&mut self) -> Result<GeoEvent> {
        let timeout = self.current_timeout();
        match self.events.recv_timeout(timeout) {
            Ok(GeoEvent::Exited) => bail!("the geometry worker stopped (it may have run out of memory)"),
            Ok(event) => {
                self.track(&event);
                Ok(event)
            }
            Err(_) => bail!("{}", stuck_message(timeout, self.slow)),
        }
    }

    /// Rebuild and wait for every feature result. For callers without a UI loop.
    pub fn build_blocking(&mut self, req: RebuildRequest) -> Result<Vec<FeatureResult>> {
        self.rebuild(req)?;
        let mut results = Vec::new();
        loop {
            match self.recv_blocking()? {
                GeoEvent::Feature(result) => results.push(result),
                GeoEvent::Done { .. } => return Ok(results),
                GeoEvent::Error { error, .. } => bail!(error),
                _ => {}
            }
        }
    }

    /// Ask for a measurement without waiting. `a` and `b` select an edge, vertex, face or
    /// point of a built shape, e.g. `{"mesh": key, "kind": "edge", "index": 3}`. With
    /// only `a`, the result describes that one item (length, radius...). Returns the
    /// request id, which comes back on `GeoEvent::Measured` or `Error`.
    pub fn request_measure(&mut self, a: serde_json::Value, b: Option<serde_json::Value>) -> Result<u64> {
        let id = self.next_id;
        self.send(serde_json::json!({ "cmd": "measure", "a": a, "b": b }))?;
        Ok(id)
    }

    pub fn measure_blocking(&mut self, a: serde_json::Value, b: Option<serde_json::Value>) -> Result<serde_json::Value> {
        let id = self.request_measure(a, b)?;
        self.wait_for(id)
    }

    /// Faces, holes and circular edges of a built shape, by its mesh key.
    pub fn inspect_blocking(&mut self, mesh_key: &str) -> Result<serde_json::Value> {
        let id = self.next_id;
        self.send(serde_json::json!({ "cmd": "inspect", "mesh": mesh_key }))?;
        self.wait_for(id)
    }

    /// Check every pair of built shapes for overlap and clearance, without waiting.
    /// `parts` are (name, mesh key). The answer arrives as `GeoEvent::Fitted`.
    pub fn request_fit(&mut self, parts: &[(String, String)]) -> Result<u64> {
        let id = self.next_id;
        let parts: Vec<_> = parts.iter().map(|(name, mesh)| serde_json::json!({ "name": name, "mesh": mesh })).collect();
        self.send(serde_json::json!({ "cmd": "fit", "parts": parts }))?;
        Ok(id)
    }

    pub fn fit_blocking(&mut self, parts: &[(String, String)]) -> Result<serde_json::Value> {
        let id = self.request_fit(parts)?;
        self.wait_for(id)
    }

    /// Check a built shape for 3D printing, without waiting. The answer arrives as
    /// `GeoEvent::Info` with this id.
    pub fn request_print_check(&mut self, mesh_key: &str, min_wall: f64, up: [f64; 3]) -> Result<u64> {
        let id = self.next_id;
        self.send(serde_json::json!({ "cmd": "print_check", "mesh": mesh_key, "min_wall": min_wall, "up": up }))?;
        Ok(id)
    }

    pub fn print_check_blocking(&mut self, mesh_key: &str, min_wall: f64, up: [f64; 3]) -> Result<serde_json::Value> {
        let id = self.request_print_check(mesh_key, min_wall, up)?;
        self.wait_for(id)
    }

    /// Move parts through a joint's range and check for clashes at each value, without
    /// waiting. `parts` lists each part's mesh key, and for the parts that move, one
    /// extra move per value as [x, y, z, rx, ry, rz]. The answer arrives as
    /// `GeoEvent::Info` with this id.
    pub fn request_sweep(&mut self, parts: &serde_json::Value, values: &[f64]) -> Result<u64> {
        let id = self.next_id;
        self.send(serde_json::json!({ "cmd": "sweep", "parts": parts, "values": values }))?;
        Ok(id)
    }

    pub fn sweep_blocking(&mut self, parts: &serde_json::Value, values: &[f64]) -> Result<serde_json::Value> {
        let id = self.request_sweep(parts, values)?;
        self.wait_for(id)
    }

    /// Pairs of built shapes that come within `within` mm of each other: each target
    /// against every other part, or with no targets, every pair. `parts` are (name,
    /// mesh key). Answers `{"pairs": [{a, b, clearance, a_point, b_point}], ...}`.
    pub fn nearby_blocking(&mut self, parts: &[(String, String)], targets: &[String], within: f64) -> Result<serde_json::Value> {
        let id = self.next_id;
        let parts: Vec<_> = parts.iter().map(|(name, mesh)| serde_json::json!({ "name": name, "mesh": mesh })).collect();
        self.send(serde_json::json!({ "cmd": "nearby", "parts": parts, "targets": targets, "within": within }))?;
        self.wait_for(id)
    }

    /// What the user pointed at, without waiting: `kind` is "vertex", "edge" or "face"
    /// with `index`, or "face_at" with a `point` on the surface (assembly mm). The answer
    /// arrives as `GeoEvent::Info` with describe()'s facts and the index.
    pub fn request_reference(&mut self, mesh: &str, kind: &str, index: Option<usize>, point: Option<[f32; 3]>) -> Result<u64> {
        let id = self.next_id;
        self.send(serde_json::json!({ "cmd": "reference", "mesh": mesh, "kind": kind, "index": index, "point": point }))?;
        Ok(id)
    }

    /// List the bodies in a STEP file, without waiting. The answer arrives as
    /// `GeoEvent::Info` with `{"bodies": [{"name", "solids"}]}`, in file order.
    pub fn request_step_contents(&mut self, step: &Path) -> Result<u64> {
        let id = self.next_id;
        self.send(serde_json::json!({ "cmd": "step_contents", "step": step }))?;
        Ok(id)
    }

    pub fn step_contents_blocking(&mut self, step: &Path) -> Result<serde_json::Value> {
        let id = self.request_step_contents(step)?;
        self.wait_for(id)
    }

    /// Write each body of a STEP file to its own file, one path per body in the order
    /// `request_step_contents` listed them. Answers with `GeoEvent::Info`.
    pub fn request_split_step(&mut self, step: &Path, files: &[PathBuf]) -> Result<u64> {
        let id = self.next_id;
        self.send(serde_json::json!({ "cmd": "split_step", "step": step, "files": files }))?;
        Ok(id)
    }

    pub fn split_step_blocking(&mut self, step: &Path, files: &[PathBuf]) -> Result<serde_json::Value> {
        let id = self.request_split_step(step, files)?;
        self.wait_for(id)
    }

    /// Real sizes for a metric screw size ("M4"): clearance holes, tap drill, head,
    /// nut and heat-set insert, from the ISO tables in bd_warehouse.
    pub fn fastener_info_blocking(&mut self, size: &str) -> Result<serde_json::Value> {
        let id = self.next_id;
        self.send(serde_json::json!({ "cmd": "fastener_info", "size": size }))?;
        self.wait_for(id)
    }

    fn wait_for(&mut self, id: u64) -> Result<serde_json::Value> {
        loop {
            match self.recv_blocking()? {
                GeoEvent::Measured { id: got, data }
                | GeoEvent::Inspected { id: got, data }
                | GeoEvent::Fitted { id: got, data }
                | GeoEvent::Info { id: got, data }
                    if got == id =>
                {
                    return Ok(data)
                }
                GeoEvent::Error { id: Some(got), error } if got == id => bail!(error),
                _ => {}
            }
        }
    }

    /// Start an export without waiting. The result arrives as `GeoEvent::Exported` or `Error`.
    pub fn request_export(&mut self, req: RebuildRequest, format: ExportFormat, path: &Path) -> Result<()> {
        self.send(export_message(req, format, path))
    }

    /// Build the part and write it to `path`. STEP stays exact, STL is tessellated.
    pub fn export_blocking(
        &mut self,
        req: RebuildRequest,
        format: ExportFormat,
        path: &Path,
    ) -> Result<PathBuf> {
        self.send(export_message(req, format, path))?;
        loop {
            match self.recv_blocking()? {
                GeoEvent::Exported { path } => return Ok(path),
                GeoEvent::Error { error, .. } => bail!(error),
                _ => {}
            }
        }
    }
}

fn export_message(req: RebuildRequest, format: ExportFormat, path: &Path) -> serde_json::Value {
    serde_json::json!({
        "cmd": "export",
        "part": req.part,
        "features": req.features,
        "placement": req.placement,
        "path": path,
        "format": match format {
            ExportFormat::Step => "step",
            ExportFormat::Stl => "stl",
        },
    })
}

impl GeometryBackend for PythonWorker {
    fn rebuild(&mut self, req: RebuildRequest) -> Result<()> {
        self.send(serde_json::json!({
            "cmd": "rebuild",
            "part": req.part,
            "features": req.features,
            "placement": req.placement,
        }))
    }

    fn try_recv(&mut self) -> Option<GeoEvent> {
        let event = self.events.try_recv().ok()?;
        self.track(&event);
        Some(event)
    }
}

impl Drop for PythonWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The folder the program runs from. A release is unzipped into one folder, with
/// `python` and `worker` beside the program, so it works from wherever it was put.
pub fn install_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// The Python that ships with a release, if `dir` holds one.
pub fn bundled_python(dir: &Path) -> Option<PathBuf> {
    let python = dir.join("python").join(if cfg!(windows) { "python.exe" } else { "bin/python" });
    python.exists().then_some(python)
}

/// The worker script that ships with a release, if `dir` holds one.
pub fn bundled_worker(dir: &Path) -> Option<PathBuf> {
    let script = dir.join("worker").join("worker.py");
    script.exists().then_some(script)
}

/// Which Python and worker script will be used, for support and the self-test.
pub fn worker_paths() -> (PathBuf, PathBuf) {
    (find_python(), find_worker_script())
}

fn find_python() -> PathBuf {
    if let Some(p) = std::env::var_os("INTERCRAFT_PYTHON") {
        return p.into();
    }
    if let Some(bundled) = install_dir().and_then(|dir| bundled_python(&dir)) {
        return bundled;
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let venv = Path::new(&local).join("InterCraft/venv/Scripts/python.exe");
        if venv.exists() {
            return venv;
        }
    }
    "python".into()
}

fn find_worker_script() -> PathBuf {
    if let Some(p) = std::env::var_os("INTERCRAFT_WORKER") {
        return p.into();
    }
    if let Some(bundled) = install_dir().and_then(|dir| bundled_worker(&dir)) {
        return bundled;
    }
    // Dev layout: the worker sits next to the crates folder.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../worker/worker.py")
}

/// Triangle mesh as written by the worker (.icm file).
#[derive(Debug, Clone, Default)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    /// One polyline per BRep edge, in the shape's edge order.
    pub edges: Vec<Vec<[f32; 3]>>,
    /// BRep vertices (corners), in the shape's vertex order.
    pub corners: Vec<[f32; 3]>,
}

impl Mesh {
    /// The key the worker caches this shape under, for measure and inspect requests.
    pub fn key_of(path: &Path) -> Option<String> {
        Some(path.file_stem()?.to_string_lossy().into_owned())
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&bytes).with_context(|| format!("reading mesh {}", path.display()))
    }

    /// ICM2: header, triangles, then edge polylines and corner points.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(4)? != b"ICM2" {
            bail!("not an ICM2 mesh");
        }
        let nv = r.u32()? as usize;
        let nt = r.u32()? as usize;
        let positions = r.points(nv)?;
        let normals = r.points(nv)?;
        let indices: Vec<u32> = bytemuck::pod_collect_to_vec(r.take(nt * 12)?);
        if indices.iter().any(|&i| i as usize >= nv) {
            bail!("a triangle points past the vertex list");
        }
        let edge_count = r.u32()? as usize;
        let mut edges = Vec::with_capacity(edge_count.min(100_000));
        for _ in 0..edge_count {
            let n = r.u32()? as usize;
            edges.push(r.points(n)?);
        }
        let corner_count = r.u32()? as usize;
        let corners = r.points(corner_count)?;
        if r.at != bytes.len() {
            bail!("trailing bytes after the mesh");
        }
        Ok(Self { positions, normals, indices, edges, corners })
    }

    /// Min and max corners, or None for an empty mesh.
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let first = *self.positions.first()?;
        Some(self.positions.iter().fold((first, first), |(mut lo, mut hi), p| {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
            (lo, hi)
        }))
    }
}

/// Bounds-checked little-endian reader, so a damaged mesh file is an error, not a panic.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.bytes.len());
        let Some(end) = end else { bail!("mesh file is truncated") };
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }

    fn points(&mut self, n: usize) -> Result<Vec<[f32; 3]>> {
        let len = n.checked_mul(12).ok_or_else(|| anyhow::anyhow!("mesh count overflows"))?;
        Ok(bytemuck::pod_collect_to_vec(self.take(len)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_folder_is_found_by_what_is_in_it() {
        let dir = std::env::temp_dir().join(format!("intercraft-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(bundled_python(&dir).is_none() && bundled_worker(&dir).is_none(), "an empty folder holds neither");
        let python = dir.join("python").join(if cfg!(windows) { "python.exe" } else { "bin/python" });
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, "").unwrap();
        std::fs::create_dir_all(dir.join("worker")).unwrap();
        std::fs::write(dir.join("worker/worker.py"), "").unwrap();
        assert_eq!(bundled_python(&dir), Some(python));
        assert_eq!(bundled_worker(&dir), Some(dir.join("worker").join("worker.py")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn sample() -> Vec<u8> {
        let mut b = b"ICM2".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        for v in [[0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]] {
            b.extend(bytemuck::cast_slice(&v));
        }
        for _ in 0..3 {
            b.extend(bytemuck::cast_slice(&[0f32, 0., 1.]));
        }
        b.extend(bytemuck::cast_slice(&[0u32, 1, 2]));
        b.extend(1u32.to_le_bytes()); // one edge
        b.extend(2u32.to_le_bytes());
        b.extend(bytemuck::cast_slice(&[0f32, 0., 0., 1., 0., 0.]));
        b.extend(1u32.to_le_bytes()); // one corner
        b.extend(bytemuck::cast_slice(&[0f32, 0., 0.]));
        b
    }

    #[test]
    fn parses_a_mesh_with_edges() {
        let mesh = Mesh::parse(&sample()).unwrap();
        assert_eq!((mesh.positions.len(), mesh.indices.len(), mesh.edges.len(), mesh.corners.len()), (3, 3, 1, 1));
    }

    #[test]
    fn damaged_files_are_errors_not_panics() {
        let good = sample();
        for cut in 0..good.len() {
            assert!(Mesh::parse(&good[..cut]).is_err(), "accepted a file cut at {cut}");
        }
        let mut bad_index = good.clone();
        bad_index[12 + 72..12 + 76].copy_from_slice(&99u32.to_le_bytes());
        assert!(Mesh::parse(&bad_index).is_err());
        let mut huge = good.clone();
        huge[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Mesh::parse(&huge).is_err());
        let mut extra = good;
        extra.push(0);
        assert!(Mesh::parse(&extra).is_err());
    }
}

#[cfg(windows)]
mod job {
    // Windows job object: caps the worker's memory and kills it when the app exits.
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };

    pub struct Job(HANDLE);

    // The handle is only used to close the job, from whichever thread drops it.
    unsafe impl Send for Job {}

    impl Job {
        /// None if the job can't be set up; the worker still runs, just without the cap.
        pub fn limit(child: &Child, memory_limit: usize) -> Option<Self> {
            // SAFETY: plain Win32 calls on a handle we own; the struct is zeroed then filled.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return None;
                }
                let job = Job(handle);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags =
                    JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                info.ProcessMemoryLimit = memory_limit;
                let ok = SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 || AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) == 0 {
                    return None;
                }
                Some(job)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: closing the handle we created. With KILL_ON_JOB_CLOSE this ends the worker.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
