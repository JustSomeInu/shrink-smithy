//! How much space a whole list of videos would save, before anything is encoded:
//! short pieces of some of them are encoded with the current settings, spread over
//! the list, and the others are worked out from those most like them.

use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::sync::Notify;

use crate::{
    advanced::AdvancedSettings,
    cli::{self, MediaInfo},
    edit::{self, SourceEdit},
    failure, fit,
    queue::{self, How, Outcome},
    sample, AppState,
};

pub const EVT_SAVINGS: &str = "savings-progress";
/// Videos measured in one go. More only makes the wait longer.
pub const MOST: usize = 12;
/// Several short pieces tell more about a video than a long one.
const PIECES: usize = 3;
const PIECE_SECS: f64 = 10.0;
/// How output bitrate follows source bitrate where only one side is known: between
/// "the same whatever the source" (0) and "always the same share" (1).
const SLOPE: f64 = 0.5;

/// A video of the list.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Source {
    pub media: MediaInfo,
    #[serde(default)]
    pub edit: Option<SourceEdit>,
    /// What was found out about it with the current settings.
    #[serde(default)]
    pub measured: Option<Measured>,
}

/// What encoding a whole video would give and take, projected from its pieces.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Measured {
    pub size: f64,
    pub secs: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub path: String,
    /// Videos finished in this run, and how many it takes.
    pub done: usize,
    pub of: usize,
    /// Percent of the whole run.
    pub progress: f64,
    /// Set once the video is finished.
    pub measured: Option<Measured>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Total {
    pub before: f64,
    pub after: f64,
    pub secs: f64,
    /// Videos measured, and those that `before` and `after` are about.
    pub measured: usize,
    pub videos: usize,
}

impl Source {
    /// Seconds that would be encoded; None when the length is unknown.
    fn length(&self) -> Option<f64> {
        let d = self.media.duration_secs;
        let secs = self.edit.as_ref().map_or(d, |e| e.range(d).1);
        (d.is_finite() && secs > 0.0 && self.media.size_bytes > 0).then_some(secs)
    }

    /// Logarithm of the bytes per second.
    fn rate(&self) -> f64 {
        (self.media.size_bytes as f64 / self.media.duration_secs).ln()
    }
}

/// `(start, length)` of the pieces of a video that are encoded: one from the middle
/// of each third, or all of a short one.
fn pieces(length: f64) -> Vec<(f64, f64)> {
    let part = length / PIECES as f64;
    if part <= PIECE_SECS {
        return vec![(0.0, length)];
    }
    (0..PIECES).map(|i| ((part * i as f64 + (part - PIECE_SECS) / 2.0).floor(), PIECE_SECS)).collect()
}

/// The videos to measure next. In the order of their bitrate, each is as far from
/// those already measured as possible, counted in bytes, so that large files, which
/// decide about the total, are more likely to be measured themselves.
fn pick(sources: &[Source], most: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..sources.len()).filter(|i| sources[*i].length().is_some()).collect();
    order.sort_by(|a, b| sources[*a].rate().total_cmp(&sources[*b].rate()));
    let mut at = 0.0;
    let places: Vec<(usize, f64)> = order
        .into_iter()
        .map(|i| {
            let size = sources[i].media.size_bytes as f64;
            at += size;
            (i, at - size / 2.0)
        })
        .collect();
    let mut known: Vec<f64> = places.iter().filter(|(i, _)| sources[*i].measured.is_some()).map(|p| p.1).collect();
    let mut open: Vec<(usize, f64)> = places.into_iter().filter(|(i, _)| sources[*i].measured.is_none()).collect();
    let mut picked = Vec::new();
    while picked.len() < most && !open.is_empty() {
        let score = |place: f64| match known.iter().map(|k| (k - place).abs()).reduce(f64::min) {
            Some(distance) => distance,
            None => -(place - at / 2.0).abs(), // the first one from the middle
        };
        let next = (0..open.len()).max_by(|a, b| score(open[*a].1).total_cmp(&score(open[*b].1))).unwrap();
        let (i, place) = open.swap_remove(next);
        known.push(place);
        picked.push(i);
    }
    picked
}

/// The value at `x` on a line through the neighbours among `known`, which is sorted
/// by x; beyond its ends it goes on with `SLOPE`.
fn between(known: &[(f64, f64)], x: f64) -> Option<f64> {
    let below = known.iter().rev().find(|k| k.0 <= x);
    let above = known.iter().find(|k| k.0 >= x);
    Some(match (below, above) {
        (Some(a), Some(b)) if (b.0 - a.0).abs() < 1e-9 => (a.1 + b.1) / 2.0,
        (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0),
        (Some(a), None) | (None, Some(a)) => a.1 + SLOPE * (x - a.0),
        (None, None) => return None,
    })
}

