//! Persistent user settings in `dirs::config_dir()/handbrake-gui/config.json`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Advanced Mode settings the user saved under a name ("My presets").
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UserPreset {
    pub name: String,
    #[serde(default)]
    pub settings: crate::advanced::AdvancedSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// None = write next to the source file.
    pub output_dir: Option<String>,
    /// Appended to the source file stem, e.g. "clip" -> "clip_hb.mp4".
    pub suffix: String,
    /// Simple Mode goal preset id.
    pub preset: String,
    /// Explicit encoder chosen in the header dropdown; None = auto-detected.
    pub encoder_override: Option<String>,
    /// "simple" | "advanced"
    pub mode: String,
    /// Tab last open in Advanced Mode.
    pub tab: String,
    /// Last Advanced Mode settings; None until the user opens Advanced Mode.
    pub advanced: Option<crate::advanced::AdvancedSettings>,
    /// Named Advanced Mode settings, in the order they were saved.
    pub user_presets: Vec<UserPreset>,
    /// Largest output in megabytes (1,000,000 bytes); None = no limit.
    pub fit_mb: Option<f64>,
    /// Watch folder; off until the user picks one.
    pub watch: crate::watch::WatchConfig,
    /// Wait for mains power while the computer runs on battery.
    pub pause_on_battery: bool,
    /// What to do once the queue is done.
    pub when_finished: crate::finish::WhenFinished,
    /// The user has read why the graphics card is not used.
    pub gpu_notice_off: bool,
    /// Captions made from the speech in the videos.
    pub captions: crate::subtitles::CaptionSettings,
    /// "auto" | "en" | "de"
    pub language: String,
    /// Ask GitHub at the start whether there is a newer version.
    pub update_notice: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            output_dir: None,
            suffix: "_hb".into(),
            preset: "balanced".into(),
            encoder_override: None,
            mode: "simple".into(),
            tab: String::new(),
            advanced: None,
            user_presets: vec![],
            fit_mb: None,
            watch: Default::default(),
            pause_on_battery: false,
            when_finished: Default::default(),
            gpu_notice_off: false,
            captions: Default::default(),
            language: "auto".into(),
            update_notice: true,
        }
    }
}

/// Preset names must be usable as a unique key in the list.
pub fn validate_user_presets(presets: &[UserPreset]) -> Result<(), String> {
    for (i, p) in presets.iter().enumerate() {
        if p.name.trim().is_empty() {
            return Err("a preset needs a name".into());
        }
        if presets[..i].iter().any(|q| q.name == p.name) {
            return Err(format!("there is already a preset named '{}'", p.name));
        }
    }
    Ok(())
}

pub fn validate_fit(mb: Option<f64>) -> Result<(), String> {
    match mb {
        Some(mb) if !(1.0..=1_000_000.0).contains(&mb) => Err("the size limit must be at least 1 MB".into()),
        _ => Ok(()),
    }
}

pub fn path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("handbrake-gui").join("config.json"))
}

pub fn load() -> Config {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(cfg: &Config) -> Result<(), String> {
    let p = path().ok_or("no config directory on this system")?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    // Write-then-rename so a crash never leaves a half-written config.
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("save {}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let c: Config = serde_json::from_str(r#"{"suffix":"_x"}"#).unwrap();
        assert_eq!(c.suffix, "_x");
        assert_eq!(c.preset, "balanced");
        assert_eq!(c.output_dir, None);
        assert!(c.user_presets.is_empty());
        assert!(!c.watch.enabled && !c.watch.auto_start && c.watch.dir.is_none());
        assert!(!c.pause_on_battery);
        assert_eq!(c.when_finished, Default::default());
        assert!(c.update_notice && c.language == "auto" && !c.captions.enabled);
    }

    #[test]
    fn size_limits_must_make_sense() {
        assert!(validate_fit(None).is_ok() && validate_fit(Some(10.0)).is_ok());
        assert!(validate_fit(Some(0.0)).is_err() && validate_fit(Some(f64::NAN)).is_err());
    }

    #[test]
    fn user_presets_round_trip_and_tolerate_missing_settings() {
        let settings = crate::advanced::AdvancedSettings {
            quality: 19.5,
            container: "av_mkv".into(),
            ..Default::default()
        };
        let cfg = Config { user_presets: vec![UserPreset { name: "Film".into(), settings }], ..Config::default() };
        let json = serde_json::to_string(&cfg).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&json).unwrap(), cfg);

        let c: Config = serde_json::from_str(r#"{"user_presets":[{"name":"A","settings":{"encoder":"x264"}}]}"#).unwrap();
        assert_eq!(c.user_presets[0].settings.encoder, "x264");
        assert_eq!(c.user_presets[0].settings.container, "av_mp4");
    }

    #[test]
    fn user_preset_names_must_be_present_and_unique() {
        let p = |n: &str| UserPreset { name: n.into(), settings: Default::default() };
        assert!(validate_user_presets(&[p("A"), p("B")]).is_ok());
        assert!(validate_user_presets(&[p("  ")]).is_err());
        assert!(validate_user_presets(&[p("A"), p("B"), p("A")]).is_err());
    }
}
