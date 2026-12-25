//! Advanced Mode: full encoding settings, their HandBrakeCLI argument mapping,
//! shell-free parsing of extra flags, and HandBrake preset loading.
//!
//! The same `build_args` feeds both the live CLI preview and the queue, so the
//! preview is always the exact command that runs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct BasePreset {
    pub name: String,
    /// Path of an imported `.json` preset file; None for a built-in preset.
    pub import_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AudioOut {
    /// 1-based source track number.
    pub track: u32,
    pub encoder: String,
    pub bitrate: u32,
    pub mixdown: String,
    /// "auto" or kHz, e.g. "48".
    pub samplerate: String,
}

impl Default for AudioOut {
    fn default() -> Self {
        Self { track: 1, encoder: "av_aac".into(), bitrate: 160, mixdown: "stereo".into(), samplerate: "auto".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct SubtitleOut {
    pub track: u32,
    pub burn: bool,
    pub default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct SrtIn {
    pub path: String,
    pub burn: bool,
    pub default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AdvancedSettings {
    // Summary
    pub base_preset: Option<BasePreset>,
    /// av_mp4 | av_mkv | av_webm
    pub container: String,
    pub optimize: bool,
    pub align_av: bool,
    pub markers: bool,
    // Dimensions & filters
    /// source | 2160 | 1080 | 720 | 480
    pub max_res: String,
    /// auto | none | custom
    pub crop_mode: String,
    /// top, bottom, left, right
    pub crop: [u32; 4],
    pub decomb: bool,
    /// off | hqdn3d | nlmeans
    pub denoise: String,
    /// ultralight | light | medium | strong
    pub denoise_strength: String,
    /// off | unsharp | lapsharp
    pub sharpen: String,
    /// ultralight | light | medium | strong | stronger | verystrong
    pub sharpen_strength: String,
    // Video
    pub encoder: String,
    /// quality | bitrate
    pub rate_control: String,
    pub quality: f64,
    /// kbps
    pub bitrate: u32,
    pub encoder_preset: String,
    pub encoder_tune: String,
    pub encoder_profile: String,
    pub encoder_level: String,
    /// source | 60 | 30 | 24 (any HandBrake rate string is accepted)
    pub framerate: String,
    /// pfr | cfr (ignored for source, which is always vfr)
    pub framerate_mode: String,
    pub encoder_options: String,
    // Audio & subtitles
    pub audio: Vec<AudioOut>,
    pub subtitles: Vec<SubtitleOut>,
    pub srt_files: Vec<SrtIn>,
    // Raw flags appended last
    pub extra_flags: String,
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self {
            base_preset: None,
            container: "av_mp4".into(),
            optimize: true,
            align_av: true,
            markers: true,
            max_res: "source".into(),
            crop_mode: "auto".into(),
            crop: [0; 4],
            decomb: false,
            denoise: "off".into(),
            denoise_strength: "medium".into(),
            sharpen: "off".into(),
            sharpen_strength: "medium".into(),
            encoder: "x265".into(),
            rate_control: "quality".into(),
            quality: 22.0,
            bitrate: 6000,
            encoder_preset: String::new(),
            encoder_tune: String::new(),
            encoder_profile: String::new(),
            encoder_level: String::new(),
            framerate: "source".into(),
            framerate_mode: "pfr".into(),
            encoder_options: String::new(),
            audio: vec![AudioOut::default()],
            subtitles: vec![],
            srt_files: vec![],
            extra_flags: String::new(),
        }
    }
}

impl AdvancedSettings {
    pub fn extension(&self) -> &'static str {
        match self.container.as_str() {
            "av_mkv" => "mkv",
            "av_webm" => "webm",
            _ => "mp4",
        }
    }
}

/// Flags that would break the queue (input/output/progress parsing) if passed
/// through "extra flags".
const RESERVED: &[&str] = &[
    "-i", "--input", "-o", "--output", "--json", "--scan", "-t", "--title", "-z", "--preset-list",
    "--preset-export", "--preset-export-file", "--preset-export-description", "-h", "--help", "--version",
];

fn is_reserved(tok: &str) -> bool {
    let flag = tok.split('=').next().unwrap_or(tok);
    RESERVED.contains(&flag)
}

/// Splits a flag string like a POSIX shell would, but without running one:
/// whitespace separates words, '...' is literal, "..." allows \" and \\,
/// and a backslash outside quotes escapes the next character. No expansion,
/// globbing, pipes or substitution of any kind.
pub fn split_flags(input: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => return Err("unclosed single quote in extra flags".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(ch @ ('"' | '\\')) => cur.push(ch),
                            Some(ch) => {
                                cur.push('\\');
                                cur.push(ch);
                            }
                            None => return Err("unclosed double quote in extra flags".into()),
                        },
                        Some(ch) => cur.push(ch),
                        None => return Err("unclosed double quote in extra flags".into()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some(ch) => cur.push(ch),
                    None => return Err("trailing backslash in extra flags".into()),
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    Ok(out)
}

/// Quotes an argument for display so the preview can be pasted into a POSIX shell.
pub fn shell_quote(arg: &str) -> String {
    let safe = !arg.is_empty()
        && arg.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

fn max_dims(res: &str) -> Option<(&'static str, &'static str)> {
    Some(match res {
        "2160" | "2160p" => ("3840", "2160"),
        "1080" | "1080p" => ("1920", "1080"),
        "720" | "720p" => ("1280", "720"),
        "480" | "480p" => ("854", "480"),
        _ => return None,
    })
}

fn csv<T: ToString>(items: impl Iterator<Item = T>) -> String {
    items.map(|x| x.to_string()).collect::<Vec<_>>().join(",")
}

fn validate_token(name: &str, v: &str) -> Result<(), String> {
    if v.chars().any(|c| c.is_whitespace() || c == ',') {
        return Err(format!("{name} '{v}' must not contain spaces or commas"));
    }
    Ok(())
}

/// The text encoding of an .srt file. HandBrakeCLI takes every file for latin1 unless told
/// otherwise, which garbles umlauts in the usual UTF-8.
fn srt_codeset(path: &str) -> &'static str {
    match std::fs::read(path) {
        Ok(text) if std::str::from_utf8(&text).is_ok() => "UTF-8",
        _ => "latin1",
    }
}

pub fn build_args(s: &AdvancedSettings, input: &str, output: &str) -> Result<Vec<String>, String> {
    let mut a: Vec<String> = vec!["-i".into(), input.into(), "-o".into(), output.into(), "--json".into()];
    macro_rules! push { ($($x:expr),* $(,)?) => {{ $( a.push(String::from($x)); )* }} }

    // Base preset first, so every explicit option below overrides it.
    if let Some(p) = s.base_preset.as_ref().filter(|p| !p.name.is_empty()) {
        if let Some(f) = p.import_file.as_deref().filter(|f| !f.is_empty()) {
            push!("--preset-import-file", f);
        }
        push!("-Z", p.name.as_str());
    }

    // ── Summary
    match s.container.as_str() {
        "av_mp4" | "av_mkv" | "av_webm" => push!("-f", s.container.as_str()),
        other => return Err(format!("unsupported container '{other}'")),
    }
    if s.container == "av_mp4" {
        push!(if s.optimize { "--optimize" } else { "--no-optimize" });
    }
    if s.align_av {
        push!("--align-av");
    }
    push!(if s.markers { "--markers" } else { "--no-markers" });

    // ── Dimensions & filters
    if let Some((w, h)) = max_dims(&s.max_res) {
        push!("--maxWidth", w, "--maxHeight", h);
    } else if s.max_res != "source" {
        return Err(format!("unknown max resolution '{}'", s.max_res));
    }
    match s.crop_mode.as_str() {
        "auto" => push!("--crop-mode", "auto"),
        "none" => push!("--crop-mode", "none"),
        "custom" => {
            let [t, b, l, r] = s.crop;
            push!("--crop", format!("{t}:{b}:{l}:{r}"));
        }
        other => return Err(format!("unknown crop mode '{other}'")),
    }
    if s.decomb {
        push!("--comb-detect", "--decomb");
    } else {
        push!("--no-comb-detect", "--no-decomb");
    }
    match s.denoise.as_str() {
        "off" => push!("--no-hqdn3d", "--no-nlmeans"),
        "hqdn3d" => push!("--no-nlmeans", format!("--hqdn3d={}", s.denoise_strength)),
        "nlmeans" => push!("--no-hqdn3d", format!("--nlmeans={}", s.denoise_strength)),
        other => return Err(format!("unknown denoise filter '{other}'")),
    }
    match s.sharpen.as_str() {
        "off" => push!("--no-unsharp", "--no-lapsharp"),
        "unsharp" => push!("--no-lapsharp", format!("--unsharp={}", s.sharpen_strength)),
        "lapsharp" => push!("--no-unsharp", format!("--lapsharp={}", s.sharpen_strength)),
        other => return Err(format!("unknown sharpen filter '{other}'")),
    }

    // ── Video
    if s.encoder.is_empty() {
        return Err("no video encoder selected".into());
    }
    push!("-e", s.encoder.as_str());
    match s.rate_control.as_str() {
        "quality" => push!("-q", format_quality(s.quality)),
        "bitrate" => {
            if s.bitrate == 0 {
                return Err("average bitrate must be above 0 kbps".into());
            }
            push!("-b", s.bitrate.to_string());
        }
        other => return Err(format!("unknown rate control '{other}'")),
    }
    for (flag, v) in [
        ("--encoder-preset", &s.encoder_preset),
        ("--encoder-tune", &s.encoder_tune),
        ("--encoder-profile", &s.encoder_profile),
        ("--encoder-level", &s.encoder_level),
    ] {
        if !v.is_empty() {
            validate_token(flag, v)?;
            push!(flag, v.as_str());
        }
    }
    if s.framerate.is_empty() || s.framerate == "source" {
        push!("--vfr");
    } else {
        push!("-r", s.framerate.as_str());
        push!(if s.framerate_mode == "cfr" { "--cfr" } else { "--pfr" });
    }
    if !s.encoder_options.trim().is_empty() {
        push!("-x", s.encoder_options.trim());
    }

    // ── Audio
    if s.audio.is_empty() {
        push!("-a", "none");
    } else {
        for t in &s.audio {
            validate_token("audio encoder", &t.encoder)?;
            validate_token("mixdown", &t.mixdown)?;
            validate_token("samplerate", &t.samplerate)?;
        }
        push!("-a", csv(s.audio.iter().map(|t| t.track)));
        push!("-E", csv(s.audio.iter().map(|t| t.encoder.as_str())));
        push!("-B", csv(s.audio.iter().map(|t| t.bitrate)));
        push!("-6", csv(s.audio.iter().map(|t| t.mixdown.as_str())));
        push!("-R", csv(s.audio.iter().map(|t| if t.samplerate.is_empty() { "auto" } else { t.samplerate.as_str() })));
        if s.audio.iter().any(|t| t.encoder.starts_with("copy")) {
            push!("--audio-fallback", "av_aac");
        }
    }

    // ── Subtitles (positions in --subtitle-burned/--subtitle-default are 1-based
    // indexes into the -s list, not source track numbers)
    let burns = s.subtitles.iter().filter(|t| t.burn).count() + s.srt_files.iter().filter(|t| t.burn).count();
    if burns > 1 {
        return Err("only one subtitle track can be burned in".into());
    }
    let defaults = s.subtitles.iter().filter(|t| t.default).count() + s.srt_files.iter().filter(|t| t.default).count();
    if defaults > 1 {
        return Err("only one subtitle track can be the default".into());
    }
    if s.subtitles.is_empty() {
        push!("-s", "none");
    } else {
        push!("-s", csv(s.subtitles.iter().map(|t| t.track)));
        if let Some(i) = s.subtitles.iter().position(|t| t.burn) {
            push!(format!("--subtitle-burned={}", i + 1));
        } else {
            push!("--subtitle-burned=none");
        }
        if let Some(i) = s.subtitles.iter().position(|t| t.default) {
            push!(format!("--subtitle-default={}", i + 1));
        }
    }
    if !s.srt_files.is_empty() {
        for f in &s.srt_files {
            if f.path.contains(',') {
                return Err(format!("SRT path cannot contain a comma: {}", f.path));
            }
        }
        push!("--srt-file", csv(s.srt_files.iter().map(|f| f.path.as_str())));
        push!("--srt-codeset", csv(s.srt_files.iter().map(|f| srt_codeset(&f.path))));
        if let Some(i) = s.srt_files.iter().position(|f| f.burn) {
            push!(format!("--srt-burn={}", i + 1));
        }
        if let Some(i) = s.srt_files.iter().position(|f| f.default) {
            push!(format!("--srt-default={}", i + 1));
        }
    }

    // ── Extra flags last, so they override everything above.
    let extra = split_flags(&s.extra_flags)?;
    if let Some(bad) = extra.iter().find(|t| is_reserved(t)) {
        return Err(format!("extra flag '{bad}' is managed by the app and cannot be overridden"));
    }
    a.extend(extra);
    Ok(a)
}

fn format_quality(q: f64) -> String {
    if q.fract() == 0.0 {
        format!("{}", q as i64)
    } else {
        format!("{q:.1}")
    }
}

// ── HandBrake presets ───────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PresetEntry {
    pub category: String,
    pub name: String,
    pub description: String,
}

/// Parses `HandBrakeCLI -z` output: `Category/` at column 0, preset names at
/// 4 spaces, wrapped descriptions at 8 spaces. Log lines (`[..]`) are skipped.
pub fn parse_preset_list(text: &str) -> Vec<PresetEntry> {
    let mut out: Vec<PresetEntry> = Vec::new();
    let mut category = String::new();
    for line in text.lines() {
        if line.starts_with('[') || line.trim().is_empty() || line.contains("HandBrake has exited") {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let t = line.trim();
        if indent == 0 && t.ends_with('/') {
            category = t.trim_end_matches('/').to_string();
        } else if indent == 4 && !category.is_empty() {
            out.push(PresetEntry { category: category.clone(), name: t.to_string(), description: String::new() });
        } else if indent >= 8 {
            if let Some(last) = out.last_mut() {
                if !last.description.is_empty() {
                    last.description.push(' ');
                }
                last.description.push_str(t);
            }
        }
    }
    out
}

/// Collects preset names from a preset JSON file (folders are recursed).
pub fn preset_names_in_file(v: &serde_json::Value) -> Vec<PresetEntry> {
    fn walk(list: &serde_json::Value, category: &str, out: &mut Vec<PresetEntry>) {
        for p in list.as_array().into_iter().flatten() {
            let name = p["PresetName"].as_str().unwrap_or("").to_string();
            if p["Folder"].as_bool().unwrap_or(false) {
                walk(&p["ChildrenArray"], &name, out);
            } else if !name.is_empty() {
                out.push(PresetEntry {
                    category: category.to_string(),
                    name,
                    description: p["PresetDescription"].as_str().unwrap_or("").to_string(),
                });
            }
        }
    }
    let mut out = Vec::new();
    walk(&v["PresetList"], "Imported", &mut out);
    out
}

/// Maps an exported HandBrake preset (one entry of `PresetList`) onto our settings
/// so the UI shows what the preset does. Fields we do not model stay as in `base`.
pub fn settings_from_preset(p: &serde_json::Value, mut base: AdvancedSettings) -> AdvancedSettings {
    let st = |k: &str| p[k].as_str().map(str::to_string);
    let bl = |k: &str| p[k].as_bool();
    if let Some(v) = st("FileFormat") {
        base.container = v;
    }
    if let Some(v) = bl("Optimize") {
        base.optimize = v;
    }
    if let Some(v) = bl("AlignAVStart") {
        base.align_av = v;
    }
    if let Some(v) = bl("ChapterMarkers") {
        base.markers = v;
    }
    let h = p["PictureHeight"].as_u64().unwrap_or(0);
    base.max_res = match h {
        0 => "source",
        h if h >= 2160 => "2160",
        h if h >= 1080 => "1080",
        h if h >= 720 => "720",
        h if h >= 480 => "480",
        _ => "source",
    }
    .into();
    let crop: [u32; 4] = ["PictureTopCrop", "PictureBottomCrop", "PictureLeftCrop", "PictureRightCrop"]
        .map(|k| p[k].as_u64().unwrap_or(0) as u32);
    base.crop_mode = if p["PictureAutoCrop"].as_bool().unwrap_or(true) {
        "auto".into()
    } else if crop.iter().all(|c| *c == 0) {
        "none".into()
    } else {
        "custom".into()
    };
    base.crop = crop;
    base.decomb = st("PictureDeinterlaceFilter").as_deref() == Some("decomb")
        && st("PictureCombDetectPreset").as_deref().unwrap_or("off") != "off";
    if let Some(f) = st("PictureDenoiseFilter") {
        base.denoise = if ["hqdn3d", "nlmeans"].contains(&f.as_str()) { f } else { "off".into() };
    }
    if let Some(v) = st("PictureDenoisePreset").filter(|v| !v.is_empty() && v != "custom") {
        base.denoise_strength = v;
    }
    if let Some(f) = st("PictureSharpenFilter") {
        base.sharpen = if ["unsharp", "lapsharp"].contains(&f.as_str()) { f } else { "off".into() };
    }
    if let Some(v) = st("PictureSharpenPreset").filter(|v| !v.is_empty() && v != "custom") {
        base.sharpen_strength = v;
    }
    if let Some(v) = st("VideoEncoder") {
        base.encoder = v;
    }
    if p["VideoQualityType"].as_i64() == Some(1) {
        base.rate_control = "bitrate".into();
    } else {
        base.rate_control = "quality".into();
    }
    if let Some(q) = p["VideoQualitySlider"].as_f64() {
        base.quality = q;
    }
    if let Some(b) = p["VideoAvgBitrate"].as_u64() {
        base.bitrate = b as u32;
    }
    base.encoder_preset = st("VideoPreset").unwrap_or_default();
    base.encoder_tune = st("VideoTune").unwrap_or_default();
    base.encoder_profile = st("VideoProfile").unwrap_or_default();
    base.encoder_level = st("VideoLevel").unwrap_or_default();
    base.encoder_options = st("VideoOptionExtra").unwrap_or_default();
    base.framerate = match st("VideoFramerate").as_deref() {
        None | Some("") | Some("auto") => "source".into(),
        Some(r) => r.into(),
    };
    base.framerate_mode = match st("VideoFramerateMode").as_deref() {
        Some("cfr") => "cfr".into(),
        _ => "pfr".into(),
    };
    if let Some(list) = p["AudioList"].as_array() {
        base.audio = list
            .iter()
            .map(|t| AudioOut {
                track: 1,
                encoder: t["AudioEncoder"].as_str().unwrap_or("av_aac").to_string(),
                bitrate: t["AudioBitrate"].as_u64().unwrap_or(160) as u32,
                mixdown: t["AudioMixdown"].as_str().unwrap_or("stereo").to_string(),
                samplerate: match &t["AudioSamplerate"] {
                    serde_json::Value::String(s) if !s.is_empty() => s.clone(),
                    serde_json::Value::Number(n) if n.as_f64().unwrap_or(0.0) > 0.0 => n.to_string(),
                    _ => "auto".into(),
                },
            })
            .collect();
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(a: &[String], flag: &str) -> String {
        a[a.iter().position(|x| x == flag).unwrap_or_else(|| panic!("{flag} missing in {a:?}")) + 1].clone()
    }
    fn has(a: &[String], flag: &str) -> bool {
        a.iter().any(|x| x == flag)
    }

    #[test]
    fn splits_flags_without_a_shell() {
        assert_eq!(split_flags(r#"--a 1  -x "k=v:w=two words" 'it''s' a\ b"#).unwrap(),
            vec!["--a", "1", "-x", "k=v:w=two words", "its", "a b"]);
        assert_eq!(split_flags(r#"--x "say \"hi\"""#).unwrap(), vec!["--x", "say \"hi\""]);
        assert_eq!(split_flags("$(rm -rf ~) ; | &&").unwrap(), vec!["$(rm", "-rf", "~)", ";", "|", "&&"]);
        assert!(split_flags("'open").is_err());
        assert!(split_flags("").unwrap().is_empty());
    }

    #[test]
    fn quotes_for_display() {
        assert_eq!(shell_quote("--maxWidth"), "--maxWidth");
        assert_eq!(shell_quote("/a b/c.mkv"), "'/a b/c.mkv'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn default_settings_build_expected_flags() {
        let a = build_args(&AdvancedSettings::default(), "in.mkv", "out.mp4").unwrap();
        assert_eq!(&a[..5], &["-i", "in.mkv", "-o", "out.mp4", "--json"]);
        assert_eq!(after(&a, "-f"), "av_mp4");
        assert_eq!(after(&a, "-e"), "x265");
        assert_eq!(after(&a, "-q"), "22");
        assert!(has(&a, "--optimize") && has(&a, "--align-av") && has(&a, "--markers") && has(&a, "--vfr"));
        assert_eq!(after(&a, "--crop-mode"), "auto");
        assert_eq!(after(&a, "-a"), "1");
        assert_eq!(after(&a, "-s"), "none");
    }

    #[test]
    fn full_settings_map_to_cli() {
        let s = AdvancedSettings {
            base_preset: Some(BasePreset { name: "Fast 1080p30".into(), import_file: Some("/p/x.json".into()) }),
            container: "av_mkv".into(),
            optimize: true,
            markers: false,
            max_res: "720".into(),
            crop_mode: "custom".into(),
            crop: [8, 8, 0, 4],
            decomb: true,
            denoise: "nlmeans".into(),
            denoise_strength: "light".into(),
            sharpen: "lapsharp".into(),
            sharpen_strength: "strong".into(),
            encoder: "vt_h265".into(),
            rate_control: "bitrate".into(),
            bitrate: 4500,
            encoder_preset: "quality".into(),
            encoder_profile: "main".into(),
            framerate: "24".into(),
            framerate_mode: "cfr".into(),
            encoder_options: "keyint=48".into(),
            audio: vec![
                AudioOut { track: 1, encoder: "copy".into(), ..Default::default() },
                AudioOut { track: 2, encoder: "opus".into(), bitrate: 128, mixdown: "5point1".into(), samplerate: "48".into() },
            ],
            subtitles: vec![SubtitleOut { track: 3, burn: false, default: true }, SubtitleOut { track: 1, burn: true, default: false }],
            srt_files: vec![SrtIn { path: "/s/en.srt".into(), ..Default::default() }],
            extra_flags: "--keep-display-aspect".into(),
            ..Default::default()
        };
        let a = build_args(&s, "i", "o").unwrap();
        // Preset comes before overrides
        assert!(a.iter().position(|x| x == "-Z").unwrap() < a.iter().position(|x| x == "-f").unwrap());
        assert_eq!(after(&a, "--preset-import-file"), "/p/x.json");
        assert!(!has(&a, "--optimize") && !has(&a, "--no-optimize"), "optimize is mp4-only");
        assert!(has(&a, "--no-markers"));
        assert_eq!(after(&a, "--maxHeight"), "720");
        assert_eq!(after(&a, "--crop"), "8:8:0:4");
        assert!(has(&a, "--comb-detect") && has(&a, "--decomb"));
        assert!(has(&a, "--nlmeans=light") && has(&a, "--lapsharp=strong"));
        assert_eq!(after(&a, "-b"), "4500");
        assert!(!has(&a, "-q"));
        assert_eq!(after(&a, "--encoder-preset"), "quality");
        assert!(!has(&a, "--encoder-tune"));
        assert_eq!(after(&a, "-r"), "24");
        assert!(has(&a, "--cfr"));
        assert_eq!(after(&a, "-x"), "keyint=48");
        assert_eq!(after(&a, "-a"), "1,2");
        assert_eq!(after(&a, "-E"), "copy,opus");
        assert_eq!(after(&a, "-B"), "160,128");
        assert_eq!(after(&a, "-6"), "stereo,5point1");
        assert_eq!(after(&a, "-R"), "auto,48");
        assert_eq!(after(&a, "--audio-fallback"), "av_aac");
        assert_eq!(after(&a, "-s"), "3,1");
        assert!(has(&a, "--subtitle-burned=2") && has(&a, "--subtitle-default=1"));
        assert_eq!(after(&a, "--srt-file"), "/s/en.srt");
        assert_eq!(a.last().unwrap(), "--keep-display-aspect");
    }

    #[test]
    fn srt_files_are_read_in_their_own_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            SrtIn { path: path.to_string_lossy().into(), ..Default::default() }
        };
        let old = file("old.srt", b"Gr\xfc\xdfe");
        let s = AdvancedSettings { srt_files: vec![file("new.srt", "Grüße".as_bytes()), old], ..Default::default() };
        assert_eq!(after(&build_args(&s, "i", "o").unwrap(), "--srt-codeset"), "UTF-8,latin1");
    }

    #[test]
    fn rejects_reserved_extra_flags_and_double_burn() {
        let mut s = AdvancedSettings { extra_flags: "-o /etc/passwd".into(), ..Default::default() };
        assert!(build_args(&s, "i", "o").unwrap_err().contains("-o"));
        s.extra_flags = "--json=1".into();
        assert!(build_args(&s, "i", "o").is_err());
        s.extra_flags = String::new();
        s.subtitles = vec![SubtitleOut { track: 1, burn: true, default: false }];
        s.srt_files = vec![SrtIn { path: "a.srt".into(), burn: true, default: false }];
        assert!(build_args(&s, "i", "o").unwrap_err().contains("burned"));
    }

    #[test]
    fn no_audio_and_odd_quality() {
        let s = AdvancedSettings { audio: vec![], quality: 20.5, ..Default::default() };
        let a = build_args(&s, "i", "o").unwrap();
        assert_eq!(after(&a, "-a"), "none");
        assert_eq!(after(&a, "-q"), "20.5");
        assert!(!has(&a, "-E"));
    }

    #[test]
    fn parses_cli_preset_list() {
        let text = "[10:00:00] hb_init\nGeneral/\n    Fast 1080p30\n        H.264 video (up to 1080p30) and AAC stereo audio, in an MP4\n        container.\n    Fast 720p30\n        Short.\nWeb/\n    Discord Nitro Small 2-3 Minutes 480p30\n        For Discord.\n";
        let p = parse_preset_list(text);
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].name, "Fast 1080p30");
        assert_eq!(p[0].description, "H.264 video (up to 1080p30) and AAC stereo audio, in an MP4 container.");
        assert_eq!(p[2].category, "Web");
    }

    #[test]
    fn maps_exported_preset_to_settings() {
        let p = serde_json::json!({
            "FileFormat": "av_mkv", "Optimize": false, "AlignAVStart": true, "ChapterMarkers": true,
            "PictureHeight": 1080, "PictureAutoCrop": true,
            "PictureDeinterlaceFilter": "decomb", "PictureCombDetectPreset": "default",
            "PictureDenoiseFilter": "hqdn3d", "PictureDenoisePreset": "light",
            "PictureSharpenFilter": "off",
            "VideoEncoder": "x264", "VideoQualityType": 2, "VideoQualitySlider": 22.0,
            "VideoPreset": "fast", "VideoProfile": "main", "VideoLevel": "4.0", "VideoTune": "",
            "VideoFramerate": "30", "VideoFramerateMode": "pfr",
            "AudioList": [{"AudioEncoder": "ca_aac", "AudioBitrate": 160, "AudioMixdown": "stereo", "AudioSamplerate": "auto"}]
        });
        let s = settings_from_preset(&p, AdvancedSettings::default());
        assert_eq!(s.container, "av_mkv");
        assert_eq!(s.max_res, "1080");
        assert!(s.decomb);
        assert_eq!((s.denoise.as_str(), s.denoise_strength.as_str()), ("hqdn3d", "light"));
        assert_eq!(s.encoder, "x264");
        assert_eq!(s.framerate, "30");
        assert_eq!(s.audio[0].encoder, "ca_aac");
        assert!(build_args(&s, "i", "o").is_ok());
    }

    #[test]
    fn preset_names_recurse_folders() {
        let v = serde_json::json!({"PresetList": [
            {"Folder": true, "PresetName": "Mine", "ChildrenArray": [{"PresetName": "A", "PresetDescription": "d"}]},
            {"PresetName": "B"}
        ]});
        let n = preset_names_in_file(&v);
        assert_eq!(n.iter().map(|p| (p.category.as_str(), p.name.as_str())).collect::<Vec<_>>(),
            vec![("Mine", "A"), ("Imported", "B")]);
    }
}
