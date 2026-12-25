//! Async batch encode queue: one HandBrakeCLI child at a time, live progress
//! events, and clean cancellation (kill + reap + remove partial output).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::window::{ProgressBarState, ProgressBarStatus};
use tauri::{AppHandle, Emitter, Manager, Runtime, UserAttentionType};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Notify;

use crate::{advanced::AdvancedSettings, cli, edit::SourceEdit, failure::{self, SharedLog}, finish, fit, hardware, hold, jsonblock::JsonBlockParser, presets, process, saved, subtitles::{self, CaptionSettings, Step}, watch, AppState};

pub const EVT_QUEUE: &str = "queue-updated";
const APP_TITLE: &str = "Shrink Smithy";
pub const EVT_PROGRESS: &str = "encode-progress";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub id: String,
    pub name: String,
    pub input: String,
    /// Final output path; filled in when the job starts.
    pub output: Option<String>,
    /// Simple preset id, or "advanced".
    pub preset: String,
    /// Settings snapshot for Advanced Mode jobs (taken at enqueue time).
    #[serde(skip)]
    pub advanced: Option<Box<AdvancedSettings>>,
    /// Crop and range chosen for this file.
    pub edit: SourceEdit,
    pub encoder: Option<String>,
    pub status: Status,
    /// The source was not there when the queue came back after a restart.
    pub missing: bool,
    /// Running, but on hold.
    pub paused: bool,
    /// Over all passes.
    pub progress: f64,
    /// Of the current pass only.
    #[serde(skip)]
    pub pass_progress: f64,
    pub fps: f64,
    pub avg_fps: f64,
    pub eta_secs: Option<u64>,
    /// Why it failed, in plain words, and what HandBrakeCLI said about it.
    pub error: Option<String>,
    pub detail: Option<String>,
    /// Source and output size in bytes, filled in when the job is done.
    pub input_size: Option<u64>,
    pub output_size: Option<u64>,
    /// Length of the source, where it is known.
    #[serde(skip)]
    pub duration_secs: Option<f64>,
    /// Largest output in megabytes, as set when the job was added.
    pub fit_mb: Option<f64>,
    /// The result is larger than that all the same.
    pub over: bool,
    /// Captions to make first, as set when the job was added.
    pub captions: Option<CaptionSettings>,
    /// What became of them, unless they are simply in the video.
    pub caption_note: Option<String>,
    /// That note tells of a failure.
    pub caption_failed: bool,
    /// Whether the encode is in its last pass, the one that writes the output.
    #[serde(skip)]
    pub last_pass: bool,
    /// Which run of the queue the job belongs to; progress covers one run.
    #[serde(skip)]
    batch: u64,
}

impl Job {
    fn new(s: saved::SavedJob, batch: u64) -> Self {
        let name = Path::new(&s.input).file_name().map(|n| n.to_string_lossy().into_owned());
        Job {
            id: s.id,
            name: name.unwrap_or_else(|| s.input.clone()),
            input: s.input,
            output: None,
            preset: s.preset,
            advanced: s.advanced,
            edit: s.edit,
            encoder: None,
            status: Status::Queued,
            missing: false,
            paused: false,
            progress: 0.0,
            pass_progress: 0.0,
            fps: 0.0,
            avg_fps: 0.0,
            eta_secs: None,
            error: None,
            detail: None,
            input_size: None,
            output_size: None,
            duration_secs: s.duration_secs,
            fit_mb: s.fit_mb,
            over: false,
            captions: s.captions,
            caption_note: None,
            caption_failed: false,
            last_pass: false,
            batch,
        }
    }

