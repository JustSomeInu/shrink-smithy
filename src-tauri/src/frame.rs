//! Still frames of a source for the crop and trim view, made by HandBrakeCLI.
//!
//! HandBrakeCLI cannot write images, but it can encode a single VP8 frame, and a
//! VP8 key frame in a small RIFF header is a WebP image any webview shows.

use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::Notify;

use crate::{
    cli, edit,
    queue::{self, Outcome},
    sample, watch, AppState,
};

const MAX_SIDE: &str = "1280";

/// The running request; a newer one replaces it.
pub type SharedFrame = Mutex<Option<Arc<Notify>>>;

fn frame_args(input: &str, output: &str, at: f64) -> Vec<String> {
    let at = edit::pts(at);
    [
        "-i", input, "-o", output, "--json", "-f", "av_mkv", "--no-markers",
        // One preview keeps the scan short; the crop is drawn by the view.
        "--previews", "1:0", "--crop-mode", "none",
        "--start-at", &at, "--stop-at", "pts:1",
        "-e", "VP8", "-q", "12", "--encoder-preset", "veryfast",
        "--non-anamorphic", "--maxWidth", MAX_SIDE, "--maxHeight", MAX_SIDE,
        // WebP colors are always BT.601.
        "--colorspace", "matrix=smpte170m",
        "-a", "none", "-s", "none",
    ]
    .map(String::from)
    .to_vec()
}

/// Which part of the picture a test clip shows, read from HandBrakeCLI's log.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Picture {
    /// top, bottom, left, right; None if the log did not say.
    pub crop: Option<[u32; 4]>,
    /// As HandBrakeCLI takes it, e.g. "angle=90:hflip=0".
    pub rotate: Option<String>,
}

impl Picture {
    pub fn from_log(log: &str) -> Picture {
        let filter = |name: &str| {
            let start = format!("+ {name} (");
            log.lines().rev().find_map(|l| l.split_once(&start)?.1.strip_suffix(')'))
        };
        let crop = filter("Crop and Scale").and_then(|f| {
            let side = |name: &str| f.split(':').find_map(|p| p.strip_prefix(name)?.strip_prefix('=')?.parse().ok());
            Some([side("crop-top")?, side("crop-bottom")?, side("crop-left")?, side("crop-right")?])
        });
        Picture { crop, rotate: filter("Rotate").map(String::from) }
    }
}

/// Frames looked at around the moment to compare. A new frame rate, or a source
/// with frames of unequal length, can move the nearest frame a little.
const NEARBY: f64 = 6.0;

/// `secs` of whole pictures from `at` on, every one a key frame. The full size,
/// so that a detail can be judged.
fn compare_args(input: &str, output: &str, at: f64, secs: f64, picture: Option<&Picture>) -> Vec<String> {
    let (at, secs) = (edit::pts(at), edit::pts(secs));
    let mut args = [
        "-i", input, "-o", output, "--json", "-f", "av_mkv", "--no-markers", "--previews", "1:0",
        "--start-at", &at, "--stop-at", &secs,
        "-e", "VP8", "-q", "4", "--encoder-preset", "veryfast", "-x", "g=1",
        "--non-anamorphic", "--colorspace", "matrix=smpte170m", "-a", "none", "-s", "none",
    ]
    .map(String::from)
    .to_vec();
    match picture {
        None => args.extend(["--crop-mode".into(), "none".into()]),
        Some(p) => {
            if let Some([t, b, l, r]) = p.crop {
                args.extend(["--crop".into(), format!("{t}:{b}:{l}:{r}")]);
            }
            args.extend(p.rotate.iter().map(|r| format!("--rotate={r}")));
        }
    }
    args
}

/// Runs HandBrakeCLI and returns its pictures; None when it was stopped.
async fn stills(args: impl FnOnce(&str) -> Vec<String>, stop: &Notify) -> Result<Option<Vec<Vec<u8>>>, String> {
    let out = std::env::temp_dir().join(format!("{}frame-{}.mkv", watch::TEMP_PREFIX, uuid::Uuid::new_v4()));
    let args = args(&out.to_string_lossy());
    let cli_path = cli::require_cli()?;
    let outcome = queue::run_encode(&cli_path, &args, &out, "frame", stop, &Default::default(), None, |_| {}, |_| {}).await;
    let data = std::fs::read(&out);
    let _ = std::fs::remove_file(&out);
    match outcome? {
        Outcome::Cancelled => Ok(None),
        Outcome::Failed(e) => Err(e),
        Outcome::Done => {
            let data = data.map_err(|e| format!("{}: {e}", out.display()))?;
            let mut found = Vec::new();
            blocks(&data, &mut found);
            let pictures: Vec<_> = found.into_iter().filter_map(webp).collect();
            if pictures.is_empty() {
                return Err("there is no picture at this position".into());
            }
            Ok(Some(pictures))
        }
    }
}