/// Adds up the whole list; None as long as nothing was measured. Videos of unknown
/// length are left out. `most` is the size no file may exceed.
pub fn total(sources: &[Source], most: Option<f64>) -> Option<Total> {
    let known = |value: fn(&Measured) -> f64| {
        let mut line: Vec<(f64, f64)> = sources
            .iter()
            .filter_map(|s| Some((s.rate(), (value(&s.measured?).max(1e-6) / s.length()?).ln())))
            .collect();
        line.sort_by(|a, b| a.0.total_cmp(&b.0));
        line
    };
    let (sizes, times) = (known(|m| m.size), known(|m| m.secs));
    let mut sum = Total::default();
    for s in sources {
        let Some(length) = s.length() else { continue };
        let m = match s.measured {
            Some(m) => m,
            None => Measured {
                size: between(&sizes, s.rate())?.exp() * length,
                secs: between(&times, s.rate())?.exp() * length,
            },
        };
        sum.before += s.media.size_bytes as f64;
        sum.after += most.map_or(m.size, |most| m.size.min(most));
        sum.secs += m.secs;
        sum.measured += usize::from(s.measured.is_some());
        sum.videos += 1;
    }
    (sum.measured > 0).then_some(sum)
}

/// Measures some of `sources` and reports each through `EVT_SAVINGS`. Returns what
/// went wrong with single videos; cancelling just ends it early.
pub async fn run<R: Runtime>(
    app: &AppHandle<R>,
    sources: Vec<Source>,
    preset: String,
    settings: Option<AdvancedSettings>,
) -> Result<Vec<String>, String> {
    if let Some(s) = &settings {
        edit::check_no_range_flags(&s.extra_flags, "a test encode")?;
    }
    let (cancel, dir) = sample::begin(app)?;
    let result = async {
        std::fs::create_dir_all(&dir).map_err(|e| format!("test folder {}: {e}", dir.display()))?;
        let picked = pick(&sources, MOST);
        let mut errors = Vec::new();
        for (done, i) in picked.iter().enumerate() {
            let path = &sources[*i].media.path;
            let report = |done: usize, part: f64, measured| {
                let progress = (done as f64 + part) * 100.0 / picked.len() as f64;
                let _ = app.emit(EVT_SAVINGS, Progress { path: path.clone(), done, of: picked.len(), progress, measured });
            };
            report(done, 0.0, None);
            match measure(app, &dir, &sources[*i], &preset, settings.as_ref(), &cancel, |part| report(done, part, None)).await {
                Ok(Some(m)) => report(done + 1, 0.0, Some(m)),
                Ok(None) => break,
                Err(e) => errors.push(e),
            }
        }
        Ok(errors)
    }
    .await;
    sample::end(app);
    result
}