    fn to_saved(&self) -> saved::SavedJob {
        saved::SavedJob {
            id: self.id.clone(),
            input: self.input.clone(),
            preset: self.preset.clone(),
            advanced: self.advanced.clone(),
            edit: self.edit.clone(),
            duration_secs: self.duration_secs,
            fit_mb: self.fit_mb,
            captions: self.captions.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub id: String,
    /// "encoding" | "muxing" | "scanning" | "paused", before that "sound" | "captions"
    pub phase: String,
    /// 0–100
    pub progress: f64,
    pub fps: f64,
    pub avg_fps: f64,
    pub eta_secs: Option<u64>,
    pub pass: u64,
    pub pass_count: u64,
}

impl Progress {
    /// Progress over all passes.
    fn overall(&self) -> f64 {
        (self.pass.max(1) - 1) as f64 / self.pass_count.max(1) as f64 * 100.0 + self.progress / self.pass_count.max(1) as f64
    }
}

#[derive(Default)]
pub struct Queue {
    pub jobs: Vec<Job>,
    worker_running: bool,
    batch: u64,
    /// Title last put on the window, to skip redundant updates.
    title: String,
    active: Option<(String, Arc<Notify>)>,
    /// Everything this app wrote since it started, also after the job left the
    /// list. The signature is filled in once a file is complete.
    outputs: Outputs,
    /// The app is closing: the running job goes back to waiting.
    closing: bool,
    /// The running HandBrakeCLI and files that are not complete, for `saved`.
    pub encoder: Option<process::ProcId>,
    pub partials: Vec<saved::Partial>,
    /// What HandBrakeCLI wrote, by job, for as long as the job is in the list.
    logs: HashMap<String, SharedLog>,
    /// How the current run went so far.
    tally: finish::Tally,
}

/// Output files by resolved path.
#[derive(Default, Clone)]
pub struct Outputs(HashMap<PathBuf, Option<watch::Sig>>);

impl Outputs {
    /// Resolves links in the folder part, so that one file has one key.
    fn key(path: &Path) -> PathBuf {
        match (path.parent().and_then(|d| d.canonicalize().ok()), path.file_name()) {
            (Some(dir), Some(name)) => dir.join(name),
            _ => path.to_path_buf(),
        }
    }

    /// Whether `path` is one of the outputs, or one that was moved there since.
    pub fn contains(&self, path: &Path, sig: &watch::Sig) -> bool {
        self.0.contains_key(&Self::key(path)) || self.0.values().any(|s| s.as_ref() == Some(sig))
    }
}

/// `(percent, finished, total)` for one run of the queue, None when nothing is
/// left to do. Cancelled jobs do not count.
fn batch_progress(jobs: &[Job], batch: u64) -> Option<(u64, usize, usize)> {
    let run: Vec<&Job> = jobs.iter().filter(|j| j.batch == batch && j.status != Status::Cancelled).collect();
    let finished = run.iter().filter(|j| matches!(j.status, Status::Done | Status::Failed)).count();
    if finished == run.len() {
        return None;
    }
    let partial: f64 = run.iter().filter(|j| j.status == Status::Running).map(|j| j.progress / 100.0).sum();
    Some((((finished as f64 + partial) / run.len() as f64 * 100.0) as u64, finished, run.len()))
}

/// Mirrors queue progress in the window title and on the taskbar or Dock icon.
pub fn show_window_progress<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window("main") else { return };
    let (title, percent, paused) = {
        let state = app.state::<AppState>();
        let reason = state.hold.reason();
        let paused = reason.is_some();
        let word = state.texts.lock().unwrap().paused.clone();
        let mut q = state.queue.lock().unwrap();
        let run = batch_progress(&q.jobs, q.batch).filter(|_| reason != Some(hold::Reason::Restored));
        let (title, percent) = match run {
            Some((percent, finished, total)) => {
                let paused = if paused { format!("{word} · ") } else { String::new() };
                (format!("{paused}{percent}% · {finished}/{total} · {APP_TITLE}"), Some(percent))
            }
            None => (APP_TITLE.to_string(), None),
        };
        if q.title == title {
            return;
        }
        q.title = title.clone();
        (title, percent, paused)
    };
    let _ = window.set_title(&title);
    let _ = window.set_progress_bar(ProgressBarState {
        status: Some(match percent {
            None => ProgressBarStatus::None,
            Some(_) if paused => ProgressBarStatus::Paused,
            Some(_) => ProgressBarStatus::Normal,
        }),
        progress: percent,
    });
}

/// Flashes the taskbar entry or bounces the Dock icon once, unless the user is
/// looking at the app anyway.
fn request_attention<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        if !window.is_focused().unwrap_or(false) {
            let _ = window.request_user_attention(Some(UserAttentionType::Informational));
        }
    }
}

impl Queue {
    pub fn is_busy(&self) -> bool {
        self.worker_running
    }

    /// What is left to do, a job that is being encoded included.
    pub fn unfinished(&self) -> Vec<saved::SavedJob> {
        let left = |j: &&Job| matches!(j.status, Status::Queued | Status::Running);
        self.jobs.iter().filter(left).map(Job::to_saved).collect()
    }

    pub fn log(&self, id: &str) -> Option<String> {
        self.logs.get(id).map(|l| l.lock().unwrap().text())
    }

    fn forget_logs(&mut self) {
        let Queue { jobs, logs, .. } = self;
        logs.retain(|id, _| jobs.iter().any(|j| j.id == *id));
    }

    pub fn outputs(&self) -> Outputs {
        self.outputs.clone()
    }
}

fn emit_queue<R: Runtime>(app: &AppHandle<R>) {
    saved::save(app);
    show_window_progress(app);
    let state = app.state::<AppState>();
    let jobs = state.queue.lock().unwrap().jobs.clone();
    let _ = app.emit(EVT_QUEUE, jobs);
}

pub fn enqueue<R: Runtime>(
    app: &AppHandle<R>,
    inputs: Vec<String>,
    preset: String,
    advanced: Option<AdvancedSettings>,
    mut edits: HashMap<String, SourceEdit>,
    durations: &HashMap<String, f64>,
) -> Result<Vec<Job>, String> {
    let preset = match &advanced {
        Some(s) => {
            // Surface bad settings (e.g. malformed extra flags) now, not mid-batch.
            crate::advanced::build_args(s, "in", "out")?;
            "advanced".to_string()
        }
        None => {
            presets::find(&preset).ok_or_else(|| format!("unknown preset '{preset}'"))?;
            preset
        }
    };
    let extra_flags = advanced.as_ref().map_or("", |s| s.extra_flags.as_str());
    for (input, e) in &edits {
        e.apply(&mut vec![], extra_flags).map_err(|err| format!("{input}: {err}"))?;
    }
    let state = app.state::<AppState>();
    let (fit_mb, captions) = {
        let cfg = state.config.lock().unwrap();
        (cfg.fit_mb, cfg.captions.for_job(advanced.as_ref())?)
    };
    let advanced = advanced.map(Box::new);
    let jobs = inputs
        .into_iter()
        .map(|input| saved::SavedJob {
            id: uuid::Uuid::new_v4().to_string(),
            preset: preset.clone(),
            advanced: advanced.clone(),
            edit: edits.remove(&input).unwrap_or_default(),
            duration_secs: durations.get(&input).copied(),
            fit_mb,
            captions: captions.clone(),
            input,
        })
        .collect();
    add(app, jobs);
    let jobs = state.queue.lock().unwrap().jobs.clone();
    Ok(jobs)
}

