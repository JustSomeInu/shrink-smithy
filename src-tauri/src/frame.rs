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
    watch, AppState,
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

/// The frame at `at` seconds as a WebP image; None when a newer request or
/// `cancel` replaced it.
pub async fn grab<R: Runtime>(app: &AppHandle<R>, input: &str, at: f64) -> Result<Option<Vec<u8>>, String> {
    if !at.is_finite() || at < 0.0 {
        return Err("invalid position".into());
    }
    let state = app.state::<AppState>();
    let stop = Arc::new(Notify::new());
    if let Some(old) = state.frame.lock().unwrap().replace(stop.clone()) {
        old.notify_one();
    }
    let out = std::env::temp_dir().join(format!("{}frame-{}.mkv", watch::TEMP_PREFIX, uuid::Uuid::new_v4()));
    let args = frame_args(input, &out.to_string_lossy(), at);
    let cli_path = cli::require_cli()?;
    let outcome = queue::run_encode(&cli_path, &args, &out, "frame", &stop, &Default::default(), None, |_| {}, |_| {}).await?;
    let data = std::fs::read(&out);
    let _ = std::fs::remove_file(&out);
    match outcome {
        Outcome::Cancelled => Ok(None),
        Outcome::Failed(e) => Err(e),
        Outcome::Done => {
            let data = data.map_err(|e| format!("{}: {e}", out.display()))?;
            first_block(&data).and_then(webp).map(Some).ok_or_else(|| "there is no picture at this position".into())
        }
    }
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

/// The payload of the first media block in a Matroska file.
fn first_block(mut b: &[u8]) -> Option<&[u8]> {
    while !b.is_empty() {
        let (id, n) = vint(b, true)?;
        b = &b[n..];
        let (size, n) = vint(b, false)?;
        b = &b[n..];
        // Files that were not finished properly have sizes past the end or unknown.
        let size = usize::try_from(size).unwrap_or(usize::MAX).min(b.len());
        match id {
            // Segment, Cluster, BlockGroup: look inside.
            0x1853_8067 | 0x1F43_B675 | 0xA0 => match first_block(&b[..size]) {
                Some(found) => return Some(found),
                None => b = &b[size..],
            },
            // SimpleBlock, Block: track number, 2 bytes time, 1 byte flags.
            0xA3 | 0xA1 => {
                let (_, n) = vint(b, false)?;
                return b[..size].get(n + 3..);
            }
            _ => b = &b[size..],
        }
    }
    None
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

    #[test]
    fn finds_the_first_block_in_simple_blocks_and_groups() {
        let block = [&[0x81, 0, 0, 0x80][..], &KEY].concat();
        for inner in [el(&[0xA3], &block), el(&[0xA0], &el(&[0xA1], &block))] {
            let cluster = el(&[0x1F, 0x43, 0xB6, 0x75], &[el(&[0xE7], &[0]), inner].concat());
            let info = el(&[0x15, 0x49, 0xA9, 0x66], &[1, 2, 3]);
            let file = [el(&[0x1A, 0x45, 0xDF, 0xA3], &[9; 4]), el(&[0x18, 0x53, 0x80, 0x67], &[info, cluster].concat())];
            assert_eq!(first_block(&file.concat()), Some(&KEY[..]));
        }
        assert_eq!(first_block(&[]), None);
        assert_eq!(first_block(&[0x18, 0x53]), None);
        assert_eq!(first_block(&[0xA3, 0x81, 0x81]), None);
        assert_eq!(first_block(&[0xA3, 0x80]), None);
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
}
