//! Test encodes: a short clip from the middle of a source, encoded with the
//! current settings, to judge quality and project the size and time of the full
//! encode. Clips live in a private temp folder that is removed on exit.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::sync::Notify;

use crate::{
    advanced::AdvancedSettings,
    cli,
    edit::{self, SourceEdit},
    failure, finish, fit, frame, hold,
    queue::{self, How, Outcome},
    watch, AppState,
};

pub const EVT_TEST: &str = "test-progress";
const CLIP_SECS: f64 = 30.0;

/// A finished test clip and where it comes from.
#[derive(Debug, Clone)]
pub struct Clip {
    pub path: PathBuf,
    pub input: String,
    /// Where in the source it begins, in seconds.
    pub start: f64,
    pub picture: frame::Picture,
}

#[derive(Default)]
pub struct Samples {
    active: Option<Arc<Notify>>,
    dir: Option<PathBuf>,
    clips: HashMap<String, Clip>,
}

impl Samples {
    pub fn is_busy(&self) -> bool {
        self.active.is_some()
    }

    pub fn clip(&self, id: &str) -> Option<PathBuf> {
        self.clips.get(id).map(|c| c.path.clone())
    }

    pub fn get(&self, id: &str) -> Option<Clip> {
        self.clips.get(id).filter(|c| c.path.exists()).cloned()
    }
}

pub type SharedSamples = Mutex<Samples>;

#[derive(Debug, Clone, Serialize)]
pub struct TestProgress {
    pub path: String,
    pub progress: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TestResult {
    pub id: String,
    /// What was tested, e.g. "x265 · q 22 · slow".
    pub label: String,
    pub clip_secs: f64,
    pub clip_size: u64,
    /// Projections for the whole source.
    pub est_size: u64,
    pub est_secs: Option<f64>,
}

/// `(start, length)` in seconds of the clip taken from the middle of what is encoded.
fn clip_window(duration: f64) -> (f64, f64) {
    let len = CLIP_SECS.min(duration);
    (((duration - len) / 2.0).floor(), len)
}

/// The edit of the source, narrowed down to the test clip. Parts no longer than
/// a clip are encoded whole.
fn clip_edit(edit: &SourceEdit, duration: f64) -> SourceEdit {
    let (from, total) = edit.range(duration);
    let (start, len) = clip_window(total);
    if len >= total {
        return edit.clone();
    }
    SourceEdit { start: Some(from + start), end: Some(from + start + len), ..edit.clone() }
}

fn describe(args: &[String], edit: &SourceEdit) -> String {
    let after = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1));
    let mut parts: Vec<String> = Vec::new();
    parts.extend(after("-e").cloned());
    parts.extend(after("-q").map(|q| format!("q {q}")));
    parts.extend(after("-b").map(|b| format!("{b} kbps")));
    parts.extend(after("--encoder-preset").cloned());
    parts.extend(edit.crop.map(|_| "cropped".into()));
    parts.extend(edit.is_trimmed().then(|| "trimmed".into()));
    parts.join(" · ")
}

fn project_size(clip_size: u64, clip_secs: f64, duration: f64) -> u64 {
    (clip_size as f64 / clip_secs * duration).round() as u64
}

/// Encodes a test clip of `input`. None when it was cancelled.
pub async fn run<R: Runtime>(
    app: &AppHandle<R>,
    input: String,
    duration: f64,
    preset: String,
    settings: Option<AdvancedSettings>,
    edit: SourceEdit,
) -> Result<Option<TestResult>, String> {
    edit.validate()?;
    if !(duration.is_finite() && duration > 0.0) {
        return Err("the length of this source is unknown, so it cannot be tested".into());
    }
    let (cancel, dir) = begin(app)?;
    let id = uuid::Uuid::new_v4().to_string();
    let result = encode(app, &id, &dir, &input, duration, &preset, settings, &edit, &cancel).await;
    end(app);
    result
}