/// Takes the place of the request before.
fn begin<R: Runtime>(app: &AppHandle<R>) -> Arc<Notify> {
    let stop = Arc::new(Notify::new());
    if let Some(old) = app.state::<AppState>().frame.lock().unwrap().replace(stop.clone()) {
        old.notify_one();
    }
    stop
}

/// The frame at `at` seconds as a WebP image; None when a newer request or
/// `cancel` replaced it.
pub async fn grab<R: Runtime>(app: &AppHandle<R>, input: &str, at: f64) -> Result<Option<Vec<u8>>, String> {
    if !at.is_finite() || at < 0.0 {
        return Err("invalid position".into());
    }
    let stop = begin(app);
    let found = stills(|out| frame_args(input, out, at), &stop).await?;
    Ok(found.map(|mut f| f.swap_remove(0)))
}

/// Pictures of a test clip and of its source: first the one `at` seconds into the
/// clip, then those of the source around the same moment, among which the view
/// picks the same one. None when it was replaced or cancelled.
pub async fn compare<R: Runtime>(app: &AppHandle<R>, id: &str, at: f64, fps: f64) -> Result<Option<Vec<Vec<u8>>>, String> {
    if !at.is_finite() || at < 0.0 {
        return Err("invalid position".into());
    }
    let step = if fps.is_finite() && fps > 0.0 { 1.0 / fps.clamp(5.0, 240.0) } else { 0.04 };
    let clip: sample::Clip = app.state::<AppState>().samples.lock().unwrap().get(id).ok_or("this test clip no longer exists")?;
    let stop = begin(app);
    // Half a frame early, so that the frame that belongs to this moment is hit.
    let from = (at - step / 2.0).max(0.0);
    let path = clip.path.to_string_lossy().into_owned();
    let Some(result) = stills(|out| compare_args(&path, out, from, step / 2.0, None), &stop).await? else {
        return Ok(None);
    };
    let first = (clip.start + from - step * NEARBY / 2.0).max(0.0);
    let source = stills(|out| compare_args(&clip.input, out, first, step * NEARBY, Some(&clip.picture)), &stop).await?;
    Ok(source.map(|s| result.into_iter().take(1).chain(s).collect()))
}

/// Several pictures in one answer: each with its length (4 bytes, little endian) in front.
pub fn pack(pictures: &[Vec<u8>]) -> Vec<u8> {
    pictures.iter().flat_map(|p| [&(p.len() as u32).to_le_bytes()[..], p].concat()).collect()
}

pub fn cancel(frame: &SharedFrame) {
    if let Some(stop) = frame.lock().unwrap().take() {
        stop.notify_one();
    }
}

/// Reads a Matroska variable-length number: `(value, its length)`. Sizes drop the
/// length marker, ids keep it.
fn vint(b: &[u8], keep_marker: bool) -> Option<(u64, usize)> {
    let first = *b.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || b.len() < len {
        return None;
    }
    let start = if keep_marker { first as u64 } else { first as u64 & ((1u64 << (8 - len)) - 1) };
    Some((b[1..len].iter().fold(start, |v, x| v << 8 | *x as u64), len))
}

/// The payloads of the media blocks in a Matroska file, as far as it can be read.
fn blocks<'a>(mut b: &'a [u8], found: &mut Vec<&'a [u8]>) -> Option<()> {
    while !b.is_empty() {
        let (id, n) = vint(b, true)?;
        b = &b[n..];
        let (size, n) = vint(b, false)?;
        b = &b[n..];
        // Files that were not finished properly have sizes past the end or unknown.
        let size = usize::try_from(size).unwrap_or(usize::MAX).min(b.len());
        match id {
            // Segment, Cluster, BlockGroup: look inside.
            0x1853_8067 | 0x1F43_B675 | 0xA0 => {
                blocks(&b[..size], found);
            }
            // SimpleBlock, Block: track number, 2 bytes time, 1 byte flags.
            0xA3 | 0xA1 => {
                let (_, n) = vint(b, false)?;
                found.push(b[..size].get(n + 3..)?);
            }
            _ => {}
        }
        b = &b[size..];
    }
    Some(())
}

