//! Watch folder: videos that appear in it are handed to the source list or the
//! queue once they have finished copying. The folder is polled (which also works
//! on network drives) and only ever read.
//!
//! What was there when watching began is left alone, and so is everything this
//! app wrote itself, so a watched output folder cannot feed itself.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::sync::Notify;

use crate::{advanced::AdvancedSettings, cli, config::Config, queue, AppState};

pub const EVT_STATUS: &str = "watch-status";
/// A finished video for the source list; its payload is the scanned `MediaInfo`.
pub const EVT_FOUND: &str = "watch-found";

const POLL: Duration = Duration::from_secs(2);
/// How long a file must stay unchanged before it counts as copied.
const SETTLE: Duration = Duration::from_secs(10);
/// A folder that takes longer than this to list is reported as unreachable.
const LIST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_DEPTH: usize = 8;

/// Temp folders and files of this app start with this and are never watched.
pub const TEMP_PREFIX: &str = "handbrake-gui-";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct WatchConfig {
    pub enabled: bool,
    pub dir: Option<String>,
    /// Queue new videos at once instead of adding them to the source list.
    pub auto_start: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct WatchStatus {
    /// off | starting | watching | missing
    pub state: String,
    /// Names of videos that are still being copied.
    pub copying: Vec<String>,
    /// Names of videos that stopped changing but cannot be read.
    pub unreadable: Vec<String>,
    /// Videos added since watching began, and the latest of them.
    pub added: usize,
    pub last: Option<String>,
    /// Why finished videos are not being added right now.
    pub error: Option<String>,
}

#[derive(Default)]
pub struct WatchState {
    status: Mutex<WatchStatus>,
    wake: Notify,
}

impl WatchState {
    pub fn status(&self) -> WatchStatus {
        self.status.lock().unwrap().clone()
    }

    /// Applies changed settings now rather than at the next poll.
    pub fn wake(&self) {
        self.wake.notify_one();
    }
}

pub fn validate(w: &WatchConfig) -> Result<(), String> {
    if w.enabled && w.dir.as_deref().unwrap_or("").is_empty() {
        return Err("choose a folder to watch first".into());
    }
    Ok(())
}

/// What identifies a version of a file: it changes while the file is copied and
/// stays the same when the file is moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sig {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

pub fn sig(path: &Path) -> Option<Sig> {
    let m = std::fs::metadata(path).ok()?;
    m.is_file().then(|| Sig { size: m.len(), modified: m.modified().ok() })
}

/// Whether `path` is named the way this app names its outputs ("clip_hb.mp4",
/// "clip_hb (2).mp4"). Only suffixes that start with a separator count, so that
/// a suffix like "e" cannot hide ordinary files.
fn named_like_output(path: &Path, suffix: &str) -> bool {
    if suffix.trim().is_empty() || suffix.starts_with(char::is_alphanumeric) {
        return false;
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let base = stem
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once(" ("))
        .filter(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        .map_or(stem.as_str(), |(s, _)| s);
    stem.ends_with(suffix) || base.ends_with(suffix)
}

/// One look at the folder.
struct Listing {
    files: Vec<(PathBuf, Sig)>,
    /// The filesystem the folder is on, where the platform tells.
    volume: Option<u64>,
}

/// Lists the videos in `dir` and its subfolders; None if it cannot be read.
fn list(dir: &Path) -> Option<Listing> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, Sig)>, depth: usize) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)?.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name.starts_with(TEMP_PREFIX) {
                continue;
            }
            let p = e.path();
            // file_type does not follow links, so linked folders cannot loop.
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if depth < MAX_DEPTH {
                    let _ = walk(&p, out, depth + 1);
                }
            } else if cli::is_video(&p) {
                out.extend(sig(&p).map(|s| (p, s)));
            }
        }
        Ok(())
    }
    #[cfg(unix)]
    let volume = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(dir).ok().map(|m| m.dev())
    };
    #[cfg(not(unix))]
    let volume = None;
    let mut files = Vec::new();
    walk(dir, &mut files, 0).ok()?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Some(Listing { files, volume })
}

struct Pending {
    sig: Sig,
    since: Instant,
    /// Could not be read although it stopped changing; tried again when it changes.
    unreadable: bool,
}

