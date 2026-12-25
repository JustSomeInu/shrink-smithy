//! "Fit under a size": turns finished encode settings into ones whose result
//! stays below a number of bytes. The room is shared out between sound and
//! picture; where it is tight, sound and resolution go down as well, because a
//! small sharp picture beats a large smeared one. The finished file is measured,
//! and `next` tells how to try again if it came out too large.

use serde::Serialize;

use crate::{advanced, cli::MediaInfo, edit::SourceEdit};

pub const MB: f64 = 1_000_000.0;
/// Settings that decide the size themselves, so they cannot come as extra flags.
const CONFLICTS: &[&str] = &[
    "-b", "--vb", "-q", "--quality", "-a", "--audio", "--all-audio", "--first-audio", "--audio-lang-list", "-E",
    "--aencoder", "-B", "--ab", "-Q", "--aq", "-6", "--mixdown", "-R", "--arate", "-w", "--width", "-l", "--height",
    "-X", "--maxWidth", "-Y", "--maxHeight", "--no-multi-pass",
];
/// Heights (or widths, for upright video) to choose from.
const SIDES: &[u64] = &[2160, 1440, 1080, 720, 540, 480, 360, 240];
const SOUND: &[u32] = &[160, 128, 96, 64, 48, 32];
/// The least a picture gets, however small the target.
const LEAST_VIDEO: u32 = 40;
/// Below this height on a larger source, or below `Codec::fair`, it looks poor.
const POOR_SIDE: u64 = 480;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Good,
    Poor,
    Impossible,
}

/// Which try this is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Try {
    /// With the quality the user chose if there is plenty of room for it.
    #[default]
    First,
    /// With as much as the room allows.
    Budget,
    /// Once more with this video bitrate.
    Corrected(u32),
}

/// What was made of the settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    pub verdict: Verdict,
    /// The chosen quality should fit by itself, so nothing was changed.
    pub roomy: bool,
    pub video_kbps: u32,
    /// Shorter side of the picture.
    pub side: u64,
    /// The least that would do for this video, in bytes.
    pub least: u64,
}

struct Codec {
    two_pass: bool,
    turbo: bool,
    /// Bits per pixel for an acceptable picture, and for one with nothing to wish for.
    fair: f64,
    plenty: f64,
}

fn codec(name: &str) -> Codec {
    let x26 = name.starts_with("x264") || name.starts_with("x265");
    let low = name.to_lowercase();
    let two_pass = x26 || ["mpeg", "vp8", "vp9", "theora"].iter().any(|c| low.starts_with(c));
    let older = low.contains("264") || low.starts_with("mpeg") || low.starts_with("vp8") || low.starts_with("theora");
    Codec { two_pass, turbo: x26, fair: if older { 0.05 } else { 0.033 }, plenty: if older { 0.25 } else { 0.16 } }
}

fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().rposition(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn remove(args: &mut Vec<String>, flags: &[&str], values: usize) {
    while let Some(i) = args.iter().position(|a| flags.contains(&a.as_str())) {
        args.drain(i..(i + 1 + values).min(args.len()));
    }
}

/// Seconds of the source that are encoded.
fn seconds(m: &MediaInfo, edit: &SourceEdit) -> Result<f64, String> {
    let secs = edit.range(m.duration_secs).1;
    if secs.is_finite() && secs > 0.0 && m.width > 0 && m.height > 0 {
        Ok(secs)
    } else {
        Err("the length of this source is unknown, so it cannot be fitted under a size".into())
    }
}

/// Bytes for the container: an entry per frame of picture and sound.
fn wrapping(secs: f64, fps: f64, sounds: usize) -> f64 {
    20_000.0 + secs * (fps * 14.0 + sounds as f64 * 47.0 * 10.0)
}

/// Changes `args`, a complete command, so that the result is at most `target` bytes.
pub fn apply(args: &mut Vec<String>, target: u64, attempt: Try, m: &MediaInfo, edit: &SourceEdit, extra: &str) -> Result<Plan, String> {
    let flags = advanced::split_flags(extra)?;
    if let Some(f) = flags.iter().find(|t| CONFLICTS.contains(&t.split('=').next().unwrap_or(t))) {
        return Err(format!("a size limit cannot be combined with the extra flag '{f}'"));
    }
    let secs = seconds(m, edit)?;
    let codec = codec(after(args, "-e").unwrap_or_default());
    let fps = after(args, "-r").and_then(|r| r.parse().ok()).unwrap_or(m.fps).clamp(1.0, 240.0);

    // ── What the settings ask for
    let all = args.iter().any(|a| a == "--all-audio");
    let list = |flag: &str| after(args, flag).map(|v| v.split(',').map(String::from).collect::<Vec<_>>()).unwrap_or_default();
    let known = |t: &u32| m.audio_tracks.iter().any(|a| a.index == *t);
    let tracks: Vec<u32> = match after(args, "-a") {
        _ if all => m.audio_tracks.iter().map(|a| a.index).collect(),
        Some(_) => list("-a").iter().filter_map(|t| t.parse().ok()).filter(known).collect(),
        None => m.audio_tracks.iter().map(|a| a.index).take(1).collect(),
    };
    let (rates, encoders) = (list("-B"), list("-E"));
    let mixes = [list("-6"), list("--mixdown")].concat();
    let copied = |i: usize| encoders.get(i).or(encoders.last()).is_some_and(|e| e.starts_with("copy") || e.starts_with("flac"));
    let wanted = |i: usize| match rates.get(i).or(rates.last()).and_then(|r| r.parse().ok()) {
        Some(r) if !copied(i) => r,
        _ => SOUND[0],
    };

    let [t, b, l, r] = edit.crop.unwrap_or(match after(args, "--crop-mode") {
        Some("none") => [0; 4],
        _ => m.crop,
    });
    let (w, h) = (m.width.saturating_sub((l + r).into()).max(2), m.height.saturating_sub((t + b).into()).max(2));
    let limit = |flag: &str| after(args, flag).and_then(|v| v.parse::<f64>().ok()).unwrap_or(f64::MAX);
    let scale = (limit("--maxWidth") / w as f64).min(limit("--maxHeight") / h as f64).min(1.0);
    let source_side = (w.min(h) as f64 * scale) as u64;
    let shape = w.max(h) as f64 / w.min(h) as f64;
    // The eye does not need twice the bits for twice the frames.
    let per_second = |side: u64| side as f64 * side as f64 * shape * if fps > 30.0 { 30.0 + (fps - 30.0) / 2.0 } else { fps };

    // ── Sharing out the room
    let margin = if !codec.two_pass { 0.08 } else if secs < 20.0 { 0.04 } else { 0.015 };
    let room = |sounds: usize| (target as f64 * (1.0 - margin) - wrapping(secs, fps, sounds)) * 8.0 / 1000.0 / secs;
    let floor = *SOUND.last().unwrap();
    // More than one track only where they do not eat up the picture.
    let keep = if tracks.len() > 1 && (tracks.len() as u32 * floor) as f64 > room(tracks.len()) * 0.2 { 1 } else { tracks.len() };
    let rates: Vec<u32> = (0..keep)
        .map(|i| {
            let share = room(keep) * 0.15 / keep as f64;
            let most = wanted(i);
            SOUND.iter().copied().find(|k| *k <= most && f64::from(*k) <= share).unwrap_or(floor.min(most))
        })
        .collect();
    let sound: u32 = rates.iter().sum();
    let left = room(keep) - f64::from(sound);
    let least = ((f64::from(LEAST_VIDEO + if tracks.is_empty() { 0 } else { floor }) * 125.0 * secs + wrapping(secs, fps, keep.min(1)))
        / (1.0 - margin)) as u64;
    let full_sound: u32 = (0..tracks.len()).map(wanted).sum();
    let roomy = room(tracks.len()) - f64::from(full_sound) >= per_second(source_side) * codec.plenty / 1000.0;

    let fair = |side: u64| left * 1000.0 >= per_second(side) * codec.fair;
    let side = std::iter::once(source_side)
        .chain(SIDES.iter().copied().filter(|s| *s < source_side))
        .find(|s| fair(*s))
        .unwrap_or_else(|| source_side.min(*SIDES.last().unwrap()));
    let verdict = if left < f64::from(LEAST_VIDEO) {
        Verdict::Impossible
    } else if !fair(side) || side < source_side.min(POOR_SIDE) {
        Verdict::Poor
    } else {
        Verdict::Good
    };
    let video_kbps = match attempt {
        Try::Corrected(k) => k,
        _ => (left as u32).max(LEAST_VIDEO),
    };
    let plan = Plan { verdict, roomy: roomy && attempt == Try::First, video_kbps, side, least };
    if plan.roomy {
        return Ok(plan);
    }

    // ── New settings
    remove(args, &["-q", "-b"], 1);
    args.extend(["-b".into(), video_kbps.to_string()]);
    if codec.two_pass {
        remove(args, &["--multi-pass", "--turbo"], 0);
        args.push("--multi-pass".into());
        if codec.turbo {
            args.push("--turbo".into());
        }
    }
    if side < source_side {
        remove(args, &["--maxWidth", "--maxHeight"], 1);
        let long = (side as f64 * shape).ceil() as u64;
        let (mw, mh) = if w >= h { (long, side) } else { (side, long) };
        args.extend(["--maxWidth".into(), (mw + mw % 2).to_string(), "--maxHeight".into(), (mh + mh % 2).to_string()]);
    }
    let webm = after(args, "-f") == Some("av_webm");
    let join = |f: &dyn Fn(usize) -> String| (0..keep).map(f).collect::<Vec<_>>().join(",");
    let names = join(&|i| match encoders.get(i).or(encoders.last()) {
        Some(e) if !copied(i) => e.clone(),
        _ => if webm { "opus" } else { "av_aac" }.into(),
    });
    let mix = join(&|i| match (rates[i], mixes.get(i).or(mixes.last())) {
        (..=48, _) => "mono".into(),
        (97.., Some(m)) if !copied(i) => m.clone(),
        _ => "stereo".into(),
    });
    remove(args, &["-a", "-E", "-B", "-6", "--mixdown", "--audio-fallback"], 1);
    remove(args, &["--all-audio"], 0);
    if keep == 0 {
        args.extend(["-a".into(), "none".into()]);
    } else {
        let track = join(&|i| tracks[i].to_string());
        let rate = join(&|i| rates[i].to_string());
        args.extend(["-a", &track, "-E", &names, "-B", &rate, "--mixdown", &mix].map(String::from));
    }
    // Subtitles made of pictures can be larger than the whole target.
    if m.subtitle_tracks.iter().any(|s| s.picture) && args.iter().any(|a| a == "--all-subtitles") {
        remove(args, &["--all-subtitles"], 0);
        let text: Vec<String> = m.subtitle_tracks.iter().filter(|s| !s.picture).map(|s| s.index.to_string()).collect();
        args.extend(["-s".into(), if text.is_empty() { "none".into() } else { text.join(",") }]);
    }
    Ok(plan)
}

/// How to go on when a try came out `size` bytes large; None if that is it.
pub fn next(plan: &Plan, attempt: Try, target: u64, size: u64, m: &MediaInfo, edit: &SourceEdit) -> Option<Try> {
    if size <= target {
        return None;
    }
    match attempt {
        Try::First if plan.roomy => Some(Try::Budget),
        Try::Corrected(_) => None,
        _ => {
            // What was too much comes off the picture, and a little more.
            let secs = seconds(m, edit).ok()?;
            let over = (size as f64 - target as f64 * 0.98) * 8.0 / 1000.0 / secs;
            let kbps = (f64::from(plan.video_kbps) - over).min(f64::from(plan.video_kbps) * 0.97);
            (plan.video_kbps > LEAST_VIDEO).then_some(Try::Corrected((kbps as u32).max(LEAST_VIDEO)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{AudioTrack, SubtitleTrack};

    fn media(secs: f64, w: u64, h: u64, sounds: u32) -> MediaInfo {
        MediaInfo {
            duration_secs: secs,
            width: w,
            height: h,
            fps: 25.0,
            audio_tracks: (1..=sounds).map(|index| AudioTrack { index, ..Default::default() }).collect(),
            ..Default::default()
        }
    }

    fn try_it(cmd: &str, mb: f64, m: &MediaInfo, edit: &SourceEdit, t: Try) -> (Plan, String) {
        let mut args: Vec<String> = cmd.split(' ').map(String::from).collect();
        let plan = apply(&mut args, (mb * MB) as u64, t, m, edit, "").unwrap();
        (plan, args.join(" "))
    }
    fn fit(cmd: &str, mb: f64, m: &MediaInfo) -> (Plan, String) {
        try_it(cmd, mb, m, &SourceEdit::default(), Try::First)
    }

    const X264: &str = "-f av_mp4 -e x264 -q 26 -E av_aac -B 160 --mixdown stereo";

    #[test]
    fn bitrate_comes_from_the_trimmed_length_minus_sound_and_container() {
        let m = media(600.0, 1280, 720, 1);
        let (p, cmd) = fit(X264, 50.0, &m);
        // 50 MB over 600 s are 667 kbps in all.
        assert!((480..560).contains(&p.video_kbps), "{p:?}");
        assert_eq!(p.verdict, Verdict::Good);
        assert!(cmd.contains(&format!("-b {} --multi-pass --turbo", p.video_kbps)) && !cmd.contains("-q"));
        assert!(cmd.ends_with("-a 1 -E av_aac -B 96 --mixdown stereo"), "{cmd}");
        let total = f64::from(p.video_kbps + 96) * 125.0 * 600.0;
        assert!(total < 50.0 * MB * 0.985, "room for the container");
        let half = SourceEdit { start: Some(300.0), ..Default::default() };
        let (q, _) = try_it(X264, 50.0, &m, &half, Try::First);
        assert!(q.video_kbps > p.video_kbps * 2 - 60);
    }

    #[test]
    fn plenty_of_room_changes_nothing_until_it_turns_out_too_large() {
        let m = media(20.0, 1280, 720, 1);
        let (p, cmd) = fit(X264, 100.0, &m);
        assert!(p.roomy);
        assert_eq!(cmd, X264);
        let t = next(&p, Try::First, 100_000_000, 120_000_000, &m, &SourceEdit::default());
        assert_eq!(t, Some(Try::Budget));
        assert!(try_it(X264, 100.0, &m, &SourceEdit::default(), Try::Budget).1.contains("--multi-pass"));
        assert_eq!(next(&p, Try::First, 100, 100, &m, &SourceEdit::default()), None, "exactly as large is fine");
    }

    #[test]
    fn small_targets_lower_resolution_and_sound_and_say_so() {
        let m = media(600.0, 1920, 1080, 1);
        let (p, cmd) = fit(X264, 25.0, &m);
        assert!(p.side < 720 && cmd.contains(&format!("--maxHeight {}", p.side)), "{p:?} {cmd}");
        assert!(cmd.contains("-B 48 --mixdown mono"), "{cmd}");
        assert_eq!(p.verdict, Verdict::Poor);
        assert_eq!(fit(X264, 4.0, &m).0.verdict, Verdict::Impossible);
        let least = fit(X264, 4.0, &m).0.least;
        assert_ne!(fit(X264, least as f64 / MB * 1.02, &m).0.verdict, Verdict::Impossible, "{least}");
        // Upright video is limited the other way round.
        let (p, cmd) = fit(X264, 25.0, &media(600.0, 1080, 1920, 1));
        assert!(cmd.contains(&format!("--maxWidth {} ", p.side)), "{cmd}");
        // A limit of the settings stays where it is the tighter one.
        let (p, _) = fit("-f av_mp4 -e x264 -q 26 --maxWidth 640 --maxHeight 360 -B 96", 50.0, &m);
        assert_eq!(p.side, 360);
    }

    #[test]
    fn every_kind_of_settings_is_understood() {
        let mut m = media(600.0, 1280, 720, 3);
        m.subtitle_tracks = [(1, true), (2, false)].map(|(index, picture)| SubtitleTrack { index, picture, ..Default::default() }).into();
        let archive = "-f av_mkv -e x265_10bit -q 18 --all-audio -E copy --audio-fallback av_aac --all-subtitles --markers";
        let (_, cmd) = fit(archive, 100.0, &m);
        assert!(cmd.contains("-a 1,2,3 -E av_aac,av_aac,av_aac -B 64,64,64 --mixdown stereo,stereo,stereo"), "{cmd}");
        assert!(cmd.contains("--markers") && cmd.ends_with("-s 2") && !cmd.contains("--all") && !cmd.contains("fallback"));
        assert!(fit(archive, 10.0, &m).1.contains("-a 1 -E"), "one track when it gets tight");
        let own = "-f av_webm -e svt_av1 -q 30 -a 2,9 -E opus,copy -B 64,160 -6 mono,stereo -R auto,auto -s none";
        let (_, cmd) = fit(own, 25.0, &m);
        assert!(cmd.contains("-a 2 -E opus -B 32 --mixdown mono") && !cmd.contains("--multi-pass"), "{cmd}");
        assert!(fit("-f av_mp4 -e x264 -b 9000 -a none", 25.0, &m).1.ends_with("-a none"));
        let bad = |extra: &str| apply(&mut vec![], 1_000_000, Try::First, &m, &SourceEdit::default(), extra).is_err();
        assert!(bad("-q 20") && bad("--vb=900") && !bad("--keep-display-aspect"));
        assert!(apply(&mut vec![], 1_000_000, Try::First, &media(0.0, 9, 9, 0), &SourceEdit::default(), "").is_err());
    }

    #[test]
    fn a_result_that_is_too_large_is_tried_once_more_with_less() {
        let m = media(600.0, 1280, 720, 1);
        let e = SourceEdit::default();
        let (p, _) = fit(X264, 25.0, &m);
        let Some(Try::Corrected(k)) = next(&p, Try::First, 25_000_000, 26_000_000, &m, &e) else { panic!() };
        assert!(k < p.video_kbps - 13 && k > p.video_kbps / 2, "{k} {p:?}");
        let (q, cmd) = try_it(X264, 25.0, &m, &e, Try::Corrected(k));
        assert!(cmd.contains(&format!("-b {k} ")) && q.side == p.side);
        assert_eq!(next(&q, Try::Corrected(k), 25_000_000, 25_000_001, &m, &e), None, "then it is reported");
        assert_eq!(next(&p, Try::First, 25_000_000, 24_999_999, &m, &e), None);
    }
}
