//! Locating HandBrakeCLI and running one-shot commands (help, scan).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::jsonblock;

#[cfg(windows)]
const EXE: &str = "HandBrakeCLI.exe";
#[cfg(not(windows))]
const EXE: &str = "HandBrakeCLI";

/// Sidecar directory first (Tauri places externalBin next to the app
/// executable, without the target-triple suffix), then Homebrew prefixes, then PATH.
pub fn resolve_cli() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(EXE));
        }
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin").join(EXE));
    candidates.push(PathBuf::from("/usr/local/bin").join(EXE));
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|d| d.join(EXE)));
    }
    candidates.into_iter().find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

pub fn require_cli() -> Result<PathBuf, String> {
    resolve_cli().ok_or_else(|| {
        "HandBrakeCLI not found. Bundle it as a sidecar or install it (brew install handbrake).".into()
    })
}

/// Builds a Command that never goes through a shell and never opens a console window.
pub fn command(cli: &Path) -> Command {
    let mut cmd = Command::new(cli);
    cmd.stdin(Stdio::null());
    #[cfg(target_os = "linux")]
    cmd.envs(crate::linux_gpu::env(cli));
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Runs `HandBrakeCLI --help` and returns stdout+stderr combined.
pub async fn help_text(cli: &Path) -> Result<String, String> {
    let out = command(cli)
        .arg("--help")
        .output()
        .await
        .map_err(|e| format!("failed to run HandBrakeCLI --help: {e}"))?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push('\n');
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(s)
}

/// Extracts the encoder names listed under `-e, --encoder <string>` in --help.
pub fn parse_encoders(help: &str) -> Vec<String> {
    parse_option_list(help, "--encoder <string>")
}

/// Extracts the single-word values listed under the --help line containing `marker`
/// (e.g. `--aencoder <string>`, `--mixdown <string>`).
pub fn parse_option_list(help: &str, marker: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_list = false;
    for line in help.lines() {
        if !in_list {
            if line.contains(marker) {
                in_list = true;
            }
            continue;
        }
        let t = line.trim();
        if t.is_empty() || t.starts_with('-') || t.contains(' ') || t.starts_with('"') {
            break;
        }
        out.push(t.to_string());
    }
    out
}

/// Runs HandBrakeCLI with args and returns stdout+stderr (several list commands
/// print to stderr).
async fn run_combined(cli: &Path, args: &[&str]) -> Result<String, String> {
    let out = command(cli)
        .args(args)
        .output()
        .await
        .map_err(|e| format!("failed to run HandBrakeCLI {}: {e}", args.join(" ")))?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push('\n');
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(s)
}

/// Built-in presets from `HandBrakeCLI -z`.
pub async fn builtin_presets(cli: &Path) -> Result<Vec<crate::advanced::PresetEntry>, String> {
    let text = run_combined(cli, &["-z"]).await?;
    Ok(crate::advanced::parse_preset_list(&text))
}

/// Exports one preset (built-in, or from an imported file) through HandBrakeCLI so
/// we get a normalized, current-version preset JSON. Returns that preset object.
pub async fn export_preset(cli: &Path, name: &str, import_file: Option<&str>) -> Result<serde_json::Value, String> {
    let tmp = std::env::temp_dir().join(format!("hbgui-preset-{}.json", uuid::Uuid::new_v4()));
    let tmp_s = tmp.to_string_lossy().into_owned();
    let mut args: Vec<&str> = Vec::new();
    if let Some(f) = import_file {
        args.extend(["--preset-import-file", f]);
    }
    args.extend(["-Z", name, "--preset-export", name, "--preset-export-file", &tmp_s]);
    let log = run_combined(cli, &args).await?;
    let text = std::fs::read_to_string(&tmp).map_err(|_| {
        let hint = log.lines().filter(|l| l.contains("rror") || l.contains("Invalid")).last().unwrap_or("");
        format!("could not load preset '{name}'. {hint}")
    })?;
    let _ = std::fs::remove_file(&tmp);
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("bad preset JSON: {e}"))?;
    let mut cur = &v["PresetList"][0];
    while cur["Folder"].as_bool().unwrap_or(false) {
        cur = &cur["ChildrenArray"][0];
    }
    if cur.is_null() {
        return Err(format!("preset '{name}' not found"));
    }
    Ok(cur.clone())
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct EncoderOptions {
    pub presets: Vec<String>,
    pub tunes: Vec<String>,
    pub profiles: Vec<String>,
    pub levels: Vec<String>,
}

fn parse_value_list(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_list = false;
    for line in text.lines() {
        if line.starts_with("Available --encoder-") {
            in_list = true;
            continue;
        }
        if in_list {
            let t = line.trim();
            if line.starts_with("    ") && !t.is_empty() && !t.contains(' ') {
                out.push(t.to_string());
            } else if !t.is_empty() {
                break;
            }
        }
    }
    out
}

/// Valid --encoder-preset/tune/profile/level values for one encoder.
pub async fn encoder_options(cli: &Path, encoder: &str) -> Result<EncoderOptions, String> {
    let (a1, a2, a3, a4) = (
        ["--encoder-preset-list", encoder],
        ["--encoder-tune-list", encoder],
        ["--encoder-profile-list", encoder],
        ["--encoder-level-list", encoder],
    );
    let (p, t, pr, l) = tokio::join!(
        run_combined(cli, &a1),
        run_combined(cli, &a2),
        run_combined(cli, &a3),
        run_combined(cli, &a4),
    );
    Ok(EncoderOptions {
        presets: parse_value_list(&p?),
        tunes: parse_value_list(&t?),
        profiles: parse_value_list(&pr?),
        levels: parse_value_list(&l?),
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AudioTrack {
    pub index: u32,
    pub description: String,
    pub language: String,
    pub codec: String,
    pub channels: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubtitleTrack {
    pub index: u32,
    pub description: String,
    pub language: String,
    /// Made of pictures (DVD, Blu-ray) rather than text.
    #[serde(default)]
    pub picture: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaInfo {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub duration_secs: f64,
    pub width: u64,
    pub height: u64,
    pub fps: f64,
    /// What automatic cropping would remove: top, bottom, left, right.
    pub crop: [u32; 4],
    pub video_codec: String,
    pub container: String,
    pub audio_tracks: Vec<AudioTrack>,
    pub subtitle_tracks: Vec<SubtitleTrack>,
}

pub async fn scan(cli: &Path, path: &str) -> Result<MediaInfo, String> {
    let out = command(cli)
        .args(["-i", path, "--scan", "--json"])
        .output()
        .await
        .map_err(|e| format!("failed to run scan: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let set = jsonblock::parse_all(&stdout)
        .into_iter()
        .find(|b| b.label == "JSON Title Set")
        .ok_or_else(|| "scan produced no title set".to_string())?;
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    media_info_from_title_set(path, size, &set.value)
}

pub fn media_info_from_title_set(
    path: &str,
    size_bytes: u64,
    set: &serde_json::Value,
) -> Result<MediaInfo, String> {
    let titles = set["TitleList"].as_array().cloned().unwrap_or_default();
    let main = set["MainFeature"].as_i64().unwrap_or(-1);
    let t = titles
        .iter()
        .find(|t| t["Index"].as_i64() == Some(main))
        .or_else(|| titles.first())
        .ok_or_else(|| "no video titles found (unsupported or corrupt file?)".to_string())?;

    let d = &t["Duration"];
    let duration_secs = d["Hours"].as_f64().unwrap_or(0.0) * 3600.0
        + d["Minutes"].as_f64().unwrap_or(0.0) * 60.0
        + d["Seconds"].as_f64().unwrap_or(0.0);
    // The parts above are whole seconds; ticks of the 90 kHz clock are exact.
    let duration_secs = d["Ticks"].as_f64().filter(|t| *t > 0.0).map_or(duration_secs, |t| t / 90_000.0);
    let fr = &t["FrameRate"];
    let fps = match (fr["Num"].as_f64(), fr["Den"].as_f64()) {
        (Some(n), Some(d)) if d > 0.0 => n / d,
        _ => 0.0,
    };
    let s = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();

    let audio_tracks = t["AudioList"]
        .as_array()
        .map(|a| {
            a.iter()
                .enumerate()
                .map(|(i, x)| AudioTrack {
                    index: x["TrackNumber"].as_u64().unwrap_or(i as u64 + 1) as u32,
                    description: s(&x["Description"]),
                    language: s(&x["LanguageCode"]),
                    codec: s(&x["CodecName"]),
                    channels: x["ChannelCount"].as_u64().unwrap_or(0) as u32,
                })
                .collect()
        })
        .unwrap_or_default();
    let subtitle_tracks = t["SubtitleList"]
        .as_array()
        .map(|a| {
            a.iter()
                .enumerate()
                .map(|(i, x)| SubtitleTrack {
                    index: x["TrackNumber"].as_u64().unwrap_or(i as u64 + 1) as u32,
                    description: Some(s(&x["Name"]))
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| s(&x["Language"])),
                    language: s(&x["LanguageCode"]),
                    picture: x["Format"] == "bitmap",
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(MediaInfo {
        path: path.to_string(),
        name: Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string()),
        size_bytes,
        duration_secs,
        width: t["Geometry"]["Width"].as_u64().unwrap_or(0),
        height: t["Geometry"]["Height"].as_u64().unwrap_or(0),
        fps,
        crop: [0, 1, 2, 3].map(|i| t["Crop"][i].as_u64().unwrap_or(0) as u32),
        video_codec: s(&t["VideoCodec"]),
        container: s(&t["Container"]),
        audio_tracks,
        subtitle_tracks,
    })
}

pub const VIDEO_EXTS: &[&str] =
    &["mp4", "mkv", "mov", "avi", "webm", "m4v", "ts", "m2ts", "mts", "wmv", "flv", "mpg", "mpeg"];

pub fn is_video(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Expands dropped/picked paths: files are kept if they are videos, folders are
/// walked recursively (hidden entries skipped). Output is sorted and de-duplicated.
pub fn expand_paths(paths: &[String]) -> Vec<String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
        if depth > 8 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if p.is_dir() {
                walk(&p, out, depth + 1);
            } else if is_video(&p) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for p in paths {
        let p = PathBuf::from(p);
        if p.is_dir() {
            walk(&p, &mut out, 0);
        } else if p.is_file() && is_video(&p) {
            out.push(p);
        }
    }
    let mut v: Vec<String> = out.into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_encoder_list_from_help() {
        let help = "   -e, --encoder <string>  Select video encoder:\n\
                               svt_av1\n\
                               x264\n\
                               vt_h265\n\
       --encoder-preset <string>\n";
        assert_eq!(parse_encoders(help), vec!["svt_av1", "x264", "vt_h265"]);
    }

    #[test]
    fn parses_audio_encoders_and_encoder_value_lists() {
        let help = "   -E, --aencoder <string> Select audio encoder(s):\n                               ca_aac\n                               copy:aac\n                               opus\n                               copy\n                           \"copy:<type>\" will enable passthru\n";
        assert_eq!(parse_option_list(help, "--aencoder <string>"), vec!["ca_aac", "copy:aac", "opus", "copy"]);
        let list = "[10:00] log\nAvailable --encoder-preset values for 'vt_h265' encoder:\n    speed\n    quality\nHandBrake has exited.\n";
        assert_eq!(parse_value_list(list), vec!["speed", "quality"]);
        assert!(parse_value_list("Available --encoder-tune values for 'vt_h265' encoder:\n").is_empty());
    }

    #[test]
    fn media_info_from_scan_json() {
        let v = serde_json::json!({
            "MainFeature": 0,
            "TitleList": [{
                "Index": 1,
                "Duration": {"Hours": 0, "Minutes": 1, "Seconds": 4},
                "FrameRate": {"Num": 27000000, "Den": 900000},
                "Geometry": {"Width": 640, "Height": 360},
                "Crop": [40, 42, 0, 2],
                "VideoCodec": "h264",
                "Container": "mov,mp4",
                "AudioList": [{"TrackNumber": 1, "Description": "AAC", "LanguageCode": "und", "CodecName": "aac", "ChannelCount": 2}],
                "SubtitleList": []
            }]
        });
        let m = media_info_from_title_set("/x/clip.mp4", 10, &v).unwrap();
        assert_eq!(m.name, "clip.mp4");
        assert_eq!(m.duration_secs, 64.0);
        let mut exact = v.clone();
        exact["TitleList"][0]["Duration"]["Ticks"] = 5_796_000.into();
        assert_eq!(media_info_from_title_set("/x/clip.mp4", 10, &exact).unwrap().duration_secs, 64.4);
        assert_eq!(m.fps, 30.0);
        assert_eq!(m.crop, [40, 42, 0, 2]);
        assert_eq!(m.audio_tracks.len(), 1);
        assert_eq!(m.audio_tracks[0].channels, 2);
    }

    #[test]
    fn video_extension_filter() {
        assert!(is_video(Path::new("a/B.MKV")));
        assert!(is_video(Path::new("a/b.ts")));
        assert!(!is_video(Path::new("a/b.srt")));
    }
}