/// Keeps the queue from starting until `end`, and gives what cancels the test and the
/// folder for its clips.
pub fn begin<R: Runtime>(app: &AppHandle<R>) -> Result<(Arc<Notify>, PathBuf), String> {
    let state = app.state::<AppState>();
    // A queue left from the last time does nothing until it is started.
    if state.queue.lock().unwrap().is_busy() && state.hold.reason() != Some(hold::Reason::Restored) {
        return Err("wait for the queue to finish before running a test encode".into());
    }
    let cancel = Arc::new(Notify::new());
    let mut s = state.samples.lock().unwrap();
    if s.active.is_some() {
        return Err("a test encode is already running".into());
    }
    s.active = Some(cancel.clone());
    finish::stop(app);
    let name = || format!("{}tests-{}", watch::TEMP_PREFIX, uuid::Uuid::new_v4());
    let dir = s.dir.get_or_insert_with(|| std::env::temp_dir().join(name())).clone();
    Ok((cancel, dir))
}

pub fn end<R: Runtime>(app: &AppHandle<R>) {
    app.state::<AppState>().samples.lock().unwrap().active = None;
}

#[allow(clippy::too_many_arguments)]
async fn encode<R: Runtime>(
    app: &AppHandle<R>,
    id: &str,
    dir: &Path,
    input: &str,
    duration: f64,
    preset: &str,
    settings: Option<AdvancedSettings>,
    edit: &SourceEdit,
    cancel: &Notify,
) -> Result<Option<TestResult>, String> {
    let state = app.state::<AppState>();
    let cli_path = cli::require_cli()?;
    let cfg = state.config.lock().unwrap().clone();
    std::fs::create_dir_all(dir).map_err(|e| format!("test folder {}: {e}", dir.display()))?;

    let how = How { cfg: &cfg, preset, advanced: settings.as_ref(), edit, software: false };
    if let Some(s) = &settings {
        edit::check_no_range_flags(&s.extra_flags, "a test encode")?;
    }
    let out = queue::output_path(input, Some(&dir.to_string_lossy()), "_test", how.extension()?);
    // The bitrate for a size limit belongs to the whole length, not to the clip.
    let media = match cfg.fit_mb {
        Some(mb) => Some(((mb * fit::MB) as u64, cli::scan(&cli_path, input).await?)),
        None => None,
    };
    let limit = media.as_ref().map(|(target, m)| (*target, fit::Try::First, m));
    let (mut args, _) = how.untrimmed_args(&state, input, &out, limit).await?;
    let part = clip_edit(edit, duration);
    part.apply(&mut args, "")?;

    // Time only the encoding itself: scanning takes as long for a clip as for the whole source.
    let mut encoding_since: Option<Instant> = None;
    let log = failure::SharedLog::default();
    let outcome = queue::run_encode(&cli_path, &args, &out, id, cancel, &log, None, |_| {}, |p| {
        if p.phase == "encoding" {
            encoding_since.get_or_insert_with(Instant::now);
            let _ = app.emit(EVT_TEST, TestProgress { path: input.to_string(), progress: p.progress });
        }
    })
    .await?;
    match outcome {
        Outcome::Cancelled => return Ok(None),
        Outcome::Failed(_) => {
            let encoder = args.iter().position(|a| a == "-e").and_then(|i| args.get(i + 1)).map_or("", String::as_str);
            return Err(failure::explain(&log.lock().unwrap().text(), input, &out, encoder));
        }
        Outcome::Done => {}
    }

    let (_, duration) = edit.range(duration);
    let (_, clip_secs) = clip_window(duration);
    let clip_size = std::fs::metadata(&out).map_err(|e| format!("{}: {e}", out.display()))?.len();
    state.samples.lock().unwrap().clips.insert(
        id.to_string(),
        Clip {
            path: out,
            input: input.to_string(),
            start: part.start.unwrap_or(0.0),
            picture: frame::Picture::from_log(&log.lock().unwrap().text()),
        },
    );
    Ok(Some(TestResult {
        id: id.to_string(),
        label: describe(&args, edit),
        clip_secs,
        clip_size,
        est_size: project_size(clip_size, clip_secs, duration),
        est_secs: encoding_since.map(|t| t.elapsed().as_secs_f64() / clip_secs * duration),
    }))
}

