//! Warns when the drive the encodes are written to will probably run out of room.
//! Only an estimate, and never a reason to stop: sizes come from the bitrate and
//! length where both are known, from the source size otherwise, and from what has
//! been written once an encode is under way. Says nothing when it cannot tell.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{
    advanced::{self, AdvancedSettings},
    config::Config,
    edit::SourceEdit,
    queue::{Job, Status},
};

/// A drive that takes longer than this to answer counts as unreadable.
const TIMEOUT: Duration = Duration::from_secs(4);
/// Assumed for audio that is passed through or lossless.
const COPIED_AUDIO_KBPS: u32 = 1000;
/// From this progress and size on, what was written tells more than the settings.
const MEASURED_FROM: f64 = 10.0;
const MEASURED_SIZE: u64 = 50 * MIB;
/// HandBrake holds back about this much of the output in memory until the end.
const HELD_BACK: u64 = 10 * MIB;
const MIB: u64 = 1024 * 1024;

/// A source that would be encoded with the current settings.
#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    pub path: String,
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub edit: Option<SourceEdit>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shortage {
    /// One of the folders that are written to on that drive.
    pub dir: String,
    /// Bytes still to be written, estimated.
    pub needed: u64,
    pub free: u64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Report {
    /// Drives too small for what is queued, and for that plus the source list.
    pub queue: Vec<Shortage>,
    pub with_sources: Vec<Shortage>,
}

struct Need {
    dir: PathBuf,
    bytes: u64,
}

/// Video and audio bitrate when the settings ask for one, None for constant quality.
fn total_kbps(s: &AdvancedSettings) -> Option<u32> {
    let mut video = (s.rate_control == "bitrate").then_some(s.bitrate);
    // Extra flags come last on the command line, so they win.
    let flags = advanced::split_flags(&s.extra_flags).unwrap_or_default();
    for (i, f) in flags.iter().enumerate() {
        let (name, value) = f.split_once('=').unwrap_or((f, flags.get(i + 1).map_or("", |v| v)));
        match name {
            "-b" | "--vb" => video = value.parse().ok().or(video),
            "-q" | "--quality" => video = None,
            _ => {}
        }
    }
    let audio: u32 = s
        .audio
        .iter()
        .map(|a| if a.encoder.starts_with("copy") || a.encoder.starts_with("flac") { COPIED_AUDIO_KBPS } else { a.bitrate })
        .sum();
    video.map(|v| v.saturating_add(audio))
}

/// Size of a whole output, None when nothing is known about it.
fn estimate(kbps: Option<u32>, source_size: Option<u64>, duration: Option<f64>, edit: &SourceEdit) -> Option<u64> {
    let duration = duration.filter(|d| d.is_finite() && *d > 0.0);
    let secs = duration.map(|d| edit.range(d).1).or(edit.end.map(|e| (e - edit.start.unwrap_or(0.0)).max(0.0)));
    if let (Some(kbps), Some(secs)) = (kbps, secs) {
        return Some((kbps as f64 * 1000.0 / 8.0 * secs) as u64);
    }
    let part = duration.map_or(1.0, |d| (edit.range(d).1 / d).clamp(0.0, 1.0));
    source_size.map(|s| (s as f64 * part) as u64)
}

/// With "Fit under a size" the output is no larger than that.
fn limited(whole: Option<u64>, fit_mb: Option<f64>) -> Option<u64> {
    match fit_mb.map(|mb| (mb * crate::fit::MB) as u64) {
        Some(most) => Some(whole.map_or(most, |w| w.min(most))),
        None => whole,
    }
}

/// What a running encode still has to write.
fn remaining(whole: Option<u64>, written: u64, progress: f64, last_pass: bool) -> Option<u64> {
    if last_pass && progress >= MEASURED_FROM && written >= MEASURED_SIZE {
        let whole = (written + HELD_BACK) as f64 * 100.0 / progress.min(100.0);
        return Some(whole as u64 - written);
    }
    whole.map(|w| w.saturating_sub(written))
}

fn size(path: &str) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.len())
}