/// Encodes the pieces of one video; None when cancelled.
async fn measure<R: Runtime>(
    app: &AppHandle<R>,
    dir: &std::path::Path,
    source: &Source,
    preset: &str,
    settings: Option<&AdvancedSettings>,
    cancel: &Arc<Notify>,
    mut on_progress: impl FnMut(f64),
) -> Result<Option<Measured>, String> {
    let state = app.state::<AppState>();
    let cli_path = cli::require_cli()?;
    let cfg = state.config.lock().unwrap().clone();
    let input = &source.media.path;
    let whole = source.edit.clone().unwrap_or_default();
    whole.validate()?;
    let length = source.length().ok_or("the length of this source is unknown, so it cannot be tested")?;
    let how = How { cfg: &cfg, preset, advanced: settings, edit: &whole, software: false };
    let out = queue::output_path(input, Some(&dir.to_string_lossy()), "_savings", how.extension()?);
    let limit = cfg.fit_mb.map(|mb| ((mb * fit::MB) as u64, fit::Try::First, &source.media));
    let (args, _) = how.untrimmed_args(&state, input, &out, limit).await?;
    let encoder = args.iter().position(|a| a == "-e").and_then(|i| args.get(i + 1)).map_or("", String::as_str);

    let pieces = pieces(length);
    let (mut bytes, mut encoding, mut seconds) = (0, 0.0, 0.0);
    for (i, (start, secs)) in pieces.iter().enumerate() {
        let mut args = args.clone();
        let part = if pieces.len() == 1 {
            whole.clone()
        } else {
            let from = whole.start.unwrap_or(0.0) + start;
            SourceEdit { start: Some(from), end: Some(from + secs), ..whole.clone() }
        };
        part.apply(&mut args, "")?;
        let log = failure::SharedLog::default();
        // Only the encoding: opening the file takes as long for a piece as for all of it.
        let mut since: Option<Instant> = None;
        let mut told = Instant::now();
        let outcome = queue::run_encode(&cli_path, &args, &out, "savings", cancel, &log, None, |_| {}, |p| {
            if p.phase == "encoding" {
                since.get_or_insert_with(Instant::now);
                if told.elapsed().as_millis() >= 200 {
                    told = Instant::now();
                    on_progress((i as f64 + p.overall() / 100.0) / pieces.len() as f64);
                }
            }
        })
        .await?;
        match outcome {
            Outcome::Cancelled => return Ok(None),
            Outcome::Failed(_) => return Err(failure::explain(&log.lock().unwrap().text(), input, &out, encoder)),
            Outcome::Done => {}
        }
        bytes += std::fs::metadata(&out).map_err(|e| format!("{}: {e}", out.display()))?.len();
        encoding += since.map_or(0.0, |t| t.elapsed().as_secs_f64());
        seconds += secs;
        let _ = std::fs::remove_file(&out);
    }
    Ok(Some(Measured { size: bytes as f64 / seconds * length, secs: encoding / seconds * length }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A video of `mb` megabytes and `secs` seconds.
    fn video(mb: u64, secs: f64) -> Source {
        Source { media: MediaInfo { size_bytes: mb * 1_000_000, duration_secs: secs, ..Default::default() }, ..Default::default() }
    }

    fn measured(mb: u64, secs: f64, size: f64, time: f64) -> Source {
        Source { measured: Some(Measured { size: size * 1e6, secs: time }), ..video(mb, secs) }
    }

    fn close(a: f64, b: f64) -> bool {
        (a / b - 1.0).abs() < 1e-6
    }

    #[test]
    fn pieces_are_spread_over_the_video() {
        assert_eq!(pieces(90.0), [(10.0, 10.0), (40.0, 10.0), (70.0, 10.0)]);
        assert_eq!(pieces(30.0), [(0.0, 30.0)]);
        assert_eq!(pieces(4.5), [(0.0, 4.5)]);
        for (start, len) in pieces(31.0) {
            assert!(start >= 0.0 && start + len <= 31.0);
        }
    }

    #[test]
    fn picks_are_spread_and_not_repeated() {
        let mut list: Vec<Source> = (1..=9).map(|mb| video(mb * 100, 100.0)).collect();
        let all = pick(&list, 99);
        assert_eq!(all.iter().collect::<std::collections::BTreeSet<_>>().len(), 9);
        let three = pick(&list, 3);
        assert_eq!(three[..], all[..3]);
        assert!(three.contains(&0) && three.contains(&8), "both ends: {three:?}");
        for i in &three {
            list[*i].measured = Some(Measured { size: 1.0, secs: 1.0 });
        }
        assert_eq!(pick(&list, 3), all[3..6], "goes on where it stopped");
        assert!(pick(&[video(100, 0.0)], 3).is_empty(), "unknown length");
        assert!(pick(&[], 3).is_empty());
    }

    #[test]
    fn large_files_are_measured_first() {
        let mut list: Vec<Source> = (0..50).map(|_| video(10, 60.0)).collect();
        list.push(video(40_000, 7200.0));
        assert_eq!(pick(&list, 1), [50]);
    }

    #[test]
    fn measured_videos_are_simply_added_up() {
        let t = total(&[measured(100, 60.0, 40.0, 30.0), measured(50, 60.0, 60.0, 20.0)], None).unwrap();
        assert_eq!(t, Total { before: 150e6, after: 100e6, secs: 50.0, measured: 2, videos: 2 });
    }

    #[test]
    fn the_others_follow_their_neighbours() {
        // The same bitrate and twice the length: twice the size and time.
        let t = total(&[measured(100, 60.0, 40.0, 30.0), video(200, 120.0)], None).unwrap();
        assert!(close(t.after, 120e6) && close(t.secs, 90.0), "{t:?}");
        assert_eq!((t.measured, t.videos), (1, 2));
        // Between two others, on a logarithmic scale.
        let t = total(&[measured(100, 60.0, 40.0, 30.0), measured(400, 60.0, 90.0, 30.0), video(200, 60.0)], None).unwrap();
        assert!(close(t.after, 190e6), "{t:?}");
        // Four times the bitrate of the only one known: twice the output.
        let t = total(&[measured(100, 60.0, 40.0, 30.0), video(400, 60.0)], None).unwrap();
        assert!(close(t.after, 120e6), "{t:?}");
    }

    #[test]
    fn trims_limits_and_unknown_lengths_count() {
        let half = Source { edit: Some(SourceEdit { end: Some(30.0), ..Default::default() }), ..video(100, 60.0) };
        let t = total(&[measured(100, 60.0, 40.0, 30.0), half], None).unwrap();
        assert!(close(t.before, 200e6) && close(t.after, 60e6), "{t:?}");
        let t = total(&[measured(100, 60.0, 40.0, 30.0), video(200, 120.0)], Some(50e6)).unwrap();
        assert!(close(t.after, 90e6), "{t:?}");
        let t = total(&[measured(100, 60.0, 40.0, 30.0), video(999, 0.0)], None).unwrap();
        assert_eq!((t.before, t.videos), (100e6, 1));
        assert_eq!(total(&[video(100, 60.0)], None), None, "nothing measured yet");
        assert_eq!(total(&[], None), None);
    }

    /// Compares the estimate for a folder with encoding all of it:
    /// `HB_FOLDER=/path cargo test -- --ignored a_folder`
    #[test]
    #[ignore]
    fn estimates_match_encoding_a_folder() {
        use std::sync::Mutex;
        use tauri::Listener;

        let folder = std::env::var("HB_FOLDER").expect("set HB_FOLDER to a folder of videos");
        let app = tauri::test::mock_builder()
            .manage(AppState::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let app = app.handle();
        let cli_path = cli::require_cli().unwrap();
        let preset = std::env::var("HB_PRESET").unwrap_or_else(|_| "compact".into());
        let most: usize = std::env::var("HB_MOST").ok().and_then(|m| m.parse().ok()).unwrap_or(MOST);
        tauri::async_runtime::block_on(async {
            let mut list: Vec<Source> = Vec::new();
            for f in cli::expand_paths(&[folder]) {
                list.push(Source { media: cli::scan(&cli_path, &f).await.unwrap(), ..Default::default() });
            }
            let found: Arc<Mutex<Vec<(String, Measured)>>> = Default::default();
            let sink = found.clone();
            app.listen(EVT_SAVINGS, move |e| {
                let v: serde_json::Value = serde_json::from_str(e.payload()).unwrap();
                if let Ok(m) = serde_json::from_value(v["measured"].clone()) {
                    sink.lock().unwrap().push((v["path"].as_str().unwrap().into(), m));
                }
            });
            let since = Instant::now();
            assert_eq!(run(app, list.clone(), preset.clone(), None).await.unwrap(), Vec::<String>::new());
            println!("measured in {:.1?}", since.elapsed());
            let found = found.lock().unwrap().clone();
            assert_eq!(found.len(), list.len().min(MOST));
            let with = |n: usize| {
                let mut list = list.clone();
                for (path, m) in found.iter().take(n) {
                    list.iter_mut().find(|s| s.media.path == *path).unwrap().measured = Some(*m);
                }
                total(&list, None).unwrap()
            };
            let state = app.state::<AppState>();
            assert!(!state.samples.lock().unwrap().is_busy());
            // From all that were measured, and as if only `most` of them had been.
            let (guess, fewer) = (with(MOST), with(most));

            // Cancelling ends it at once and leaves no clips behind.
            let app2 = app.clone();
            let id = app.listen(EVT_SAVINGS, move |_| sample::cancel(&app2.state::<AppState>().samples));
            let since2 = Instant::now();
            assert!(run(app, list.clone(), preset.clone(), None).await.unwrap().is_empty());
            assert!(since2.elapsed().as_secs() < 5);
            app.unlisten(id);
            assert!(!state.samples.lock().unwrap().is_busy());
            let clips = sample::begin(app).unwrap().1;
            sample::end(app);
            assert_eq!(std::fs::read_dir(clips).unwrap().count(), 0);

            let dir = tempfile::tempdir().unwrap();
            let (mut actual, since) = (0, Instant::now());
            for s in &list {
                let out = dir.path().join("out.mp4");
                let cfg = crate::config::Config::default();
                let how = How { cfg: &cfg, preset: &preset, advanced: None, edit: &SourceEdit::default(), software: false };
                let (args, _) = how.args(&state, &s.media.path, &out, None).await.unwrap();
                queue::run_encode(&cli_path, &args, &out, "x", &Notify::new(), &Default::default(), None, |_| {}, |_| {}).await.unwrap();
                let size = std::fs::metadata(&out).unwrap().len();
                let found = found.iter().find(|f| f.0 == s.media.path).map(|f| f.1.size);
                println!("{:<14} {:>9} actual {size:>9} measured {found:?}", s.media.name, s.media.size_bytes);
                actual += size;
            }
            println!("{guess:?}, with {most}: {fewer:?}, actual {actual} in {:.1?}", since.elapsed());
            assert!((guess.after / actual as f64 - 1.0).abs() < 0.15);
            sample::cleanup(&state.samples);
        });
    }
}