/// Puts jobs at the end of the queue and sees to it that it runs.
fn add<R: Runtime>(app: &AppHandle<R>, jobs: Vec<saved::SavedJob>) {
    let start = {
        let state = app.state::<AppState>();
        let mut q = state.queue.lock().unwrap();
        if !q.worker_running {
            q.batch += 1;
            q.tally = Default::default();
        }
        let batch = q.batch;
        q.jobs.extend(jobs.into_iter().map(|j| Job::new(j, batch)));
        !std::mem::replace(&mut q.worker_running, true)
    };
    finish::stop(app); // new work
    if start {
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move { worker(app2).await });
    }
    emit_queue(app);
}

/// Jobs left from the last time. They wait until the user starts them.
pub fn bring_back<R: Runtime>(app: &AppHandle<R>, jobs: Vec<saved::SavedJob>) {
    if jobs.is_empty() {
        return emit_queue(app);
    }
    app.state::<AppState>().hold.park();
    add(app, jobs);
}

/// Marks the waiting jobs whose source is `missing`. Returns whether the queue is
/// still waiting to be started.
pub fn mark_missing<R: Runtime>(app: &AppHandle<R>, missing: &HashSet<&str>) -> bool {
    let state = app.state::<AppState>();
    let mut changed = false;
    for j in state.queue.lock().unwrap().jobs.iter_mut().filter(|j| j.status == Status::Queued) {
        let now = missing.contains(j.id.as_str());
        changed |= std::mem::replace(&mut j.missing, now) != now;
    }
    if changed {
        emit_queue(app);
    }
    state.hold.reason() == Some(hold::Reason::Restored)
}

/// Starts the jobs left from the last time.
pub fn start_restored<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.samples.lock().unwrap().is_busy() {
        return Err("wait for the test encode to finish first".into());
    }
    if state.hold.unpark() {
        hold::announce(app);
    }
    Ok(())
}

/// The app is closing. The running encode ends and its file goes, but the job
/// stays in the saved queue like those still waiting.
pub fn shut_down<R: Runtime>(app: &AppHandle<R>) {
    let state = app.state::<AppState>();
    let mut q = state.queue.lock().unwrap();
    q.closing = true;
    if let Some((_, notify)) = &q.active {
        notify.notify_one();
    }
}

/// Ends the app after `limit` even if a driver, a library or the window hangs, so
/// that it can always be closed. The queue is saved by then, and an unfinished
/// file is cleaned up at the next start.
pub fn close_for_sure<R: Runtime>(app: AppHandle<R>, limit: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        if let Ok(q) = app.state::<AppState>().queue.try_lock() {
            if let Some(encoder) = &q.encoder {
                encoder.end();
            }
        }
        #[cfg(unix)]
        unsafe {
            libc::_exit(0) // `exit` runs clean-up code that may be what hangs
        }
        #[cfg(not(unix))]
        std::process::exit(0);
    });
}

