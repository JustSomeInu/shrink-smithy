//! Simple Mode goal presets and their HandBrakeCLI argument mapping.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct PresetInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// The technical side, shown as a tooltip.
    pub detail: &'static str,
    pub container: &'static str,
}

pub const PRESETS: &[PresetInfo] = &[
    PresetInfo {
        id: "balanced",
        name: "Balanced (GPU Fast)",
        description: "Good quality in a much smaller file.",
        detail: "H.265 on the detected hardware encoder. Source resolution, AAC stereo.",
        container: "mp4",
    },
    PresetInfo {
        id: "archive",
        name: "High Quality Archive",
        description: "Best quality, slow. Keeps every track.",
        detail: "10-bit x265 slow, RF 18. Keeps every audio and subtitle track.",
        container: "mkv",
    },
    PresetInfo {
        id: "compact",
        name: "Compact Web / Discord",
        description: "Small files for chats and websites, at most 720p.",
        detail: "x264 at max 720p / 30 fps, RF 26, 96 kbps AAC. Web-optimized.",
        container: "mp4",
    },
    PresetInfo {
        id: "h264_1080p",
        name: "1080p Universal H.264",
        description: "Plays on practically any device, at most 1080p.",
        detail: "H.264 High at max 1080p. Plays on practically anything.",
        container: "mp4",
    },
    PresetInfo {
        id: "smallest",
        name: "Smallest file",
        description: "Much smaller still, but takes longer. Older devices may not play it.",
        detail: "10-bit AV1 (SVT-AV1), RF 34, speed 6. Source resolution, 96 kbps AAC stereo.",
        container: "mp4",
    },
];

pub fn find(id: &str) -> Option<&'static PresetInfo> {
    PRESETS.iter().find(|p| p.id == id)
}

#[derive(Clone, Copy)]
enum Tier {
    Archive,
    High,
    Balanced,
    Compact,
}

/// Constant-quality value for an encoder family. Scales differ:
/// x264/x265 RF and NVENC/QSV/VCE CQ are lower-is-better (0–51),
/// VideoToolbox and Media Foundation quality is higher-is-better (0–100).
fn quality(encoder: &str, tier: Tier) -> &'static str {
    use Tier::*;
    let fam = encoder.split('_').next().unwrap_or("");
    match (fam, tier) {
        ("vt" | "mf", Archive) => "75",
        ("vt" | "mf", High) => "65",
        ("vt" | "mf", Balanced) => "58",
        ("vt" | "mf", Compact) => "45",
        ("nvenc" | "vce" | "qsv" | "vaapi", Archive) => "19",
        ("nvenc" | "vce" | "qsv" | "vaapi", High) => "22",
        ("nvenc" | "vce" | "qsv" | "vaapi", Balanced) => "26",
        ("nvenc" | "vce" | "qsv" | "vaapi", Compact) => "30",
        (_, Archive) => "18",
        (_, High) => "20",
        (_, Balanced) => "22",
        (_, Compact) => "26",
    }
}

fn is_h264(e: &str) -> bool {
    e.contains("h264") || e.starts_with("x264")
}
fn is_h265(e: &str) -> bool {
    e.contains("h265") || e.starts_with("x265")
}
fn is_av1(e: &str) -> bool {
    e.contains("av1")
}

/// Quality for the smallest file. Every AV1 encoder counts differently.
fn av1_quality(encoder: &str) -> &'static str {
    match encoder.split('_').next().unwrap_or("") {
        "svt" => "34",
        "nvenc" => "36",   // 1–63
        "vce" => "130",    // 0–255
        "mf" | "vt" => "45", // 0–100, higher is better
        _ => "30",         // 0–51
    }
}

/// Encoders the presets should use, after applying the user's override.
#[derive(Debug, Clone)]
pub struct EncoderChoice {
    pub h265: String,
    pub h264: String,
    /// Any explicit override (may be a non-H.26x codec such as svt_av1).
    pub override_encoder: Option<String>,
    pub available: Vec<String>,
}

impl EncoderChoice {
    pub fn new(h265: &str, h264: &str, override_encoder: Option<&str>, available: Vec<String>) -> Self {
        let mut c = EncoderChoice {
            h265: h265.into(),
            h264: h264.into(),
            override_encoder: None,
            available,
        };
        if let Some(o) = override_encoder.filter(|o| c.available.iter().any(|a| a == o)) {
            if is_h265(o) {
                c.h265 = o.into();
            } else if is_h264(o) {
                c.h264 = o.into();
            }
            c.override_encoder = Some(o.into());
        }
        c
    }
    fn has(&self, e: &str) -> bool {
        self.available.iter().any(|a| a == e)
    }
}