/// Decides which files are new and complete. Knows nothing about the app around it.
struct Tracker {
    dir: PathBuf,
    /// Files that were there from the start or have been dealt with. Entries stay
    /// when a file disappears, so a drive that is reconnected brings nothing back.
    known: HashMap<PathBuf, Sig>,
    pending: HashMap<PathBuf, Pending>,
    present: HashSet<PathBuf>,
    volumes: HashSet<Option<u64>>,
}

impl Tracker {
    fn new(dir: PathBuf) -> Self {
        Tracker {
            dir,
            known: HashMap::new(),
            pending: HashMap::new(),
            present: HashSet::new(),
            volumes: HashSet::new(),
        }
    }

    /// The folder cannot be read: nothing is present, nothing is forgotten.
    fn missing(&mut self) {
        self.present.clear();
        self.pending.clear();
    }

    /// Takes in a listing and returns the files that are ready to be added.
    fn observe(&mut self, l: &Listing, own: impl Fn(&Path, &Sig) -> bool, now: Instant) -> Vec<(PathBuf, Sig)> {
        let is_known = |known: &HashMap<PathBuf, Sig>, p: &Path, s: &Sig| known.get(p).is_some_and(|k| k.size == s.size);
        // A volume seen for the first time is a fresh start: at the beginning, and
        // when a drive is mounted over an empty folder. One that still holds files
        // we know is the old drive under a new number.
        if self.volumes.insert(l.volume) && !l.files.iter().any(|(p, s)| is_known(&self.known, p, s)) {
            self.known.extend(l.files.iter().cloned());
        }

        let present: HashSet<PathBuf> = l.files.iter().map(|(p, _)| p.clone()).collect();
        self.pending.retain(|p, _| present.contains(p));
        let mut ready = Vec::new();
        for (p, s) in &l.files {
            // Known files may change in place (tagging, for example). One that was
            // gone and is back with another size is a new file under an old name.
            let stayed = self.known.contains_key(p) && self.present.contains(p);
            let moved = || self.known.iter().any(|(k, ks)| ks == s && !present.contains(k));
            if stayed || is_known(&self.known, p, s) || own(p, s) || (!self.pending.contains_key(p) && moved()) {
                self.known.insert(p.clone(), *s);
                self.pending.remove(p);
                continue;
            }
            let e = self.pending.entry(p.clone()).or_insert(Pending { sig: *s, since: now, unreadable: false });
            if e.sig != *s {
                *e = Pending { sig: *s, since: now, unreadable: false };
            } else if s.size > 0 && !e.unreadable && now.duration_since(e.since) >= SETTLE {
                ready.push((p.clone(), *s));
            }
        }
        // A pending file is not known yet, so its old name must not linger.
        self.known.retain(|p, _| !self.pending.contains_key(p));
        self.present = present;
        ready
    }

    fn settle(&mut self, p: &Path, s: Sig) {
        self.pending.remove(p);
        self.known.insert(p.to_path_buf(), s);
    }

    fn reject(&mut self, p: &Path) {
        if let Some(e) = self.pending.get_mut(p) {
            e.unreadable = true;
        }
    }

    fn names(&self, unreadable: bool) -> Vec<String> {
        let mut v: Vec<String> =
            self.pending.iter().filter(|(_, e)| e.unreadable == unreadable).map(|(p, _)| file_name(p)).collect();
        v.sort();
        v
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn set_status<R: Runtime>(app: &AppHandle<R>, change: impl FnOnce(&mut WatchStatus)) {
    let state = app.state::<AppState>();
    let next = {
        let mut cur = state.watch.status.lock().unwrap();
        let mut next = cur.clone();
        change(&mut next);
        if *cur == next {
            return;
        }
        *cur = next.clone();
        next
    };
    let _ = app.emit(EVT_STATUS, next);
}

fn config<R: Runtime>(app: &AppHandle<R>) -> Config {
    app.state::<AppState>().config.lock().unwrap().clone()
}

/// The folder to watch, None while watching is off.
fn active_dir(cfg: &Config) -> Option<PathBuf> {
    cfg.watch.dir.as_deref().filter(|d| cfg.watch.enabled && !d.is_empty()).map(PathBuf::from)
}

pub fn start<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { run(app, POLL).await });
}