/// Waits a moment for the encoder to end after `shut_down`.
pub fn wait_for_encoder<R: Runtime>(app: &AppHandle<R>) {
    let since = Instant::now();
    while app.state::<AppState>().queue.lock().unwrap().active.is_some() && since.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn cancel<R: Runtime>(app: &AppHandle<R>, id: Option<&str>) {
    let state = app.state::<AppState>();
    {
        let mut q = state.queue.lock().unwrap();
        let mut cancelled = 0;
        for j in q.jobs.iter_mut() {
            if j.status == Status::Queued && id.map_or(true, |id| j.id == id) {
                j.status = Status::Cancelled;
                cancelled += 1;
            }
        }
        q.tally.cancelled += cancelled;
        if let Some((active_id, notify)) = &q.active {
            if id.map_or(true, |id| id == active_id) {
                // notify_one stores a permit, so the signal is never lost.
                notify.notify_one();
            }
        }
    }
    state.hold.poke();
    emit_queue(app);
}

pub fn remove<R: Runtime>(app: &AppHandle<R>, id: &str) {
    let state = app.state::<AppState>();
    {
        let mut q = state.queue.lock().unwrap();
        q.tally.cancelled += q.jobs.iter().filter(|j| j.id == id && j.status == Status::Queued).count();
        q.jobs.retain(|j| j.id != id || matches!(j.status, Status::Running));
        q.forget_logs();
    }
    state.hold.poke();
    emit_queue(app);
}

/// Moves a waiting job past the nearest waiting job above or below it, or all the
/// way to the front or back of the waiting jobs. Other jobs keep their places.
fn move_queued(jobs: &mut [Job], id: &str, up: bool, to_end: bool) {
    let mut waiting: Vec<usize> = (0..jobs.len()).filter(|&i| jobs[i].status == Status::Queued).collect();
    if up {
        waiting.reverse();
    }
    let Some(at) = waiting.iter().position(|&i| jobs[i].id == id) else { return };
    let steps = if to_end { waiting.len() } else { 1 };
    for pair in waiting[at..].windows(2).take(steps) {
        jobs.swap(pair[0], pair[1]);
    }
}

pub fn move_job<R: Runtime>(app: &AppHandle<R>, id: &str, up: bool, to_end: bool) {
    let state = app.state::<AppState>();
    move_queued(&mut state.queue.lock().unwrap().jobs, id, up, to_end);
    emit_queue(app);
}

pub fn clear_finished<R: Runtime>(app: &AppHandle<R>) {
    let state = app.state::<AppState>();
    {
        let mut q = state.queue.lock().unwrap();
        q.jobs.retain(|j| matches!(j.status, Status::Queued | Status::Running));
        q.forget_logs();
    }
    emit_queue(app);
}

/// Waits until the next encode may start, or until none is left to start.
async fn wait_for_go<R: Runtime>(app: &AppHandle<R>) {
    let state = app.state::<AppState>();
    let mut hold = state.hold.subscribe();
    hold::refresh(app).await;
    while hold.borrow_and_update().reason().is_some() {
        if !state.queue.lock().unwrap().jobs.iter().any(|j| j.status == Status::Queued) {
            return;
        }
        if hold.changed().await.is_err() {
            return;
        }
    }
}

async fn worker<R: Runtime>(app: AppHandle<R>) {
    // Cancelling the last job was the user's doing: no need to call them back.
    let mut attention = false;
    loop {
        wait_for_go(&app).await;
        let mut pause_ended = false;
        let mut tally = None;
        let next = {
            let state = app.state::<AppState>();
            let mut q = state.queue.lock().unwrap();
            if q.closing {
                return;
            }
            match q.jobs.iter_mut().find(|j| j.status == Status::Queued) {
                Some(_) if state.hold.reason().is_some() => continue,
                Some(j) => {
                    j.status = Status::Running;
                    j.missing = false;
                    let job = j.clone();
                    let notify = Arc::new(Notify::new());
                    q.active = Some((job.id.clone(), notify.clone()));
                    Some((job, notify))
                }
                None => {
                    q.worker_running = false;
                    q.active = None;
                    tally = Some(std::mem::take(&mut q.tally));
                    pause_ended = state.hold.end_of_run();
                    None
                }
            }
        };
        let Some((job, cancel)) = next else {
            if attention {
                request_attention(&app);
            }
            if pause_ended {
                hold::announce(&app);
            }
            emit_queue(&app);
            if let Some(t) = tally {
                finish::queue_ended(&app, &t);
            }
            return;
        };
        emit_queue(&app);

        let outcome = run_job(&app, &job, cancel).await;
        let input_size = file_size(&job.input);
        let failure = match &outcome {
            Outcome::Failed(detail) => Some(why(&app, &job.id, detail).await),
            _ => None,
        };
        let done = matches!(outcome, Outcome::Done);
        attention = !matches!(outcome, Outcome::Cancelled);

        {
            let state = app.state::<AppState>();
            let mut q = state.queue.lock().unwrap();
            q.active = None;
            q.encoder = None;
            let output = q.jobs.iter().find(|j| j.id == job.id).and_then(|j| j.output.clone());
            if let Some(out) = output.map(PathBuf::from) {
                q.partials.retain(|p| p.path != out);
                if done {
                    q.outputs.0.insert(Outputs::key(&out), watch::sig(&out));
                } else {
                    // The file was deleted, so its name is free for others.
                    q.outputs.0.remove(&Outputs::key(&out));
                }
            }
            let closing = q.closing;
            match &outcome {
                Outcome::Done => {
                    // One that is larger than asked for or lacks its captions needs the user's attention.
                    let over = q.jobs.iter().any(|j| j.id == job.id && (j.over || j.caption_failed));
                    q.tally.failed += usize::from(over);
                    q.tally.done += 1;
                    let output = q.jobs.iter().find(|j| j.id == job.id).and_then(|j| j.output.clone());
                    q.tally.folder = output.and_then(|o| Some(Path::new(&o).parent()?.to_path_buf()));
                }
                Outcome::Failed(_) => q.tally.failed += 1,
                Outcome::Cancelled => q.tally.cancelled += 1,
            }
            if let Some(j) = q.jobs.iter_mut().find(|j| j.id == job.id) {
                j.paused = false;
                match outcome {
                    Outcome::Done => {
                        j.status = Status::Done;
                        j.progress = 100.0;
                        j.eta_secs = Some(0);
                        j.input_size = input_size;
                        j.output_size = j.output.as_deref().and_then(file_size);
                    }
                    Outcome::Cancelled if closing => j.status = Status::Queued,
                    Outcome::Cancelled => j.status = Status::Cancelled,
                    Outcome::Failed(detail) => {
                        j.status = Status::Failed;
                        j.error = failure;
                        j.detail = Some(detail);
                    }
                }
            }
        }
        emit_queue(&app);
    }
}

/// The reason for a failed job in plain words.
async fn why<R: Runtime>(app: &AppHandle<R>, id: &str, detail: &str) -> String {
    let (job, log) = {
        let state = app.state::<AppState>();
        let q = state.queue.lock().unwrap();
        (q.jobs.iter().find(|j| j.id == id).cloned(), q.log(id))
    };
    // Without a log HandBrakeCLI did not even start, and the message says why.
    let (Some(job), Some(log)) = (job, log) else { return detail.into() };
    let look = move || {
        let out = PathBuf::from(job.output.unwrap_or_default());
        failure::explain(&log, &job.input, &out, job.encoder.as_deref().unwrap_or_default())
    };
    tauri::async_runtime::spawn_blocking(look).await.unwrap_or_else(|_| detail.into())
}

fn file_size(path: &str) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.len())
}

pub enum Outcome {
    Done,
    Cancelled,
    Failed(String),
}

/// `<dir>/<stem><suffix>.<ext>`, adding " (n)" until the path is free and not the input.
pub fn output_path(input: &str, out_dir: Option<&str>, suffix: &str, ext: &str) -> PathBuf {
    let inp = Path::new(input);
    let dir = out_dir
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| inp.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    let stem = inp.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "output".into());
    let mut n = 0;
    loop {
        let name = if n == 0 {
            format!("{stem}{suffix}.{ext}")
        } else {
            format!("{stem}{suffix} ({n}).{ext}")
        };
        let p = dir.join(name);
        if !p.exists() && p != inp {
            return p;
        }
        n += 1;
    }
}

async fn run_job<R: Runtime>(app: &AppHandle<R>, job: &Job, cancel: Arc<Notify>) -> Outcome {
    match run_job_inner(app, job, cancel).await {
        Ok(o) => o,
        Err(e) => Outcome::Failed(e),
    }
}

