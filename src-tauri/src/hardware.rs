//! Encoder and GPU auto-detection.

use serde::Serialize;
use tokio::process::Command;

use crate::cli;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Vendor {
    Apple,
    Nvidia,
    Intel,
    Amd,
    Other,
    Software,
}

#[derive(Debug, Clone, Serialize)]
pub struct HardwareInfo {
    /// Human-readable label for the header pill, e.g. "Apple M3 Pro · VideoToolbox".
    pub label: String,
    pub vendor: Vendor,
    pub h265_encoder: String,
    pub h264_encoder: String,
    /// Every encoder this HandBrakeCLI build lists in --help.
    pub available_encoders: Vec<String>,
    /// Subset of available_encoders that are hardware accelerated.
    pub hardware_encoders: Vec<String>,
    /// Audio encoders (-E) and mixdowns (-6) this build supports.
    pub audio_encoders: Vec<String>,
    pub mixdowns: Vec<String>,
    /// GPUs we found on the host, in probe order.
    pub gpus: Vec<String>,
    /// A GPU is there but cannot be used: why, and what helps.
    pub gpu_problem: Option<String>,
    pub cli_path: String,
}

/// What the host GPU probe found.
#[derive(Debug, Default, Clone)]
pub struct GpuProbe {
    pub apple: Option<String>,
    pub nvidia: Option<String>,
    pub intel: Option<String>,
    pub amd: Option<String>,
    /// Further cards, and ones of other makers.
    pub other: Vec<String>,
}

impl GpuProbe {
    /// The first card of each maker counts, the others are only listed.
    pub fn add(&mut self, vendor: Option<Vendor>, name: String) {
        let slot = match vendor {
            Some(Vendor::Nvidia) => &mut self.nvidia,
            Some(Vendor::Intel) => &mut self.intel,
            Some(Vendor::Amd) => &mut self.amd,
            _ => return self.other.push(name),
        };
        match slot {
            None => *slot = Some(name),
            Some(first) if *first == name => {}
            Some(_) => self.other.push(name),
        }
    }

    pub fn names(&self) -> Vec<String> {
        [&self.apple, &self.nvidia, &self.intel, &self.amd].into_iter().flatten().chain(&self.other).cloned().collect()
    }
}

/// The maker, from a card's name as Windows gives it.
#[cfg_attr(not(windows), allow(dead_code))]
fn vendor_of(name: &str) -> Option<Vendor> {
    let l = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| l.contains(w));
    if has(&["nvidia", "geforce", "quadro", "tesla"]) {
        Some(Vendor::Nvidia)
    } else if has(&["amd", "radeon", "firepro"]) || l.starts_with("ati ") {
        Some(Vendor::Amd)
    } else if has(&["intel"]) {
        Some(Vendor::Intel)
    } else {
        None
    }
}

pub fn is_hardware_encoder(e: &str) -> bool {
    ["vt_", "nvenc_", "qsv_", "vce_", "mf_", "vaapi_"].iter().any(|p| e.starts_with(p))
}

/// Picks the best card. HandBrakeCLI lists only encoders it could start on this
/// computer, so its list decides, even when the card's name is not known.
/// `vaapi` is new in HandBrake and only used when the user chooses it.
pub fn choose(encoders: &[String], gpu: &GpuProbe) -> (Vendor, String, String, String) {
    let has = |e: &str| encoders.iter().any(|x| x == e);
    let other = gpu.other.first().cloned();
    let tiers = [
        (Vendor::Apple, &gpu.apple, "Apple", "vt", "VideoToolbox"),
        (Vendor::Nvidia, &gpu.nvidia, "NVIDIA", "nvenc", "NVENC"),
        (Vendor::Intel, &gpu.intel, "Intel", "qsv", "Quick Sync"),
        (Vendor::Amd, &gpu.amd, "AMD", "vce", "AMD VCE"),
        (Vendor::Other, &other, "Graphics", "mf", "Media Foundation"),
    ];
    for (vendor, name, maker, family, api) in tiers {
        let (h265, h264) = (format!("{family}_h265"), format!("{family}_h264"));
        if has(&h265) || has(&h264) {
            let or = |e: String, cpu: &str| if has(&e) { e } else { cpu.to_string() };
            let name = name.as_deref().unwrap_or(maker);
            return (vendor, format!("{name} · {api}"), or(h265, "x265"), or(h264, "x264"));
        }
    }
    // The card is named even if it cannot help, so that it is clear it was seen.
    let card = [&gpu.nvidia, &gpu.amd, &gpu.intel].into_iter().flatten().next();
    let label = card.map_or("CPU · Software".into(), |c| format!("CPU · {c} not in use"));
    (Vendor::Software, label, "x265".into(), "x264".into())
}

