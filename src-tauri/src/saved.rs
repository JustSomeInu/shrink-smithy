//! The queue on disk, so that it survives a restart or a crash. Written each time
//! the queue changes: the jobs that are not done, the encoder that is running and
//! the file it writes. The next start brings the jobs back and tidies up after
//! the encoder; nothing is encoded until the user says so.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};

use crate::{
    advanced::AdvancedSettings,
    edit::SourceEdit,
    process::{self, ProcId},
    queue,
    subtitles::CaptionSettings,
    AppState,
};

const VERSION: u32 = 1;
/// How often a source that is missing is looked for while nothing has started.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// A job as it is saved. Everything else starts afresh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedJob {
    pub id: String,
    pub input: String,
    pub preset: String,
    #[serde(default)]
    pub advanced: Option<Box<AdvancedSettings>>,
    #[serde(default)]
    pub edit: SourceEdit,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub fit_mb: Option<f64>,
    #[serde(default)]
    pub captions: Option<CaptionSettings>,
}

/// An output that is not complete. Noted before the encoder creates it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Partial {
    pub path: PathBuf,
    /// Tells the file apart from another one under the same name.
    #[serde(default)]
    pub mark: Option<FileMark>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileMark {
    /// Nanoseconds since 1970, as text because JSON numbers are too short for some readers.
    created: Option<String>,
    inode: Option<u64>,
}

impl FileMark {
    pub fn of(path: &Path) -> Option<Self> {
        let m = std::fs::symlink_metadata(path).ok().filter(|m| m.is_file())?;
        #[cfg(unix)]
        let inode = Some(std::os::unix::fs::MetadataExt::ino(&m));
        #[cfg(not(unix))]
        let inode = None;
        let created =
            m.created().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos().to_string());
        (created.is_some() || inode.is_some()).then_some(FileMark { created, inode })
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    version: u32,
    /// The copy of this app that wrote the file.
    app: Option<ProcId>,
    /// Read one by one, so that one bad entry does not cost the others.
    jobs: Vec<serde_json::Value>,
    encoder: Option<ProcId>,
    partials: Vec<Partial>,
}

/// Where the queue is saved; nowhere until `restore` has run.
#[derive(Default)]
pub struct Store(Mutex<Option<Target>>);

struct Target {
    path: PathBuf,
    app: Option<ProcId>,
    written: String,
}

pub fn path() -> Option<PathBuf> {
    crate::config::path().map(|p| p.with_file_name("queue.json"))
}

/// Saves the queue if it changed since the last time.
pub fn save<R: Runtime>(app: &AppHandle<R>) {
    let state = app.state::<AppState>();
    let mut store = state.saved.0.lock().unwrap();
    let Some(target) = store.as_mut() else { return };
    let saved = {
        let q = state.queue.lock().unwrap();
        Saved {
            version: VERSION,
            app: target.app.clone(),
            jobs: q.unfinished().iter().filter_map(|j| serde_json::to_value(j).ok()).collect(),
            encoder: q.encoder.clone(),
            partials: q.partials.clone(),
        }
    };
    let Ok(text) = serde_json::to_string_pretty(&saved) else { return };
    if text != target.written && write(&target.path, &text).is_ok() {
        target.written = text;
    }
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(tmp, path)
}

/// Reads the file; one that makes no sense is put aside, not overwritten.
fn read(path: &Path) -> Saved {
    let Ok(bytes) = std::fs::read(path) else { return Saved::default() };
    serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        let aside = (0..).map(|n| path.with_extension(format!("broken-{n}.json"))).find(|p| !p.exists());
        let _ = std::fs::rename(path, aside.unwrap());
        Saved::default()
    })
}

/// Deletes an incomplete output if it is still the very file this app wrote.
/// Returns false if that cannot be told yet, because its folder is not there.
fn tidy(p: &Partial) -> bool {
    if !p.path.parent().is_some_and(Path::is_dir) {
        return false;
    }
    if p.mark.is_some() && FileMark::of(&p.path) == p.mark {
        let _ = std::fs::remove_file(&p.path);
    }
    true
}