async fn run_job_inner<R: Runtime>(app: &AppHandle<R>, job: &Job, cancel: Arc<Notify>) -> Result<Outcome, String> {
    let state = app.state::<AppState>();
    let cli_path = cli::require_cli()?;
    if !Path::new(&job.input).exists() {
        return Err("The source file is no longer there. Is its drive connected?".into());
    }
    let cfg = state.config.lock().unwrap().clone();
    if let Some(dir) = cfg.output_dir.as_deref().filter(|d| !d.is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| failure::no_folder(&e))?;
    }
    let mut how = How { cfg: &cfg, preset: &job.preset, advanced: job.advanced.as_deref(), edit: &job.edit, software: false };
    let extension = how.extension()?;
    let limit = match job.fit_mb {
        Some(mb) => Some(((mb * fit::MB) as u64, cli::scan(&cli_path, &job.input).await?)),
        None => None,
    };
    let check_plan = |plan: &Option<fit::Plan>| match plan {
        Some(p) if p.verdict == fit::Verdict::Impossible => {
            let mb = |bytes: f64| (bytes / fit::MB * 10.0).ceil() / 10.0;
            let most = job.fit_mb.unwrap_or_default();
            Err(format!("too long to fit under {most} MB: at least {} MB needed", mb(p.least as f64)))
        }
        _ => Ok(()),
    };
    let mut track = None;
    if let Some(settings) = &job.captions {
        // They can take a while, so what cannot be encoded is found out before.
        let first = limit.as_ref().map(|(target, media)| (*target, fit::Try::First, media));
        check_plan(&how.args(&state, &job.input, Path::new("out"), first).await?.1)?;
        match subtitles::make(app, &job.id, &job.input, settings, how.advanced, how.edit, &cli_path, &cancel).await {
            Step::Ready(t) => track = Some(t),
            Step::Without(why) => note_captions(app, &job.id, why, false),
            Step::Failed(why) => note_captions(app, &job.id, why, true),
            Step::Cancelled => return Ok(Outcome::Cancelled),
        }
    }
    let beside = track.as_ref().is_some_and(|t| t.beside(extension));
    let room = track.as_ref().filter(|_| !beside).map_or(0, |t| t.room());
    let out = output_path(&job.input, cfg.output_dir.as_deref(), &cfg.suffix, extension);
    let mut attempt = fit::Try::First;
    let outcome = loop {
        let limit = limit.as_ref().map(|(target, media)| (*target, attempt, media));
        let within = limit.map(|(target, attempt, media)| (target.saturating_sub(room), attempt, media));
        let (mut args, plan) = how.args(&state, &job.input, &out, within).await?;
        check_plan(&plan)?;
        if let Some(t) = track.as_ref().filter(|_| !beside) {
            t.apply(&mut args)?;
        }
        let outcome = run_once(app, job, &cancel, &cli_path, &args, &out).await?;
        // In Simple Mode the video matters, not the encoder: the processor takes over
        // from a graphics card that cannot do it, unless something else is wrong.
        let hw = args.iter().skip_while(|a| *a != "-e").nth(1).is_some_and(|e| hardware::is_hardware_encoder(e));
        let room = || crate::space::free_bytes(out.parent().unwrap_or(&out)).is_some_and(|b| b > 500_000_000);
        if matches!(outcome, Outcome::Failed(_)) && hw && job.advanced.is_none() && !how.software && room() {
            how.software = true;
            attempt = fit::Try::First;
            continue;
        }
        let (Outcome::Done, Some((target, _, media)), Some(plan)) = (&outcome, limit, plan) else {
            break outcome;
        };
        let size = std::fs::metadata(&out).map_err(|e| e.to_string())?.len();
        match fit::next(&plan, attempt, target, size, media, &job.edit) {
            // The file is the one just written, so it can make way for the next.
            Some(next) => {
                let _ = std::fs::remove_file(&out);
                attempt = next;
            }
            None => {
                if let Some(j) = state.queue.lock().unwrap().jobs.iter_mut().find(|j| j.id == job.id) {
                    j.over = size > target;
                }
                break outcome;
            }
        }
    };
    if let (Outcome::Done, true, Some(t)) = (&outcome, beside, &track) {
        match t.save_next_to(&out) {
            Ok(_) => note_captions(app, &job.id, "in a file next to the video".into(), false),
            Err(e) => note_captions(app, &job.id, e, true),
        }
    }
    Ok(outcome)
}

/// Says what became of the captions of a job. Its log gets a failure, too.
fn note_captions<R: Runtime>(app: &AppHandle<R>, id: &str, note: String, failed: bool) {
    let state = app.state::<AppState>();
    let mut q = state.queue.lock().unwrap();
    if failed {
        q.logs.entry(id.into()).or_default().lock().unwrap().push(&format!("Captions: {note}"));
    }
    if let Some(j) = q.jobs.iter_mut().find(|j| j.id == id) {
        (j.caption_note, j.caption_failed) = (Some(note), failed);
    }
}

/// Everything besides the files that decides how HandBrakeCLI is called.
pub struct How<'a> {
    pub cfg: &'a crate::config::Config,
    /// Simple preset id, used without `advanced`.
    pub preset: &'a str,
    pub advanced: Option<&'a AdvancedSettings>,
    pub edit: &'a SourceEdit,
    /// Leave the graphics card out, because it failed. Simple Mode only.
    pub software: bool,
}