async fn run<R: Runtime>(app: AppHandle<R>, poll: Duration) {
    let mut tracker: Option<Tracker> = None;
    loop {
        let began = Instant::now();
        match active_dir(&config(&app)) {
            None => {
                tracker = None;
                set_status(&app, |s| *s = WatchStatus { state: "off".into(), ..Default::default() });
            }
            Some(dir) => {
                if tracker.as_ref().map(|t| &t.dir) != Some(&dir) {
                    tracker = Some(Tracker::new(dir));
                    set_status(&app, |s| *s = WatchStatus { state: "starting".into(), ..Default::default() });
                }
                if let Some(t) = tracker.as_mut() {
                    tick(&app, t).await;
                }
            }
        }
        // Folders that are slow to list are looked at less often.
        let pause = poll.max(began.elapsed() * 5);
        let state = app.state::<AppState>();
        let _ = tokio::time::timeout(pause, state.watch.wake.notified()).await;
    }
}

async fn tick<R: Runtime>(app: &AppHandle<R>, t: &mut Tracker) {
    let dir = t.dir.clone();
    let mut listing = tauri::async_runtime::spawn_blocking(move || list(&dir));
    let listing = loop {
        // A dead network drive can block for minutes; never start a second listing meanwhile.
        match tokio::time::timeout(LIST_TIMEOUT, &mut listing).await {
            Ok(l) => break l.ok().flatten(),
            Err(_) => set_status(app, |s| s.state = "missing".into()),
        }
    };
    let cfg = config(app);
    if active_dir(&cfg).as_ref() != Some(&t.dir) {
        return;
    }
    let Some(listing) = listing else {
        t.missing();
        set_status(app, |s| {
            s.state = "missing".into();
            s.copying.clear();
            s.unreadable.clear();
            s.error = None;
        });
        return;
    };

    // Looked up after listing: the queue records an output before creating it.
    let (outputs, queued) = {
        let state = app.state::<AppState>();
        let q = state.queue.lock().unwrap();
        (q.outputs(), q.jobs.iter().map(|j| PathBuf::from(&j.input)).collect::<HashSet<_>>())
    };
    let own = |p: &Path, s: &Sig| named_like_output(p, &cfg.suffix) || queued.contains(p) || outputs.contains(p, s);
    let ready = t.observe(&listing, own, Instant::now());
    let report = |t: &Tracker, error: Option<String>| {
        set_status(app, |s| {
            s.state = "watching".into();
            s.copying = t.names(false);
            s.unreadable = t.names(true);
            s.error = error;
        })
    };
    let mut error = None;
    report(t, app.state::<AppState>().watch.status().error);

    for (path, sig_before) in ready {
        let path_str = path.to_string_lossy().into_owned();
        let cli_path = match cli::require_cli() {
            Ok(p) => p,
            Err(e) => {
                error = Some(e);
                break;
            }
        };
        let scanned = cli::scan(&cli_path, &path_str).await;
        // Scanning takes a while: the file or the settings may have changed.
        let cfg = config(app);
        if active_dir(&cfg).as_ref() != Some(&t.dir) {
            return;
        }
        if sig(&path) != Some(sig_before) {
            continue;
        }
        let info = match scanned {
            Ok(i) => i,
            Err(_) => {
                t.reject(&path);
                continue;
            }
        };
        if cfg.watch.auto_start {
            if app.state::<AppState>().samples.lock().unwrap().is_busy() {
                error = Some("waiting for the test encode to finish".into());
                break;
            }
            let (preset, advanced) = job_settings(&cfg);
            if let Err(e) = queue::enqueue(app, vec![path_str.clone()], preset, advanced, HashMap::new(), &HashMap::from([(path_str, info.duration_secs)])) {
                error = Some(e);
                break;
            }
        } else {
            let _ = app.emit(EVT_FOUND, &info);
        }
        t.settle(&path, sig_before);
        set_status(app, |s| {
            s.added += 1;
            s.last = Some(info.name.clone());
        });
    }
    report(t, error);
}