/// Brings back what the last run left behind and saves the queue from now on.
pub fn restore<R: Runtime>(app: &AppHandle<R>, path: PathBuf) {
    let saved = read(&path);
    // Another copy that is still running keeps its queue, its encoder and its file.
    if saved.app.as_ref().is_some_and(ProcId::is_running) {
        return;
    }
    let state = app.state::<AppState>();
    let jobs: Vec<SavedJob> = saved.jobs.into_iter().filter_map(|j| serde_json::from_value(j).ok()).collect();
    let inputs: Vec<(String, String)> = jobs.iter().map(|j| (j.id.clone(), j.input.clone())).collect();
    let Saved { encoder, partials, .. } = saved;
    {
        let mut q = state.queue.lock().unwrap();
        q.partials = partials.clone();
        q.encoder = encoder.clone();
    }
    *state.saved.0.lock().unwrap() = Some(Target { path, app: process::identify(std::process::id()), written: String::new() });
    queue::bring_back(app, jobs);

    // Files may be on drives that take long to answer.
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        if let Some(e) = &encoder {
            e.end();
        }
        let gone: Vec<Partial> = partials.into_iter().filter(tidy).collect();
        {
            let mut q = state.queue.lock().unwrap();
            q.partials.retain(|p| !gone.contains(p));
            if q.encoder == encoder {
                q.encoder = None;
            }
        }
        save(&app);
        loop {
            let missing = inputs.iter().filter(|(_, p)| !Path::new(p).is_file()).map(|(id, _)| id.as_str()).collect();
            let waiting = queue::mark_missing(&app, &missing);
            if missing.is_empty() || !waiting {
                return;
            }
            std::thread::sleep(LOOK_AGAIN);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{advanced, hold, queue::Status};

    type App = tauri::App<tauri::test::MockRuntime>;

    fn app() -> App {
        tauri::test::mock_builder()
            .manage(AppState::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap()
    }

    fn wait(what: &str, cond: impl Fn() -> bool) {
        let t = std::time::Instant::now();
        while !cond() {
            assert!(t.elapsed().as_secs() < 10, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn jobs(app: &App) -> Vec<queue::Job> {
        app.state::<AppState>().queue.lock().unwrap().jobs.clone()
    }

    /// Settings, crop, trim and tracks survive; the queue comes back but waits;
    /// missing sources are marked; the order stays.
    #[test]
    fn waiting_jobs_come_back_with_all_their_settings_and_wait_for_the_user() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("cfg").join("queue.json");
        let here = tmp.path().join("ä clip.mkv");
        std::fs::write(&here, "x").unwrap();
        let (here, gone) = (here.to_string_lossy().into_owned(), tmp.path().join("gone.mkv").to_string_lossy().into_owned());

        let first = app();
        restore(first.handle(), file.clone());
        // Keeps the queue from starting without a real encoder.
        first.state::<AppState>().hold.park();
        first.state::<AppState>().config.lock().unwrap().fit_mb = Some(12.5);
        let settings = AdvancedSettings {
            audio: vec![advanced::AudioOut { track: 3, encoder: "copy".into(), ..Default::default() }],
            subtitles: vec![advanced::SubtitleOut { track: 2, burn: true, default: false }],
            srt_files: vec![advanced::SrtIn { path: "/s.srt".into(), burn: false, default: true }],
            quality: 17.5,
            ..Default::default()
        };
        let edit = SourceEdit { crop: Some([2, 4, 6, 8]), start: Some(1.5), end: Some(9.25) };
        let edits = [(gone.clone(), edit.clone())].into();
        let lengths = [(gone.clone(), 60.5)].into();
        queue::enqueue(first.handle(), vec![here.clone()], "compact".into(), None, Default::default(), &Default::default()).unwrap();
        queue::enqueue(first.handle(), vec![gone.clone()], String::new(), Some(settings.clone()), edits, &lengths).unwrap();
        let before = jobs(&first);
        queue::move_job(first.handle(), &before[1].id, true, false);
        // No goodbye: what is on disk now is all there is after a crash. The file
        // names this very process as its writer, which would count as running.
        let text = std::fs::read_to_string(&file).unwrap().replace("\"started\": \"", "\"started\": \"old-");
        std::fs::write(&file, text).unwrap();
        assert!(!file.with_extension("json.tmp").exists());

        let second = app();
        restore(second.handle(), file.clone());
        let after = jobs(&second);
        assert_eq!(after.iter().map(|j| j.input.as_str()).collect::<Vec<_>>(), [&gone, &here]);
        assert_eq!(after[0].advanced.as_deref(), Some(&settings));
        assert_eq!((after[0].edit.clone(), after[0].duration_secs), (edit, Some(60.5)));
        assert_eq!(after[0].fit_mb, Some(12.5));
        assert_eq!((after[1].preset.as_str(), after[1].name.as_str()), ("compact", "ä clip.mkv"));
        assert!(after.iter().all(|j| j.status == Status::Queued));
        wait("missing source marked", || jobs(&second)[0].missing);
        assert!(!jobs(&second)[1].missing);
        let state = second.state::<AppState>();
        assert_eq!(state.hold.reason(), Some(hold::Reason::Restored));
        // Videos from the watch folder join, but do not set it off.
        queue::enqueue(second.handle(), vec![here.clone()], "compact".into(), None, Default::default(), &Default::default()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(jobs(&second).iter().all(|j| j.status == Status::Queued));
        // Cancelled jobs are gone for good, and so is the reason to wait.
        queue::cancel(second.handle(), None);
        wait("queue ended", || !state.queue.lock().unwrap().is_busy());
        assert_eq!(state.hold.reason(), None);
        assert!(read(&file).jobs.is_empty());
    }

    #[test]
    fn a_queue_of_another_running_copy_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("queue.json");
        let first = app();
        restore(first.handle(), file.clone());
        first.state::<AppState>().hold.park();
        queue::enqueue(first.handle(), vec!["/a.mkv".into()], "compact".into(), None, Default::default(), &Default::default()).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let second = app();
        restore(second.handle(), file.clone());
        assert!(jobs(&second).is_empty());
        save(second.handle());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }

    #[test]
    fn bad_entries_and_files_cost_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("queue.json");
        let good = r#"{"id":"1","input":"/a.mkv","preset":"compact","from_a_later_version":1}"#;
        std::fs::write(&file, format!(r#"{{"version":9,"jobs":[{good},{{"id":2}},7]}}"#)).unwrap();
        let a = app();
        restore(a.handle(), file.clone());
        assert_eq!(jobs(&a).len(), 1);

        std::fs::write(&file, "{ half").unwrap();
        let b = app();
        restore(b.handle(), file.clone());
        assert!(jobs(&b).is_empty());
        assert_eq!(b.state::<AppState>().hold.reason(), None, "nothing to wait for");
        assert_eq!(std::fs::read_to_string(tmp.path().join("queue.broken-0.json")).unwrap(), "{ half");
    }

    #[test]
    fn only_the_recorded_incomplete_file_is_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let p = |n: &str| tmp.path().join(n);
        for n in ["ours.mp4", "replaced.mp4", "unmarked.mp4", "other.mp4"] {
            std::fs::write(p(n), n).unwrap();
        }
        let marked = |n: &str| Partial { path: p(n), mark: FileMark::of(&p(n)) };
        let (ours, replaced) = (marked("ours.mp4"), marked("replaced.mp4"));
        std::fs::write(p("new"), "the user's own").unwrap();
        std::fs::rename(p("new"), p("replaced.mp4")).unwrap();
        assert!(tidy(&ours) && tidy(&replaced) && tidy(&Partial { path: p("unmarked.mp4"), mark: None }));
        assert!(!p("ours.mp4").exists());
        assert_eq!(std::fs::read_to_string(p("replaced.mp4")).unwrap(), "the user's own");
        assert!(p("unmarked.mp4").exists() && p("other.mp4").exists());
        assert!(tidy(&ours), "already gone");
        assert!(!tidy(&Partial { path: p("unplugged").join("a.mp4"), mark: ours.mark }), "asked again later");
    }
}