impl How<'_> {
    pub fn extension(&self) -> Result<&'static str, String> {
        match self.advanced {
            Some(s) => Ok(s.extension()),
            None => Ok(presets::find(self.preset).ok_or_else(|| format!("unknown preset '{}'", self.preset))?.container),
        }
    }

    fn extra_flags(&self) -> &str {
        self.advanced.map_or("", |s| s.extra_flags.as_str())
    }

    /// The complete arguments for HandBrakeCLI.
    pub async fn args(
        &self,
        state: &AppState,
        input: &str,
        out: &Path,
        limit: Option<(u64, fit::Try, &cli::MediaInfo)>,
    ) -> Result<(Vec<String>, Option<fit::Plan>), String> {
        let (mut args, plan) = self.untrimmed_args(state, input, out, limit).await?;
        self.edit.apply(&mut args, self.extra_flags())?;
        Ok((args, plan))
    }

    /// The arguments for HandBrakeCLI, without the trim and crop. With a limit, the result is to have at most
    /// that many bytes, and the plan for it comes back as well.
    pub async fn untrimmed_args(
        &self,
        state: &AppState,
        input: &str,
        out: &Path,
        limit: Option<(u64, fit::Try, &cli::MediaInfo)>,
    ) -> Result<(Vec<String>, Option<fit::Plan>), String> {
        let out = out.to_string_lossy();
        let mut args = match self.advanced {
            Some(s) => crate::advanced::build_args(s, input, &out)?,
            None => {
                let mut choice = state.encoder_choice(self.cfg).await?;
                if self.software {
                    choice = presets::EncoderChoice::new("x265", "x264", None, choice.available);
                }
                presets::build_args(self.preset, input, &out, &choice)?
            }
        };
        let plan = match limit {
            Some((target, attempt, media)) => {
                Some(fit::apply(&mut args, target, attempt, media, self.edit, self.extra_flags())?)
            }
            None => None,
        };
        Ok((args, plan))
    }
}

/// One run of HandBrakeCLI for a job.
async fn run_once<R: Runtime>(
    app: &AppHandle<R>,
    job: &Job,
    cancel: &Notify,
    cli_path: &Path,
    args: &[String],
    out: &Path,
) -> Result<Outcome, String> {
    let state = app.state::<AppState>();
    let out_str = out.to_string_lossy().into_owned();
    let encoder = args.iter().position(|a| a == "-e").and_then(|i| args.get(i + 1)).cloned();

    {
        let mut q = state.queue.lock().unwrap();
        // Recorded before the file exists, so the watch folder never sees it as new.
        q.outputs.0.insert(Outputs::key(out), None);
        q.partials.retain(|p| p.path != out);
        q.partials.push(saved::Partial { path: out.to_path_buf(), mark: None });
        if let Some(j) = q.jobs.iter_mut().find(|j| j.id == job.id) {
            j.output = Some(out_str);
            j.encoder = encoder;
            (j.progress, j.pass_progress, j.last_pass) = (0.0, 0.0, false);
        }
    }
    emit_queue(app);

    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut paused = false;
    let mut marked = false;
    // A second try goes on in the same log.
    let log = state.queue.lock().unwrap().logs.entry(job.id.clone()).or_default().clone();
    {
        let mut l = log.lock().unwrap();
        l.push(&args.iter().map(|a| crate::advanced::shell_quote(a)).collect::<Vec<_>>().join(" "));
        l.push("");
    }
    let on_start = |pid: Option<u32>| {
        state.queue.lock().unwrap().encoder = pid.and_then(process::identify);
        saved::save(app);
    };
    run_encode(cli_path, args, out, &job.id, cancel, &log, Some(state.hold.subscribe()), on_start, |p| {
        // The file is there now, so it can be told from any other.
        if !marked && p.phase == "encoding" {
            if let Some(mark) = saved::FileMark::of(out) {
                marked = true;
                let mut q = state.queue.lock().unwrap();
                if let Some(p) = q.partials.iter_mut().find(|p| p.path == out) {
                    p.mark = Some(mark);
                }
                // Asked again: a script that starts HandBrakeCLI has turned into it by now.
                q.encoder = q.encoder.as_ref().and_then(|e| process::identify(e.pid));
                drop(q);
                saved::save(app);
            }
        }
        let was_paused = std::mem::replace(&mut paused, p.phase == "paused");
        if p.progress >= 100.0 || paused != was_paused || last_emit.elapsed() >= Duration::from_millis(200) {
            last_emit = Instant::now();
            show_progress(app, p);
        }
    })
    .await
}

/// Passes progress on to the job, the window and the page.
pub fn show_progress<R: Runtime>(app: &AppHandle<R>, p: &Progress) {
    update_job_progress(app, p);
    show_window_progress(app);
    let _ = app.emit(EVT_PROGRESS, &Progress { progress: p.overall(), ..p.clone() });
}