/// Builds the full argument list (excluding the program name).
pub fn build_args(preset_id: &str, input: &str, output: &str, enc: &EncoderChoice) -> Result<Vec<String>, String> {
    let mut a: Vec<String> = vec!["-i".into(), input.into(), "-o".into(), output.into(), "--json".into()];
    let mut push = |xs: &[&str]| a.extend(xs.iter().map(|s| s.to_string()));

    match preset_id {
        "balanced" => {
            let e = enc.override_encoder.clone().unwrap_or_else(|| enc.h265.clone());
            push(&["-f", "av_mp4", "-e", &e, "-q", quality(&e, Tier::Balanced)]);
            if e.starts_with("x26") {
                push(&["--encoder-preset", "fast"]);
            }
            push(&["-E", "av_aac", "-B", "160", "--mixdown", "stereo", "--optimize"]);
        }
        "archive" => {
            let e = if enc.has("x265_10bit") { "x265_10bit" } else { "x265" };
            push(&["-f", "av_mkv", "-e", e, "-q", quality(e, Tier::Archive), "--encoder-preset", "slow"]);
            push(&["--all-audio", "-E", "copy", "--audio-fallback", "av_aac"]);
            push(&["--all-subtitles", "--markers"]);
        }
        "compact" => {
            push(&["-f", "av_mp4", "-e", "x264", "-q", quality("x264", Tier::Compact)]);
            push(&["--encoder-preset", "faster", "--maxWidth", "1280", "--maxHeight", "720"]);
            push(&["-r", "30", "--pfr", "-E", "av_aac", "-B", "96", "--mixdown", "stereo", "--optimize"]);
        }
        "h264_1080p" => {
            let e = enc.h264.clone();
            push(&["-f", "av_mp4", "-e", &e, "-q", quality(&e, Tier::High)]);
            if e.starts_with("x264") {
                push(&["--encoder-preset", "medium", "--encoder-profile", "high", "--encoder-level", "4.1"]);
            }
            push(&["--maxWidth", "1920", "--maxHeight", "1080"]);
            push(&["-E", "av_aac", "-B", "160", "--mixdown", "stereo", "--optimize"]);
        }
        "smallest" => {
            // Only an encoder that makes AV1 can take the place of SVT-AV1 here.
            let own = enc.override_encoder.as_deref().filter(|e| is_av1(e));
            let e = own.unwrap_or(if enc.has("svt_av1_10bit") { "svt_av1_10bit" } else { "svt_av1" });
            push(&["-f", "av_mp4", "-e", e, "-q", av1_quality(e)]);
            if e.starts_with("svt") {
                push(&["--encoder-preset", "6"]);
            }
            push(&["-E", "av_aac", "-B", "96", "--mixdown", "stereo", "--optimize"]);
        }
        other => return Err(format!("unknown preset '{other}'")),
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(o: Option<&str>) -> EncoderChoice {
        let av = ["x264", "x265", "x265_10bit", "vt_h264", "vt_h265", "svt_av1"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        EncoderChoice::new("vt_h265", "vt_h264", o, av)
    }

    fn arg_after(args: &[String], flag: &str) -> String {
        let i = args.iter().position(|a| a == flag).unwrap();
        args[i + 1].clone()
    }

    #[test]
    fn balanced_uses_hardware_h265_with_vt_quality_scale() {
        let a = build_args("balanced", "in.mov", "out.mp4", &choice(None)).unwrap();
        assert_eq!(arg_after(&a, "-e"), "vt_h265");
        assert_eq!(arg_after(&a, "-q"), "58");
        assert!(a.contains(&"--json".to_string()));
    }

    #[test]
    fn override_replaces_balanced_encoder() {
        let a = build_args("balanced", "i", "o", &choice(Some("svt_av1"))).unwrap();
        assert_eq!(arg_after(&a, "-e"), "svt_av1");
        let a = build_args("h264_1080p", "i", "o", &choice(Some("x264"))).unwrap();
        assert_eq!(arg_after(&a, "-e"), "x264");
        assert_eq!(arg_after(&a, "--encoder-profile"), "high");
    }

    #[test]
    fn override_not_compiled_is_ignored() {
        let a = build_args("balanced", "i", "o", &choice(Some("nvenc_h265"))).unwrap();
        assert_eq!(arg_after(&a, "-e"), "vt_h265");
    }

    #[test]
    fn archive_is_10bit_mkv_with_all_tracks() {
        let a = build_args("archive", "i", "o", &choice(None)).unwrap();
        assert_eq!(arg_after(&a, "-e"), "x265_10bit");
        assert_eq!(arg_after(&a, "-f"), "av_mkv");
        assert!(a.contains(&"--all-audio".to_string()));
    }

    #[test]
    fn smallest_is_av1_whatever_else_is_chosen() {
        let with = |o: Option<&str>| {
            let av = ["x265", "svt_av1", "svt_av1_10bit", "nvenc_av1", "nvenc_h265"].map(String::from).to_vec();
            build_args("smallest", "i", "o", &EncoderChoice::new("nvenc_h265", "x264", o, av)).unwrap()
        };
        let a = with(None);
        assert_eq!((arg_after(&a, "-e").as_str(), arg_after(&a, "-q").as_str()), ("svt_av1_10bit", "34"));
        assert_eq!(arg_after(&a, "--encoder-preset"), "6");
        assert_eq!(arg_after(&with(Some("nvenc_h265")), "-e"), "svt_av1_10bit");
        let a = with(Some("nvenc_av1"));
        assert_eq!((arg_after(&a, "-e").as_str(), arg_after(&a, "-q").as_str()), ("nvenc_av1", "36"));
        assert!(!a.contains(&"--encoder-preset".to_string()), "speeds are named differently there");
        assert_eq!(arg_after(&build_args("smallest", "i", "o", &choice(None)).unwrap(), "-e"), "svt_av1");
    }

    #[test]
    fn unknown_preset_errors() {
        assert!(build_args("nope", "i", "o", &choice(None)).is_err());
    }
}
