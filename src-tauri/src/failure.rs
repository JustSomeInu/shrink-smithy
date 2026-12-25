//! What HandBrakeCLI wrote during an encode, and why a failed one failed, in
//! plain words.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::space;

/// The start of a log tells the settings, its end the trouble; a very long middle
/// is left out.
const HEAD: usize = 64 * 1024;
const TAIL: usize = 192 * 1024;
const LINE: usize = 4096;
/// Less than this counts as a full drive.
const FULL: u64 = 1024 * 1024;

pub type SharedLog = Arc<Mutex<Log>>;

#[derive(Default)]
pub struct Log {
    head: String,
    tail: VecDeque<String>,
    tail_len: usize,
    left_out: usize,
}

impl Log {
    pub fn push(&mut self, line: &str) {
        let end = (0..=line.len().min(LINE)).rev().find(|i| line.is_char_boundary(*i)).unwrap_or(0);
        let line = &line[..end];
        if self.tail.is_empty() && self.head.len() + line.len() < HEAD {
            self.head.push_str(line);
            self.head.push('\n');
            return;
        }
        self.tail_len += line.len() + 1;
        self.tail.push_back(line.to_string());
        while self.tail_len > TAIL {
            let Some(old) = self.tail.pop_front() else { break };
            self.tail_len -= old.len() + 1;
            self.left_out += 1;
        }
    }

    pub fn text(&self) -> String {
        let mut s = self.head.clone();
        if self.left_out > 0 {
            s.push_str(&format!("[… {} lines left out …]\n", self.left_out));
        }
        for l in &self.tail {
            s.push_str(l);
            s.push('\n');
        }
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    Fine,
    Gone,
    Denied,
}

/// What can be seen from outside after an encode failed.
struct Scene<'a> {
    log: &'a str,
    encoder: &'a str,
    source: Source,
    folder_there: bool,
    free: Option<u64>,
}

/// The number after "errno -" in the line that says the output cannot be opened.
fn open_error(log: &str) -> Option<i32> {
    let at = log.split("avio_open2 failed, errno -").nth(1)?;
    at.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

fn reason(s: &Scene) -> String {
    let has = |words: &[&str]| words.iter().any(|w| s.log.contains(w));
    let folder_gone = || "The output folder is no longer there. Is its drive connected?".to_string();
    match s.source {
        Source::Gone => return "The source file is no longer there. Is its drive connected?".into(),
        Source::Denied => return "No permission to read the source file.".into(),
        Source::Fine => {}
    }
    if has(&["No space left on device"]) || s.free.is_some_and(|f| f < FULL) {
        return "The output drive is full.".into();
    }
    match open_error(s.log) {
        Some(2) => return folder_gone(),
        // Not permitted, no access, read-only file system.
        Some(1 | 13 | 30) => return "No permission to write to the output folder. Choose another one.".into(),
        _ if !s.folder_there => return folder_gone(),
        _ => {}
    }
    if has(&["No title found", "scan thread found 0 valid title"]) {
        return "The source cannot be read. It may be damaged or not a video.".into();
    }
    if has(&["Unknown video codec", "Invalid video codec", "avcodec_open failed", "Failure to initialise thread"]) {
        return format!("The encoder {} does not work on this computer. Choose another one.", s.encoder);
    }
    "HandBrake could not finish this file.".into()
}

/// Looks at the source, the output folder and the log. May block on slow drives.
pub fn explain(log: &str, input: &str, out: &Path, encoder: &str) -> String {
    let source = match std::fs::File::open(input).map_err(|e| e.kind()) {
        Err(ErrorKind::NotFound) => Source::Gone,
        Err(ErrorKind::PermissionDenied) => Source::Denied,
        _ => Source::Fine,
    };
    let dir = out.parent().unwrap_or(out);
    reason(&Scene { log, encoder, source, folder_there: dir.is_dir(), free: space::free_bytes(dir) })
}

/// Why the output folder could not be created.
pub fn no_folder(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => "No permission to create the output folder. Choose another one.",
        ErrorKind::StorageFull => "The output drive is full.",
        _ => "The output folder cannot be created. Is its drive connected?",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why(log: &str) -> String {
        reason(&Scene { log, encoder: "nvenc_h264", source: Source::Fine, folder_there: true, free: Some(u64::MAX) })
    }

    /// The lines are from HandBrakeCLI 1.7.2.
    #[test]
    fn common_failures_are_told_in_plain_words() {
        let full = "ERROR: avformatMux: track 0, av_interleaved_write_frame failed with error 'No space left on device'\nEncode failed (error 4).";
        let encoder = "The encoder nvenc_h264 does not work on this computer. Choose another one.";
        for (log, expected) in [
            ("hb_stream_open: open bad.mp4 failed\nNo title found.", "The source cannot be read. It may be damaged or not a video."),
            (full, "The output drive is full."),
            ("ERROR: avio_open2 failed, errno -2: Could not write to indicated output file.", "The output folder is no longer there. Is its drive connected?"),
            ("ERROR: avio_open2 failed, errno -30\n", "No permission to write to the output folder. Choose another one."),
            ("ERROR: avio_open2 failed, errno -13\n", "No permission to write to the output folder. Choose another one."),
            ("encavcodecInit: avcodec_open failed\nERROR: Failure to initialise thread 'FFMPEG encoder (libavcodec)'", encoder),
            ("ERROR: Unknown video codec (0x10080051)", encoder),
            ("something else", "HandBrake could not finish this file."),
        ] {
            assert_eq!(why(log), expected, "{log}");
        }
    }

    #[test]
    fn files_and_folders_that_are_gone_come_first() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, out) = (tmp.path().join("a.mkv"), tmp.path().join("a.mp4"));
        let log = "No title found.";
        let tell = |out: &Path| explain(log, src.to_str().unwrap(), out, "x265");
        assert!(tell(&out).starts_with("The source file is no longer there"));
        std::fs::write(&src, "x").unwrap();
        assert!(tell(&out).starts_with("The source cannot be read"));
        assert!(tell(&tmp.path().join("gone").join("a.mp4")).starts_with("The output folder is no longer there"));
    }

    #[test]
    fn long_logs_keep_their_start_and_end() {
        let mut l = Log::default();
        for i in 0..20_000 {
            l.push(&format!("line {i} ü{}", "x".repeat(40)));
        }
        l.push(&"ü".repeat(10_000));
        let t = l.text();
        assert!(t.len() < HEAD + TAIL + 100, "{}", t.len());
        assert!(t.starts_with("line 0 ") && t.contains("line 19999 ") && t.contains("lines left out"));
        let mut short = Log::default();
        short.push("a");
        short.push("b");
        assert_eq!(short.text(), "a\nb\n");
    }
}