fn output_dir(cfg: &Config, input: &str) -> PathBuf {
    match cfg.output_dir.as_deref().filter(|d| !d.is_empty()) {
        Some(d) => d.into(),
        None => Path::new(input).parent().map(Path::to_path_buf).unwrap_or_default(),
    }
}

fn job_need(cfg: &Config, j: &Job) -> Option<Need> {
    let whole = || {
        let whole = estimate(j.advanced.as_deref().and_then(total_kbps), size(&j.input), j.duration_secs, &j.edit);
        limited(whole, j.fit_mb)
    };
    match (j.status, &j.output) {
        (Status::Queued, _) | (Status::Running, None) => {
            Some(Need { dir: output_dir(cfg, &j.input), bytes: whole()? })
        }
        (Status::Running, Some(out)) => Some(Need {
            dir: Path::new(out).parent()?.to_path_buf(),
            bytes: remaining(whole(), size(out).unwrap_or(0), j.pass_progress, j.last_pass)?,
        }),
        _ => None,
    }
}

/// Adds up the needs per drive. `drive` tells which one a folder is on and how
/// much room it has.
fn shortages(needs: &[Need], drive: impl Fn(&Path) -> Option<(String, u64)>) -> Vec<Shortage> {
    let mut drives: Vec<(String, Shortage)> = Vec::new();
    for n in needs {
        let Some((id, free)) = drive(&n.dir) else { continue };
        match drives.iter_mut().find(|(d, _)| *d == id) {
            Some((_, s)) => s.needed = s.needed.saturating_add(n.bytes),
            None => drives.push((id, Shortage { dir: n.dir.to_string_lossy().into_owned(), needed: n.bytes, free })),
        }
    }
    drives.into_iter().map(|(_, s)| s).filter(|s| s.needed > s.free).collect()
}

fn report(cfg: &Config, jobs: &[Job], sources: &[Source], settings: Option<&AdvancedSettings>) -> Report {
    let mut needs: Vec<Need> = jobs.iter().filter_map(|j| job_need(cfg, j)).collect();
    let queue = shortages(&needs, drive);
    if sources.is_empty() {
        return Report { queue, with_sources: vec![] };
    }
    let kbps = settings.and_then(total_kbps);
    needs.extend(sources.iter().filter_map(|s| {
        let bytes = estimate(kbps, size(&s.path), s.duration_secs, &s.edit.clone().unwrap_or_default());
        let bytes = limited(bytes, cfg.fit_mb)?;
        Some(Need { dir: output_dir(cfg, &s.path), bytes })
    }));
    Report { queue, with_sources: shortages(&needs, drive) }
}

/// Looks at the drives now; None when they do not answer.
pub async fn check(
    cfg: Config,
    jobs: Vec<Job>,
    sources: Vec<Source>,
    settings: Option<AdvancedSettings>,
) -> Option<Report> {
    // A dead network drive can block for minutes; never pile up lookups meanwhile.
    static LOOKUP: Mutex<()> = Mutex::new(());
    let look = tauri::async_runtime::spawn_blocking(move || {
        let _one = LOOKUP.try_lock().ok()?;
        Some(report(&cfg, &jobs, &sources, settings.as_ref()))
    });
    tokio::time::timeout(TIMEOUT, look).await.ok()?.ok()?
}

/// The drive a folder is on, or will be on once it is created, and its free bytes.
fn drive(dir: &Path) -> Option<(String, u64)> {
    let dir = dir.ancestors().find(|d| d.is_dir())?;
    Some((drive_id(dir)?, free_bytes(dir)?))
}

#[cfg(unix)]
fn drive_id(dir: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    Some(std::fs::metadata(dir).ok()?.dev().to_string())
}

/// The drive letter or network share.
#[cfg(windows)]
fn drive_id(dir: &Path) -> Option<String> {
    let full = dir.canonicalize().ok()?;
    Some(full.components().next()?.as_os_str().to_string_lossy().to_uppercase())
}