/// Runs one HandBrakeCLI encode to completion, reporting progress under `id`.
/// Cancelling kills it; the output file only stays if the encode succeeded.
/// With a `hold`, the encode pauses for as long as there is a reason to.
/// `on_start` gets the number of the process; what it writes goes to `log`.
#[allow(clippy::too_many_arguments)]
pub async fn run_encode(
    cli_path: &Path,
    args: &[String],
    out: &Path,
    id: &str,
    cancel: &Notify,
    log: &SharedLog,
    mut hold: Option<tokio::sync::watch::Receiver<hold::Hold>>,
    on_start: impl FnOnce(Option<u32>),
    mut on_progress: impl FnMut(&Progress),
) -> Result<Outcome, String> {
    let mut cmd = cli::command(cli_path);
    if hold.is_some() && !hold::PAUSES_ANY_TIME {
        cmd.stdin(Stdio::piped()); // takes the pause command
    }
    let mut child = cmd
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("failed to start HandBrakeCLI: {e}"))?;
    #[cfg(target_os = "linux")]
    if let Some(pid) = child.id() {
        // The window stays quick while every core encodes; nothing is lost otherwise.
        unsafe { libc::setpriority(libc::PRIO_PROCESS as _, pid, 10) };
    }
    on_start(child.id());

    // Drain stderr concurrently (keeps the pipe from filling).
    let stderr = child.stderr.take().ok_or("no stderr")?;
    let log2 = log.clone();
    let stderr_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            log2.lock().unwrap().push(&l);
        }
    });

    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut parser = JsonBlockParser::new();
    let mut work_error: Option<i64> = None;
    let mut last: Option<Progress> = None;
    let mut paused = false;

    let cancelled = loop {
        let wanted = hold.as_mut().is_some_and(|h| h.borrow_and_update().reason().is_some());
        let possible = paused || hold::PAUSES_ANY_TIME || last.as_ref().is_some_and(can_pause);
        if wanted != paused && possible && hold::set_encode_paused(&mut child, wanted).await.is_ok() {
            paused = wanted;
            if let Some(p) = &last {
                let phase = if paused { "paused".into() } else { p.phase.clone() };
                on_progress(&Progress { phase, ..p.clone() });
            }
        }
        let hold_changed = async {
            match &mut hold {
                Some(h) => {
                    if h.changed().await.is_err() {
                        std::future::pending().await
                    }
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = cancel.notified() => break true,
            _ = hold_changed => {}
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    for block in parser.push_line(&l) {
                        if block.label != "Progress" { continue; }
                        let v = &block.value;
                        match v["State"].as_str().unwrap_or("") {
                            "WORKDONE" => work_error = v["WorkDone"]["Error"].as_i64(),
                            state_name => {
                                if let Some(p) = progress_from(id, state_name, v) {
                                    // Reports may still be on their way after a pause.
                                    if !paused {
                                        on_progress(&p);
                                    }
                                    last = Some(p);
                                }
                            }
                        }
                    }
                }
                _ => break false,
            }
        }
    };

    let status = if cancelled {
        None
    } else {
        tokio::select! {
            _ = cancel.notified() => None,
            s = child.wait() => Some(s.map_err(|e| e.to_string())?),
        }
    };

    let Some(status) = status else {
        let _ = child.kill().await; // SIGKILL + reap
        stderr_task.abort();
        let _ = std::fs::remove_file(out);
        return Ok(Outcome::Cancelled);
    };

    let _ = stderr_task.await;
    if status.success() && work_error.unwrap_or(0) == 0 && out.exists() {
        return Ok(Outcome::Done);
    }
    let _ = std::fs::remove_file(out);
    let text = log.lock().unwrap().text();
    let tail: Vec<&str> = text.lines().skip(text.lines().count().saturating_sub(40)).collect();
    let interesting: Vec<&&str> = tail
        .iter()
        .filter(|l| {
            let l = l.to_lowercase();
            l.contains("error") || l.contains("fail") || l.contains("invalid")
        })
        .collect();
    let detail = if interesting.is_empty() {
        tail.iter().rev().take(3).rev().copied().collect::<Vec<_>>().join(" | ")
    } else {
        interesting.iter().rev().take(3).rev().map(|s| **s).collect::<Vec<_>>().join(" | ")
    };
    Ok(Outcome::Failed(format!(
        "HandBrakeCLI exited with {status} (work error {}): {detail}",
        work_error.unwrap_or(-1)
    )))
}

/// Whether HandBrakeCLI takes a pause at this point: once the encode is under way
/// and not about to end (see `hold::PAUSES_ANY_TIME`).
fn can_pause(p: &Progress) -> bool {
    p.phase == "encoding" && p.progress > 0.0 && p.eta_secs.is_some_and(|s| s >= 3)
}

fn progress_from(id: &str, state: &str, v: &serde_json::Value) -> Option<Progress> {
    let (phase, w) = match state {
        "WORKING" => ("encoding", &v["Working"]),
        "MUXING" => ("muxing", &v["Muxing"]),
        "SCANNING" => ("scanning", &v["Scanning"]),
        _ => return None,
    };
    let eta = w["ETASeconds"].as_i64().filter(|s| *s > 0).map(|s| s as u64).or_else(|| {
        let (h, m, s) = (w["Hours"].as_i64()?, w["Minutes"].as_i64()?, w["Seconds"].as_i64()?);
        (h >= 0 && m >= 0 && s >= 0).then(|| (h * 3600 + m * 60 + s) as u64)
    });
    Some(Progress {
        id: id.to_string(),
        phase: phase.to_string(),
        progress: (w["Progress"].as_f64().unwrap_or(0.0) * 100.0).clamp(0.0, 100.0),
        fps: w["Rate"].as_f64().unwrap_or(0.0),
        avg_fps: w["RateAvg"].as_f64().unwrap_or(0.0),
        eta_secs: eta,
        pass: w["Pass"].as_u64().unwrap_or(1),
        pass_count: w["PassCount"].as_u64().unwrap_or(1),
    })
}

fn update_job_progress<R: Runtime>(app: &AppHandle<R>, p: &Progress) {
    let state = app.state::<AppState>();
    let mut q = state.queue.lock().unwrap();
    if let Some(j) = q.jobs.iter_mut().find(|j| j.id == p.id) {
        j.paused = p.phase == "paused";
        if p.phase == "encoding" {
            j.progress = p.overall();
            j.pass_progress = p.progress;
            j.fps = p.fps;
            j.avg_fps = p.avg_fps;
            j.eta_secs = p.eta_secs;
            j.last_pass = p.pass == p.pass_count;
        }
    }
}