pub fn cancel(samples: &SharedSamples) {
    if let Some(notify) = &samples.lock().unwrap().active {
        notify.notify_one();
    }
}

/// Deletes clips the user no longer sees.
pub fn discard(samples: &SharedSamples, ids: &[String]) {
    let mut s = samples.lock().unwrap();
    for id in ids {
        if let Some(c) = s.clips.remove(id) {
            let _ = std::fs::remove_file(c.path);
        }
    }
}

/// Removes the temp folder with every clip.
pub fn cleanup(samples: &SharedSamples) {
    let mut s = samples.lock().unwrap();
    s.clips.clear();
    if let Some(dir) = s.dir.take() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Opens a finished clip in the system's default video player.
pub async fn open(samples: &SharedSamples, id: &str) -> Result<(), String> {
    let clip = samples.lock().unwrap().clip(id).filter(|p| p.exists());
    let clip = clip.ok_or("this test clip no longer exists")?;
    open_path(&clip).await
}

/// Opens a file or folder with whatever the system uses for it.
pub async fn open_path(path: &Path) -> Result<(), String> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let mut child = cli::command(Path::new(program))
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start {program}: {e}"))?;
    // Openers normally return at once; one that stays is the player itself.
    // explorer exits with 1 even on success.
    match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
        Ok(Ok(s)) if !s.success() && !cfg!(windows) => {
            Err(format!("no application could open {}", path.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_comes_from_the_middle() {
        assert_eq!(clip_window(120.0), (45.0, 30.0));
        let clip = |start, end| SourceEdit { start: Some(start), end: Some(end), crop: Some([2, 0, 0, 0]) };
        let whole = SourceEdit { crop: Some([2, 0, 0, 0]), ..Default::default() };
        assert_eq!(clip_edit(&whole, 120.0), clip(45.0, 75.0));
        assert_eq!(clip_edit(&clip(20.0, 80.0), 120.0), clip(35.0, 65.0), "inside the chosen range");
        assert_eq!(clip_edit(&clip(20.0, 40.0), 120.0), clip(20.0, 40.0));
        assert_eq!(clip_window(31.0), (0.0, 30.0));
    }

    #[test]
    fn short_sources_are_encoded_whole() {
        assert_eq!(clip_window(12.5), (0.0, 12.5));
        assert_eq!(clip_edit(&SourceEdit::default(), 12.5), SourceEdit::default());
        assert_eq!(clip_edit(&SourceEdit::default(), 30.0), SourceEdit::default());
    }

    #[test]
    fn size_is_projected_from_the_clip() {
        assert_eq!(project_size(3_000_000, 30.0, 3600.0), 360_000_000);
        assert_eq!(project_size(500, 12.5, 12.5), 500);
    }

    #[test]
    fn label_names_encoder_and_rate() {
        let s = AdvancedSettings { encoder_preset: "slow".into(), ..Default::default() };
        assert_eq!(describe(&crate::advanced::build_args(&s, "i", "o").unwrap(), &SourceEdit::default()), "x265 · q 22 · slow");
        let s = AdvancedSettings { rate_control: "bitrate".into(), bitrate: 2500, ..Default::default() };
        assert_eq!(describe(&crate::advanced::build_args(&s, "i", "o").unwrap(), &SourceEdit::default()), "x265 · 2500 kbps");
        let e = SourceEdit { crop: Some([0; 4]), start: Some(1.0), end: None };
        assert_eq!(describe(&crate::advanced::build_args(&s, "i", "o").unwrap(), &e), "x265 · 2500 kbps · cropped · trimmed");
    }
}
