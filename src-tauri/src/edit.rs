//! Per-file edits: the part of a source to encode and its crop, on top of the
//! settings every file shares.

use serde::{Deserialize, Serialize};

use crate::advanced;

/// Extra flags that pick a part of the source.
const RANGE_FLAGS: &[&str] = &["--start-at", "--stop-at", "--start-at-preview", "-c", "--chapters"];
const MIN_SECS: f64 = 0.1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct SourceEdit {
    /// top, bottom, left, right in source pixels; None = as in the settings.
    pub crop: Option<[u32; 4]>,
    /// Seconds from the start of the source; None = its start or end.
    pub start: Option<f64>,
    pub end: Option<f64>,
}

impl SourceEdit {
    pub fn is_trimmed(&self) -> bool {
        self.start.is_some() || self.end.is_some()
    }

    pub fn validate(&self) -> Result<(), String> {
        let start = self.start.unwrap_or(0.0);
        let end = self.end.unwrap_or(f64::MAX);
        if !start.is_finite() || !end.is_finite() || start < 0.0 {
            return Err("invalid start or end time".into());
        }
        if end - start < MIN_SECS {
            return Err("the end must come after the start".into());
        }
        Ok(())
    }

    /// Start and length in seconds of the part that is encoded of a source.
    pub fn range(&self, duration: f64) -> (f64, f64) {
        let start = self.start.unwrap_or(0.0);
        (start, (self.end.unwrap_or(duration).min(duration) - start).max(0.0))
    }

    /// Adds the edit to a finished argument list. `extra_flags` are the user's
    /// own, which must not pick a range as well.
    pub fn apply(&self, args: &mut Vec<String>, extra_flags: &str) -> Result<(), String> {
        self.validate()?;
        if let Some([t, b, l, r]) = self.crop {
            // The last --crop wins and takes precedence over any --crop-mode.
            args.extend(["--crop".into(), format!("{t}:{b}:{l}:{r}")]);
        }
        if self.is_trimmed() {
            check_no_range_flags(extra_flags, "a start or end time")?;
        }
        if let Some(s) = self.start {
            args.extend(["--start-at".into(), pts(s)]);
        }
        if let Some(e) = self.end {
            // --stop-at counts from --start-at.
            args.extend(["--stop-at".into(), pts(e - self.start.unwrap_or(0.0))]);
        }
        Ok(())
    }
}

/// Exact position for HandBrakeCLI, on its 90 kHz clock.
pub fn pts(secs: f64) -> String {
    format!("pts:{}", (secs * 90_000.0).round() as i64)
}

pub fn check_no_range_flags(extra: &str, what: &str) -> Result<(), String> {
    let flags = advanced::split_flags(extra)?;
    match flags.iter().find(|t| RANGE_FLAGS.contains(&t.split('=').next().unwrap_or(t))) {
        Some(f) => Err(format!("{what} cannot be combined with the extra flag '{f}'")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn applied(e: &SourceEdit, extra: &str) -> Result<String, String> {
        let mut a = vec!["-i".to_string()];
        e.apply(&mut a, extra).map(|_| a.join(" "))
    }

    #[test]
    fn edits_become_arguments() {
        let e = SourceEdit::default();
        assert_eq!(applied(&e, "--start-at seconds:5").unwrap(), "-i");
        let e = SourceEdit { crop: Some([2, 4, 6, 8]), start: Some(1.5), end: Some(4.0) };
        assert_eq!(applied(&e, "").unwrap(), "-i --crop 2:4:6:8 --start-at pts:135000 --stop-at pts:225000");
        let e = SourceEdit { end: Some(4.0), ..Default::default() };
        assert_eq!(applied(&e, "").unwrap(), "-i --stop-at pts:360000");
    }

    #[test]
    fn impossible_ranges_and_conflicting_flags_are_refused() {
        for (start, end) in [(Some(5.0), Some(5.0)), (Some(-1.0), None), (Some(f64::NAN), None), (None, Some(0.0))] {
            assert!(SourceEdit { start, end, crop: None }.validate().is_err(), "{start:?} {end:?}");
        }
        let e = SourceEdit { start: Some(1.0), ..Default::default() };
        assert!(applied(&e, "--keep-display-aspect").is_ok());
        for f in ["--start-at seconds:5", "--stop-at=frames:9", "-c 1-3", "--chapters 2"] {
            assert!(applied(&e, f).is_err(), "{f}");
        }
    }

    #[test]
    fn range_is_limited_to_the_source() {
        assert_eq!(SourceEdit::default().range(10.0), (0.0, 10.0));
        assert_eq!(SourceEdit { start: Some(4.0), end: Some(99.0), crop: None }.range(10.0), (4.0, 6.0));
    }
}