/// The settings the Encode button would use now. Imported .srt files belong to
/// one source, so they are left out.
fn job_settings(cfg: &Config) -> (String, Option<AdvancedSettings>) {
    let advanced = (cfg.mode == "advanced")
        .then(|| AdvancedSettings { srt_files: vec![], ..cfg.advanced.clone().unwrap_or_default() });
    (cfg.preset.clone(), advanced)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sim {
        t: Tracker,
        now: Instant,
        volume: Option<u64>,
    }

    impl Sim {
        fn new() -> Self {
            Sim { t: Tracker::new("/w".into()), now: Instant::now(), volume: Some(1) }
        }

        /// One look at the folder `secs` later. Files are (name, size); the size
        /// doubles as the modification time.
        fn see(&mut self, secs: u64, files: &[(&str, u64)]) -> Vec<String> {
            self.see_own(secs, files, &[])
        }

        fn see_own(&mut self, secs: u64, files: &[(&str, u64)], own: &[&str]) -> Vec<String> {
            self.now += Duration::from_secs(secs);
            let files = files.iter().map(|(n, s)| (Path::new("/w").join(n), Self::sig(*s))).collect();
            let l = Listing { files, volume: self.volume };
            let ready = self.t.observe(&l, |p, _| own.contains(&file_name(p).as_str()), self.now);
            for (p, s) in &ready {
                self.t.settle(p, *s);
            }
            ready.iter().map(|(p, _)| file_name(p)).collect()
        }

        fn sig(n: u64) -> Sig {
            Sig { size: n, modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(n)) }
        }
    }

    const NONE: Vec<String> = vec![];

    #[test]
    fn only_new_files_that_stopped_changing_are_taken_and_only_once() {
        let mut s = Sim::new();
        assert_eq!(s.see(0, &[("old.mp4", 5)]), NONE);
        assert_eq!(s.see(60, &[("old.mp4", 5), ("new.mp4", 0)]), NONE);
        assert_eq!(s.see(60, &[("old.mp4", 5), ("new.mp4", 0)]), NONE, "empty files are never ready");
        assert_eq!(s.see(2, &[("old.mp4", 5), ("new.mp4", 10)]), NONE);
        assert_eq!(s.see(9, &[("old.mp4", 5), ("new.mp4", 20)]), NONE, "still growing");
        assert_eq!(s.see(9, &[("old.mp4", 5), ("new.mp4", 20)]), NONE);
        assert_eq!(s.see(2, &[("old.mp4", 5), ("new.mp4", 20)]), ["new.mp4"]);
        assert_eq!(s.see(60, &[("old.mp4", 5), ("new.mp4", 20)]), NONE);
    }

    #[test]
    fn known_files_may_change_in_place_and_replaced_ones_are_new() {
        let mut s = Sim::new();
        s.see(0, &[("a.mp4", 5)]);
        assert_eq!(s.see(5, &[("a.mp4", 6)]), NONE);
        assert_eq!(s.see(60, &[("a.mp4", 6)]), NONE);
        s.see(2, &[]);
        s.see(2, &[("a.mp4", 9)]);
        assert_eq!(s.see(12, &[("a.mp4", 9)]), ["a.mp4"]);
    }

    #[test]
    fn a_renamed_or_moved_file_is_not_new() {
        let mut s = Sim::new();
        s.see(0, &[("a.mp4", 5), ("b.mp4", 7)]);
        s.see(2, &[("done/a.mp4", 5), ("b.mp4", 7)]);
        assert_eq!(s.see(60, &[("done/a.mp4", 5), ("b.mp4", 7)]), NONE);
        // A copy, with the original still there, is.
        s.see(2, &[("done/a.mp4", 5), ("b.mp4", 7), ("c.mp4", 7)]);
        assert_eq!(s.see(12, &[("done/a.mp4", 5), ("b.mp4", 7), ("c.mp4", 7)]), ["c.mp4"]);
    }

    #[test]
    fn a_folder_that_goes_away_and_returns_brings_back_only_new_files() {
        let mut s = Sim::new();
        s.see(0, &[("a.mp4", 5)]);
        s.t.missing();
        s.see(60, &[("a.mp4", 5), ("b.mp4", 6)]);
        assert_eq!(s.see(12, &[("a.mp4", 5), ("b.mp4", 6)]), ["b.mp4"]);
        // Unmounted: the empty mount point shows instead, then the drive again.
        s.volume = Some(2);
        s.see(2, &[]);
        s.volume = Some(1);
        s.see(2, &[("a.mp4", 5), ("b.mp4", 6)]);
        assert_eq!(s.see(60, &[("a.mp4", 5), ("b.mp4", 6)]), NONE);
        // Same drive under a new number.
        s.volume = Some(3);
        s.see(2, &[("a.mp4", 5), ("b.mp4", 6), ("c.mp4", 8)]);
        assert_eq!(s.see(12, &[("a.mp4", 5), ("b.mp4", 6), ("c.mp4", 8)]), ["c.mp4"]);
    }

    #[test]
    fn a_drive_mounted_over_an_empty_folder_does_not_flood_the_queue() {
        let mut s = Sim::new();
        s.see(0, &[]);
        s.volume = Some(2);
        s.see(2, &[("a.mp4", 5), ("b.mp4", 6)]);
        assert_eq!(s.see(60, &[("a.mp4", 5), ("b.mp4", 6)]), NONE);
    }

    #[test]
    fn own_outputs_are_never_taken_not_even_renamed() {
        let mut s = Sim::new();
        s.see(0, &[]);
        s.see_own(2, &[("clip_x.mp4", 5)], &["clip_x.mp4"]);
        s.see_own(60, &[("clip_x.mp4", 50)], &["clip_x.mp4"]);
        assert_eq!(s.see(60, &[("clip_x.mp4", 50)]), NONE);
        s.see(2, &[("final.mp4", 50)]);
        assert_eq!(s.see(60, &[("final.mp4", 50)]), NONE);
    }

    #[test]
    fn unreadable_files_are_tried_again_only_after_a_change() {
        let mut s = Sim::new();
        s.see(0, &[]);
        let l = |n| Listing { files: vec![("/w/a.mp4".into(), Sim::sig(n))], volume: Some(1) };
        let mut look = |n, secs| {
            s.now += Duration::from_secs(secs);
            s.t.observe(&l(n), |_, _| false, s.now).len()
        };
        assert_eq!((look(5, 0), look(5, 12)), (0, 1));
        s.t.reject(Path::new("/w/a.mp4"));
        assert_eq!(s.t.names(true), ["a.mp4"]);
        let mut look = |n, secs| {
            s.now += Duration::from_secs(secs);
            s.t.observe(&l(n), |_, _| false, s.now).len()
        };
        assert_eq!((look(5, 60), look(6, 2), look(6, 12)), (0, 0, 1));
    }

    #[test]
    fn output_names_are_recognised() {
        let is = |n: &str, suffix: &str| named_like_output(Path::new(n), suffix);
        assert!(is("/w/clip_hb.mp4", "_hb"));
        assert!(is("/w/clip_hb (12).mp4", "_hb"));
        assert!(is("/w/clip (small).mp4", " (small)"));
        assert!(!is("/w/clip.mp4", "_hb"));
        assert!(!is("/w/clip (2).mp4", "_hb"));
        assert!(!is("/w/clip.mp4", ""));
        assert!(!is("/w/tape.mp4", "e"));
    }

    #[test]
    fn listing_finds_nested_videos_and_tells_a_missing_folder_from_an_empty_one() {
        let dir = std::env::temp_dir().join(format!("hbgui-watch-{}", uuid::Uuid::new_v4()));
        assert!(list(&dir).is_none());
        for d in ["sub", ".hidden", "handbrake-gui-tests-1"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
            std::fs::write(dir.join(d).join("v.mkv"), b"x").unwrap();
        }
        std::fs::write(dir.join("v.mp4.part"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dir, dir.join("loop")).unwrap();
        let files: Vec<PathBuf> = list(&dir).unwrap().files.into_iter().map(|f| f.0).collect();
        assert_eq!(files, [dir.join("sub").join("v.mkv")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn jobs_use_the_settings_of_the_current_mode() {
        let mut cfg = Config { preset: "compact".into(), ..Config::default() };
        assert_eq!(job_settings(&cfg), ("compact".into(), None));
        cfg.mode = "advanced".into();
        cfg.advanced = Some(AdvancedSettings {
            quality: 19.0,
            srt_files: vec![Default::default()],
            ..Default::default()
        });
        let adv = job_settings(&cfg).1.unwrap();
        assert_eq!(adv.quality, 19.0);
        assert!(adv.srt_files.is_empty());
    }

    #[test]
    fn watching_needs_a_folder() {
        assert!(validate(&WatchConfig::default()).is_ok());
        assert!(validate(&WatchConfig { enabled: true, ..Default::default() }).is_err());
    }
}