#[cfg(unix)]
pub fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // statvfs counts blocks in 32 bits on macOS, too few for large drives.
    #[cfg(target_os = "macos")]
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        (libc::statfs(path.as_ptr(), &mut s) == 0).then(|| s.f_bavail.saturating_mul(s.f_bsize as u64))
    }
    #[cfg(not(target_os = "macos"))]
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        // Virtual filesystems that report no size at all cannot be judged.
        (libc::statvfs(path.as_ptr(), &mut s) == 0 && s.f_blocks > 0).then(|| s.f_bavail.saturating_mul(s.f_frsize))
    }
}

#[cfg(windows)]
pub fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(path.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut()) != 0
    };
    ok.then_some(available)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advanced::AudioOut;

    const GB: u64 = 1_000_000_000;

    fn trim(start: f64, end: f64) -> SourceEdit {
        SourceEdit { start: Some(start), end: Some(end), crop: None }
    }

    #[test]
    fn a_size_limit_limits_the_estimate() {
        assert_eq!(limited(Some(GB), Some(25.0)), Some(25_000_000));
        assert_eq!(limited(Some(1000), Some(25.0)), Some(1000));
        assert_eq!((limited(None, Some(1.0)), limited(Some(5), None)), (Some(1_000_000), Some(5)));
    }

    #[test]
    fn sizes_come_from_bitrate_and_length_or_the_source() {
        let all = SourceEdit::default();
        // 8 Mbit/s for 1000 s is 1 GB, whatever the source weighs.
        assert_eq!(estimate(Some(8000), Some(9 * GB), Some(1000.0), &all), Some(GB));
        assert_eq!(estimate(Some(8000), Some(9 * GB), Some(1000.0), &trim(100.0, 350.0)), Some(GB / 4));
        assert_eq!(estimate(Some(8000), None, None, &trim(100.0, 350.0)), Some(GB / 4));
        // Constant quality, or an unknown length.
        assert_eq!(estimate(None, Some(4 * GB), Some(1000.0), &all), Some(4 * GB));
        assert_eq!(estimate(None, Some(4 * GB), Some(1000.0), &trim(500.0, 9999.0)), Some(2 * GB));
        assert_eq!(estimate(None, Some(4 * GB), None, &trim(500.0, 600.0)), Some(4 * GB));
        assert_eq!(estimate(Some(8000), Some(4 * GB), Some(0.0), &all), Some(4 * GB));
        assert_eq!(estimate(None, None, Some(1000.0), &all), None);
    }

    #[test]
    fn bitrate_includes_audio_and_extra_flags() {
        let mut s = AdvancedSettings { bitrate: 5000, ..Default::default() };
        assert_eq!(total_kbps(&s), None, "constant quality");
        s.rate_control = "bitrate".into();
        assert_eq!(total_kbps(&s), Some(5160));
        s.audio.push(AudioOut { encoder: "copy".into(), ..Default::default() });
        assert_eq!(total_kbps(&s), Some(6160));
        s.audio.clear();
        for (flags, expected) in [("--vb 900", Some(900)), ("--vb=800", Some(800)), ("-q 20", None), ("--foo \"", Some(5000))] {
            s.extra_flags = flags.into();
            assert_eq!(total_kbps(&s), expected, "{flags}");
        }
    }

    #[test]
    fn a_running_encode_is_measured() {
        assert_eq!(remaining(Some(10 * GB), GB, 5.0, true), Some(9 * GB), "too early to tell");
        assert_eq!(remaining(Some(10 * GB), GB, 25.0, true), Some(3 * GB + 4 * HELD_BACK));
        assert_eq!(remaining(Some(GB), 2 * GB, 50.0, true), Some(2 * GB + 2 * HELD_BACK), "larger than its source");
        assert_eq!(remaining(Some(GB), 400, 25.0, true), Some(GB - 400), "nearly all of it still in memory");
        assert_eq!(remaining(Some(10 * GB), 0, 80.0, false), Some(10 * GB), "first of two passes");
        assert_eq!(remaining(None, GB, 100.0, true), Some(HELD_BACK));
        assert_eq!(remaining(None, 0, 0.0, true), None);
    }

    #[test]
    fn jobs_on_one_drive_add_up() {
        let need = |dir: &str, gb: u64| Need { dir: dir.into(), bytes: gb * GB };
        let drive = |d: &Path| match d.to_str().unwrap() {
            "/a" | "/a/sub" => Some(("1".to_string(), 10 * GB)),
            "/b" => Some(("2".to_string(), 3 * GB)),
            _ => None,
        };
        assert_eq!(shortages(&[need("/a", 6), need("/b", 3), need("/gone", 999)], drive), []);
        assert_eq!(
            shortages(&[need("/a", 6), need("/b", 3), need("/a/sub", 5)], drive),
            [Shortage { dir: "/a".into(), needed: 11 * GB, free: 10 * GB }]
        );
        assert_eq!(shortages(&[need("/a", 11), need("/b", 4)], drive).len(), 2);
    }

    #[test]
    fn folders_that_do_not_exist_yet_belong_to_their_parent() {
        let tmp = std::env::temp_dir();
        let (id, free) = drive(&tmp).unwrap();
        assert!(free > 0);
        assert_eq!(drive(&tmp.join("hbgui-none").join("deeper")).unwrap().0, id);
        assert_eq!(drive(Path::new("")), None);
        #[cfg(target_os = "linux")]
        assert_eq!(drive(Path::new("/proc")), None, "no size to speak of");
    }

    /// Compares the estimates with a real encode, before and while it runs.
    #[test]
    #[ignore]
    fn estimates_match_a_real_encode() {
        use std::collections::HashMap;
        use tauri::Manager;

        let sample = std::env::var("HB_SAMPLE").expect("set HB_SAMPLE to a short video file");
        let dir = std::env::temp_dir().join(format!("hbgui-space-{}", uuid::Uuid::new_v4()));
        let cfg = Config { output_dir: Some(dir.to_string_lossy().into_owned()), ..Config::default() };
        let app = tauri::test::mock_builder()
            .manage(crate::AppState {
                config: Mutex::new(cfg.clone()),
                ..Default::default()
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let settings = AdvancedSettings {
            encoder: "x264".into(),
            encoder_preset: "ultrafast".into(),
            rate_control: "bitrate".into(),
            bitrate: 16_000,
            extra_flags: "--multi-pass".into(),
            ..Default::default()
        };
        let cli_path = crate::cli::require_cli().unwrap();
        let secs = tauri::async_runtime::block_on(crate::cli::scan(&cli_path, &sample)).unwrap().duration_secs;
        let trimmed = SourceEdit { start: Some(1.0), ..Default::default() };
        let (edits, durations) = (HashMap::from([(sample.clone(), trimmed)]), HashMap::from([(sample.clone(), secs)]));
        crate::queue::enqueue(app.handle(), vec![sample], String::new(), Some(settings), edits, &durations).unwrap();
        let job = || app.state::<crate::AppState>().queue.lock().unwrap().jobs[0].clone();
        let before = job_need(&cfg, &job()).unwrap().bytes;
        let mut during = Vec::new();
        while matches!(job().status, Status::Queued | Status::Running) {
            let j = job();
            if let (true, Some(n)) = (j.progress > 0.0, job_need(&cfg, &j)) {
                let written = j.output.as_deref().and_then(size).unwrap_or(0);
                during.push((j.last_pass, j.progress as u32, written + n.bytes));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let actual = job().output_size.expect("encoded") as f64;
        during.dedup_by_key(|d| (d.0, d.1 / 10));
        println!("actual {actual}, before {before}, during {during:?}");
        assert!((before as f64 / actual - 1.0).abs() < 0.25);
        assert!(during.iter().any(|d| !d.0), "first pass seen");
        for (_, _, total) in during {
            assert!((0.6..1.4).contains(&(total as f64 / actual)), "{total}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