/// Wraps a VP8 key frame as a WebP file.
fn webp(frame: &[u8]) -> Option<Vec<u8>> {
    let key_frame = frame.first()? & 1 == 0 && frame.get(3..6)? == [0x9d, 0x01, 0x2a];
    if !key_frame {
        return None;
    }
    let len = u32::try_from(frame.len()).ok()?;
    let padded = len.checked_add(len & 1)?;
    let mut out = Vec::with_capacity(padded as usize + 20);
    out.extend(b"RIFF");
    out.extend(padded.checked_add(12)?.to_le_bytes());
    out.extend(b"WEBPVP8 ");
    out.extend(len.to_le_bytes());
    out.extend(frame);
    out.resize(padded as usize + 20, 0);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 11] = [0x10, 0, 0, 0x9d, 0x01, 0x2a, 2, 0, 2, 0, 7];

    fn el(id: &[u8], body: &[u8]) -> Vec<u8> {
        [id, &[0x80 | body.len() as u8], body].concat()
    }

    fn all(b: &[u8]) -> Vec<&[u8]> {
        let mut found = Vec::new();
        blocks(b, &mut found);
        found
    }

    #[test]
    fn finds_every_block_in_simple_blocks_and_groups() {
        let block = [&[0x81, 0, 0, 0x80][..], &KEY].concat();
        for inner in [el(&[0xA3], &block), el(&[0xA0], &el(&[0xA1], &block))] {
            let cluster = el(&[0x1F, 0x43, 0xB6, 0x75], &[el(&[0xE7], &[0]), inner.clone(), inner].concat());
            let info = el(&[0x15, 0x49, 0xA9, 0x66], &[1, 2, 3]);
            let file = [el(&[0x1A, 0x45, 0xDF, 0xA3], &[9; 4]), el(&[0x18, 0x53, 0x80, 0x67], &[info, cluster].concat())];
            assert_eq!(all(&file.concat()), [&KEY[..]; 2]);
        }
        assert!(all(&[]).is_empty());
        assert!(all(&[0x18, 0x53]).is_empty());
        assert!(all(&[0xA3, 0x81, 0x81]).is_empty());
        assert!(all(&[0xA3, 0x80]).is_empty());
    }

    #[test]
    fn wraps_key_frames_only_and_pads_to_even() {
        let w = webp(&KEY).unwrap();
        assert_eq!(w.len(), 32);
        assert_eq!((&w[..4], &w[4..8], &w[8..16]), (&b"RIFF"[..], &24u32.to_le_bytes()[..], &b"WEBPVP8 "[..]));
        assert_eq!(w[16..20], 11u32.to_le_bytes());
        assert_eq!(w[20..31], KEY);
        assert!(webp(&[0x11, 0, 0, 0x9d, 0x01, 0x2a]).is_none());
        assert!(webp(&[]).is_none());
    }

    #[test]
    fn the_log_tells_what_a_clip_shows() {
        let log = "[1] + Crop and Scale (width=8:height=8:crop-top=1:crop-bottom=2:crop-left=3:crop-right=4)\n[1]   + source: 9 * 9";
        assert_eq!(Picture::from_log(log), Picture { crop: Some([1, 2, 3, 4]), rotate: None });
        let turned = Picture::from_log("     + Rotate (angle=90:hflip=1)");
        assert_eq!(turned, Picture { crop: None, rotate: Some("angle=90:hflip=1".into()) });
        let args = compare_args("i", "o", 2.0, 0.24, Some(&Picture { crop: Some([1, 2, 3, 4]), ..turned })).join(" ");
        assert!(args.contains("--start-at pts:180000 --stop-at pts:21600") && args.ends_with("--crop 1:2:3:4 --rotate=angle=90:hflip=1"));
        assert!(compare_args("i", "o", 0.0, 0.02, None).join(" ").ends_with("--crop-mode none"));
    }

    #[test]
    fn packed_pictures_carry_their_length() {
        assert_eq!(pack(&[vec![7], vec![8, 9]]), [1, 0, 0, 0, 7, 2, 0, 0, 0, 8, 9]);
    }
}