async fn run_stdout(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

pub async fn probe_gpus() -> GpuProbe {
    let mut g = GpuProbe::default();

    if cfg!(target_os = "macos") {
        // VideoToolbox ships with every supported macOS; name the chip for the pill.
        let chip = run_stdout("sysctl", &["-n", "machdep.cpu.brand_string"]).await;
        g.apple = Some(chip.unwrap_or_else(|| "Apple".into()));
    }

    if let Some(n) = run_stdout("nvidia-smi", &["--query-gpu=name", "--format=csv,noheader"]).await {
        g.nvidia = n.lines().next().map(|l| l.trim().to_string());
    }

    #[cfg(target_os = "linux")]
    for (vendor, name) in crate::linux_gpu::cards() {
        g.add(vendor, name);
    }

    #[cfg(windows)]
    {
        if let Some(list) = run_stdout(
            "powershell",
            &["-NoProfile", "-Command", "(Get-CimInstance Win32_VideoController).Name"],
        )
        .await
        {
            for name in list.lines().map(str::trim).filter(|n| !n.is_empty()) {
                g.add(vendor_of(name), name.to_string());
            }
        }
    }

    g
}

pub async fn detect() -> Result<HardwareInfo, String> {
    let cli_path = cli::require_cli()?;
    let (help, gpu) = tokio::join!(cli::help_text(&cli_path), probe_gpus());
    let help = help?;
    let available_encoders = cli::parse_encoders(&help);
    if available_encoders.is_empty() {
        return Err("could not read encoder list from HandBrakeCLI --help".into());
    }
    let (vendor, label, h265_encoder, h264_encoder) = choose(&available_encoders, &gpu);
    #[cfg(target_os = "linux")]
    let gpu_problem = (vendor == Vendor::Software).then(|| crate::linux_gpu::missing(&gpu)).flatten();
    #[cfg(not(target_os = "linux"))]
    let gpu_problem = None;
    let gpus = gpu.names();
    Ok(HardwareInfo {
        label,
        vendor,
        h265_encoder,
        h264_encoder,
        hardware_encoders: available_encoders
            .iter()
            .filter(|e| is_hardware_encoder(e))
            .cloned()
            .collect(),
        available_encoders,
        audio_encoders: cli::parse_option_list(&help, "--aencoder <string>"),
        mixdowns: cli::parse_option_list(&help, "--mixdown <string>"),
        gpus,
        gpu_problem,
        cli_path: cli_path.to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn prefers_videotoolbox_on_apple() {
        let g = GpuProbe { apple: Some("Apple M3".into()), ..Default::default() };
        let (v, label, a, b) = choose(&enc(&["x264", "x265", "vt_h264", "vt_h265"]), &g);
        assert_eq!(v, Vendor::Apple);
        assert_eq!((a.as_str(), b.as_str()), ("vt_h265", "vt_h264"));
        assert!(label.contains("VideoToolbox"));
    }

    #[test]
    fn skips_gpu_when_encoder_not_compiled() {
        let g = GpuProbe { nvidia: Some("RTX".into()), intel: Some("Iris".into()), ..Default::default() };
        let (v, _, a, _) = choose(&enc(&["x264", "x265", "qsv_h265", "qsv_h264"]), &g);
        assert_eq!(v, Vendor::Intel);
        assert_eq!(a, "qsv_h265");
    }

    #[test]
    fn falls_back_to_software() {
        let (v, _, a, b) = choose(&enc(&["x264", "x265", "vaapi_h265"]), &GpuProbe::default());
        assert_eq!(v, Vendor::Software);
        assert_eq!((a.as_str(), b.as_str()), ("x265", "x264"));
    }

    #[test]
    fn a_usable_card_counts_without_its_name() {
        for (e, vendor, label) in [
            ("nvenc_h264", Vendor::Nvidia, "NVIDIA · NVENC"),
            ("vce_h264", Vendor::Amd, "AMD · AMD VCE"),
            ("mf_h264", Vendor::Other, "Graphics · Media Foundation"),
        ] {
            let (v, l, a, b) = choose(&enc(&["x264", "x265", e]), &GpuProbe::default());
            assert_eq!((v, l.as_str(), a.as_str(), b.as_str()), (vendor, label, "x265", e));
        }
        let g = GpuProbe { amd: Some("Radeon RX 7800 XT".into()), ..Default::default() };
        assert_eq!(choose(&enc(&["x264", "x265"]), &g).1, "CPU · Radeon RX 7800 XT not in use");
    }

    #[test]
    fn tells_the_makers_apart_and_lists_every_card() {
        let mut g = GpuProbe::default();
        for n in [
            "GeForce GTX 970",
            "NVIDIA RTX A2000",
            "ATI Mobility Radeon HD 4570",
            "AMD Radeon(TM) Graphics",
            "Intel(R) Arc(TM) A770 Graphics",
            "Qualcomm(R) Adreno(TM) X1-85 GPU",
        ] {
            g.add(vendor_of(n), n.into());
        }
        assert_eq!(g.nvidia.as_deref(), Some("GeForce GTX 970"));
        assert_eq!(g.amd.as_deref(), Some("ATI Mobility Radeon HD 4570"));
        assert_eq!(g.intel.as_deref(), Some("Intel(R) Arc(TM) A770 Graphics"));
        assert_eq!(g.names().len(), 6);
    }
}