pub type SharedQueue = Mutex<Queue>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_parses_working_block() {
        let v = serde_json::json!({"State":"WORKING","Working":{"Progress":0.5,"Rate":120.5,"RateAvg":110.0,"ETASeconds":42,"Pass":1,"PassCount":1}});
        let p = progress_from("a", "WORKING", &v).unwrap();
        assert_eq!(p.progress, 50.0);
        assert_eq!(p.fps, 120.5);
        assert_eq!(p.eta_secs, Some(42));
    }

    #[test]
    fn pausing_waits_for_the_encode_and_leaves_its_end_alone() {
        let p = |state: &str, progress: f64, eta: i64| {
            let w = serde_json::json!({"Progress": progress, "ETASeconds": eta});
            can_pause(&progress_from("a", state, &serde_json::json!({"Working": w, "Muxing": w, "Scanning": w})).unwrap())
        };
        assert!(p("WORKING", 0.2, 60));
        assert!(!p("SCANNING", 0.2, 60) && !p("MUXING", 0.2, 60));
        assert!(!p("WORKING", 0.0, 60) && !p("WORKING", 0.2, 0) && !p("WORKING", 0.99, 2));
    }

    #[test]
    fn progress_eta_falls_back_to_hms_and_hides_negative() {
        let v = serde_json::json!({"Working":{"Progress":0.1,"ETASeconds":0,"Hours":0,"Minutes":1,"Seconds":5}});
        assert_eq!(progress_from("a", "WORKING", &v).unwrap().eta_secs, Some(65));
        let v = serde_json::json!({"Working":{"Progress":0.1,"ETASeconds":0,"Hours":-1,"Minutes":-1,"Seconds":-1}});
        assert_eq!(progress_from("a", "WORKING", &v).unwrap().eta_secs, None);
    }

    fn job(id: &str, status: Status) -> Job {
        let saved = saved::SavedJob {
            id: id.into(),
            input: id.into(),
            preset: "balanced".into(),
            advanced: None,
            edit: SourceEdit::default(),
            duration_secs: None,
            fit_mb: None,
            captions: None,
        };
        Job { status, ..Job::new(saved, 1) }
    }

    #[test]
    fn batch_progress_covers_the_current_run_only() {
        let mut jobs = vec![job("a", Status::Done), job("b", Status::Running), job("c", Status::Queued), job("d", Status::Cancelled)];
        jobs[1].progress = 50.0;
        let mut old = job("old", Status::Done);
        old.batch = 0;
        jobs.insert(0, old);
        assert_eq!(batch_progress(&jobs, 1), Some((50, 1, 3)));
        jobs[3].status = Status::Failed;
        assert_eq!(batch_progress(&jobs, 1), Some((83, 2, 3)));
        jobs[2].status = Status::Done;
        assert_eq!(batch_progress(&jobs, 1), None);
        assert_eq!(batch_progress(&[], 1), None);
    }

    #[test]
    fn moving_waiting_jobs_skips_and_never_moves_the_others() {
        let start = || {
            vec![
                job("done", Status::Done),
                job("run", Status::Running),
                job("a", Status::Queued),
                job("x", Status::Cancelled),
                job("b", Status::Queued),
                job("c", Status::Queued),
            ]
        };
        let moved = |id: &str, up: bool, to_end: bool| {
            let mut jobs = start();
            move_queued(&mut jobs, id, up, to_end);
            jobs.iter().map(|j| j.id.clone()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(moved("b", true, false), "done run b x a c");
        assert_eq!(moved("c", true, true), "done run c x a b");
        assert_eq!(moved("a", false, false), "done run b x a c");
        assert_eq!(moved("a", false, true), "done run b x c a");
        // Already at the edge, not waiting, or unknown: nothing changes.
        for (id, up) in [("a", true), ("c", false), ("run", false), ("done", false), ("nope", true)] {
            assert_eq!(moved(id, up, true), "done run a x b c", "{id}");
        }
    }

    #[test]
    fn outputs_are_recognised_through_links_and_after_a_move() {
        let dir = std::env::temp_dir().join(format!("hbgui-outputs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("real")).unwrap();
        let out = dir.join("real").join("a.mp4");
        std::fs::write(&out, b"encoded").unwrap();
        let sig = watch::sig(&out).unwrap();
        let other = watch::Sig { size: 1, modified: None };
        let mut o = Outputs::default();
        o.0.insert(Outputs::key(&out), None);
        assert!(o.contains(&out, &other));
        assert!(!o.contains(&dir.join("a.mp4"), &sig), "only complete outputs match by signature");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
            assert!(o.contains(&dir.join("link").join("a.mp4"), &other));
        }
        o.0.insert(Outputs::key(&out), Some(sig));
        assert!(o.contains(&dir.join("renamed.mp4"), &sig));
        assert!(!o.contains(&dir.join("renamed.mp4"), &other));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn output_path_avoids_collisions() {
        let dir = std::env::temp_dir().join(format!("hbgui-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("clip.mov");
        std::fs::write(&input, b"x").unwrap();
        let a = output_path(input.to_str().unwrap(), None, "_hb", "mp4");
        assert_eq!(a, dir.join("clip_hb.mp4"));
        std::fs::write(&a, b"x").unwrap();
        let b = output_path(input.to_str().unwrap(), None, "_hb", "mp4");
        assert_eq!(b, dir.join("clip_hb (1).mp4"));
        // Empty suffix + same extension must never overwrite the source.
        let src = dir.join("v.mp4");
        std::fs::write(&src, b"x").unwrap();
        assert_eq!(output_path(src.to_str().unwrap(), None, "", "mp4"), dir.join("v (1).mp4"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
