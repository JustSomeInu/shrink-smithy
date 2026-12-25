//! What HandBrakeCLI needs from a Linux system to use the graphics card, and
//! what to tell the user when it is not there.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::hardware::{GpuProbe, Vendor};

/// Folders for libraries, as the distributions lay them out.
const LIB_DIRS: [&str; 7] = [
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib64",
    "/usr/lib",
    "/lib/x86_64-linux-gnu",
    "/lib64",
    "/run/opengl-driver/lib",
    "/usr/local/lib",
];
/// Folders below them with the video drivers; the last two are from extra repositories.
const DRIVER_DIRS: [&str; 3] = ["dri", "dri-nonfree", "dri-freeworld"];
const VA_DRIVERS: [&str; 3] = ["iHD_drv_video.so", "i965_drv_video.so", "radeonsi_drv_video.so"];
const VPL: &str = "libmfx-gen.so.1.2";
/// AMD's encoder library, and where AMD's own packages put it.
const AMF: &str = "libamfrt64.so.1";
const AMD_DIRS: [&str; 3] = ["/opt/amdgpu-pro/lib/x86_64-linux-gnu", "/opt/amdgpu-pro/lib64", "/opt/amdgpu/lib/x86_64-linux-gnu"];

fn lib_dirs() -> Vec<PathBuf> {
    LIB_DIRS.iter().map(PathBuf::from).collect()
}

/// A 32-bit library may stand in one of these folders too, so look at the file.
fn is_64_bit(lib: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 5];
    let read = std::fs::File::open(lib).and_then(|mut f| f.read_exact(&mut head));
    read.is_ok() && head == *b"\x7fELF\x02"
}

fn find(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(name)).find(|p| is_64_bit(p))
}

/// Variables for HandBrakeCLI. The AppImage brings its own libva, which looks for
/// video drivers only where Ubuntu has them and refuses drivers made for a newer
/// libva. The system's libva fits the system's drivers, so it goes first.
fn env_for(dirs: &[PathBuf], bundled_libva: bool, is_set: impl Fn(&str) -> bool) -> Vec<(&'static str, OsString)> {
    let mut env = Vec::new();
    let joined = |list: Vec<PathBuf>| std::env::join_paths(list).ok().filter(|l| !l.is_empty());
    if bundled_libva && !is_set("LD_PRELOAD") {
        if let (Some(va), Some(drm)) = (find(dirs, "libva.so.2"), find(dirs, "libva-drm.so.2")) {
            env.extend(joined(vec![va, drm]).map(|l| ("LD_PRELOAD", l)));
        }
    }
    if !is_set("LIBVA_DRIVERS_PATH") {
        let drivers = dirs.iter().flat_map(|d| DRIVER_DIRS.map(|s| d.join(s)));
        let list = drivers.filter(|d| VA_DRIVERS.iter().any(|f| d.join(f).exists()));
        env.extend(joined(list.collect()).map(|l| ("LIBVA_DRIVERS_PATH", l)));
    }
    if !is_set("ONEVPL_SEARCH_PATH") {
        let list = dirs.iter().filter(|d| is_64_bit(&d.join(VPL))).cloned().collect();
        env.extend(joined(list).map(|l| ("ONEVPL_SEARCH_PATH", l)));
    }
    env
}

pub fn env(cli: &Path) -> Vec<(&'static str, OsString)> {
    let bundled = cli.parent().is_some_and(|d| d.join("../lib/libva.so.2").exists());
    let mut env = env_for(&lib_dirs(), bundled, |name| std::env::var_os(name).is_some());
    env.extend(amf_path(&lib_dirs(), &AMD_DIRS.map(PathBuf::from), std::env::var_os("LD_LIBRARY_PATH")));
    env
}

/// AMD's packages put their library where programs do not look by themselves.
fn amf_path(usual: &[PathBuf], amd: &[PathBuf], old: Option<OsString>) -> Option<(&'static str, OsString)> {
    if find(usual, AMF).is_some() {
        return None;
    }
    let dir = find(amd, AMF)?.parent()?.to_path_buf();
    let old = old.filter(|o| !o.is_empty());
    let all = old.iter().flat_map(std::env::split_paths).chain([dir]);
    Some(("LD_LIBRARY_PATH", std::env::join_paths(all).ok()?))
}

/// Every graphics card on the PCI bus, whether it has a driver or not.
pub fn cards() -> Vec<(Option<Vendor>, String)> {
    let names = Names::load();
    cards_in(Path::new("/sys/bus/pci/devices"), &names)
}

fn cards_in(devices: &Path, names: &Names) -> Vec<(Option<Vendor>, String)> {
    let Ok(dir) = std::fs::read_dir(devices) else { return vec![] };
    let mut paths: Vec<PathBuf> = dir.flatten().map(|d| d.path()).collect();
    paths.sort();
    let mut cards = vec![];
    for path in paths {
        let read = |f: &str| {
            let text = std::fs::read_to_string(path.join(f)).ok()?;
            u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
        };
        // 0x03....: display controllers.
        if read("class").map(|c| c >> 16) != Some(3) {
            continue;
        }
        let (Some(maker), Some(device)) = (read("vendor"), read("device")) else { continue };
        let vendor = match maker {
            0x10de => Some(Vendor::Nvidia),
            0x8086 => Some(Vendor::Intel),
            0x1002 | 0x1022 => Some(Vendor::Amd),
            _ => None,
        };
        let slot = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let own = match vendor {
            Some(Vendor::Nvidia) => nvidia_name(&slot),
            Some(Vendor::Amd) => names.amd(device, read("revision").unwrap_or(0)),
            _ => None,
        };
        let name = own.or_else(|| names.pci(maker, device)).unwrap_or_else(|| match vendor {
            Some(Vendor::Nvidia) => "NVIDIA graphics".into(),
            Some(Vendor::Intel) => "Intel graphics".into(),
            Some(Vendor::Amd) => "AMD graphics".into(),
            _ => format!("Graphics card {maker:04x}:{device:04x}"),
        });
        cards.push((vendor, name));
    }
    cards
}

/// The lists of card names that Linux systems bring along.
#[derive(Default)]
struct Names {
    pci: String,
    amd: String,
}

impl Names {
    fn load() -> Self {
        let first = |paths: &[&str]| {
            let bytes = paths.iter().find_map(|p| std::fs::read(p).ok()).unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        Names {
            pci: first(&["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids", "/usr/share/pci.ids"]),
            amd: first(&["/usr/share/libdrm/amdgpu.ids"]),
        }
    }

    /// "73BF,\tC0,\tAMD Radeon RX 6900 XT"
    fn amd(&self, device: u32, revision: u32) -> Option<String> {
        self.amd.lines().find_map(|l| {
            let mut part = l.split(',').map(str::trim);
            let hex = |s: Option<&str>| u32::from_str_radix(s?, 16).ok();
            (hex(part.next()) == Some(device) && hex(part.next()) == Some(revision)).then(|| part.next())?
        })
        .map(str::to_string)
    }

    /// Makers start a line, their devices follow after a tab.
    fn pci(&self, maker: u32, device: u32) -> Option<String> {
        let head = format!("{maker:04x}  ");
        let mut lines = self.pci.lines();
        let maker_name = lines.by_ref().find_map(|l| l.strip_prefix(&head))?;
        let id = format!("\t{device:04x}  ");
        let name = lines
            .take_while(|l| l.starts_with(['\t', '#']) || l.is_empty())
            .find_map(|l| l.strip_prefix(&id))?;
        // "Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]": the name on the box is in brackets.
        let name = name.split_once('[').and_then(|(_, n)| n.strip_suffix(']')).unwrap_or(name);
        let maker = maker_name.split_once('[').map_or(maker_name, |(_, m)| m.trim_end_matches(']'));
        let maker = maker.split([' ', '/']).next().unwrap_or(maker);
        Some(if name.starts_with(maker) { name.to_string() } else { format!("{maker} {name}") })
    }
}

/// The card's name, which NVIDIA's own driver tells even without nvidia-smi.
fn nvidia_name(slot: &str) -> Option<String> {
    let info = Path::new("/proc/driver/nvidia/gpus").join(slot).join("information");
    model(&std::fs::read_to_string(info).ok()?)
}

fn model(info: &str) -> Option<String> {
    let name = info.lines().find_map(|l| l.strip_prefix("Model:"))?.trim();
    (!name.is_empty() && !name.contains("Unknown")).then(|| name.to_string())
}

/// Why the card that is there cannot be used, and what helps.
pub fn missing(gpu: &GpuProbe) -> Option<String> {
    missing_in(&lib_dirs(), Path::new("/proc/driver/nvidia/version").exists(), gpu)
}

fn missing_in(dirs: &[PathBuf], nvidia_driver: bool, gpu: &GpuProbe) -> Option<String> {
    let why = if gpu.nvidia.is_some() {
        if !nvidia_driver {
            "The NVIDIA card needs NVIDIA's own driver. Install it with your system's driver manager, then restart."
        } else if ["libnvidia-encode.so.1", "libcuda.so.1"].iter().any(|l| find(dirs, l).is_none()) {
            "The NVIDIA driver is there, but its video encoding part (libnvidia-encode and libcuda) is missing. Install those packages, then restart the app."
        } else {
            "The NVIDIA driver does not let the encoder start. Restart the computer, and update the driver if that does not help."
        }
    } else if gpu.intel.is_some() {
        if find(dirs, VPL).is_none() {
            "The Intel graphics need Intel's video packages: the media driver (iHD) and the VPL GPU runtime (libmfx-gen). Install both, then restart the app."
        } else {
            "The Intel graphics cannot encode video with the installed driver. Check that Intel's media driver (iHD) is installed."
        }
    } else if gpu.amd.is_some() {
        "The AMD card needs AMD's AMF library (libamfrt64), which most Linux systems do not include. Until it is installed, the processor encodes."
    } else {
        return None;
    };
    Some(why.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib(dir: &Path, name: &str, class: u8) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), [0x7f, b'E', b'L', b'F', class, 0]).unwrap();
    }

    #[test]
    fn the_systems_libva_and_drivers_are_used() {
        let root = std::env::temp_dir().join(format!("hb-gpu-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("lib32"), root.join("lib64"));
        for (dir, class) in [(&a, 1), (&b, 2)] {
            for name in ["libva.so.2", "libva-drm.so.2", VPL] {
                lib(dir, name, class);
            }
        }
        lib(&b.join("dri-nonfree"), "iHD_drv_video.so", 2);
        let dirs = [a, b.clone()];
        let env = env_for(&dirs, true, |_| false);
        let get = |env: &[(&str, OsString)], n: &str| env.iter().find(|(k, _)| *k == n).map(|(_, v)| v.to_str().unwrap().to_string());
        let at = |p: &str| b.join(p).to_str().unwrap().to_string();
        assert_eq!(get(&env, "LD_PRELOAD"), Some(format!("{}:{}", at("libva.so.2"), at("libva-drm.so.2"))));
        assert_eq!(get(&env, "LIBVA_DRIVERS_PATH"), Some(at("dri-nonfree")));
        assert_eq!(get(&env, "ONEVPL_SEARCH_PATH"), Some(b.to_str().unwrap().into()));
        // Nothing is forced on a HandBrakeCLI of the system, or on what the user set.
        assert_eq!(get(&env_for(&dirs, false, |_| false), "LD_PRELOAD"), None);
        assert_eq!(env_for(&dirs, true, |_| true), []);
        assert_eq!(env_for(&[root.join("none")], true, |_| false), []);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn says_what_is_missing() {
        let root = std::env::temp_dir().join(format!("hb-gpu-{}", uuid::Uuid::new_v4()));
        let dirs = [root.clone()];
        let nvidia = GpuProbe { nvidia: Some("RTX".into()), ..Default::default() };
        let says = |driver, gpu: &GpuProbe, word: &str| assert!(missing_in(&dirs, driver, gpu).unwrap().contains(word), "{word}");
        says(false, &nvidia, "own driver");
        says(true, &nvidia, "libnvidia-encode");
        lib(&root, "libnvidia-encode.so.1", 2);
        says(true, &nvidia, "libcuda");
        lib(&root, "libcuda.so.1", 2);
        says(true, &nvidia, "update the driver");
        says(false, &GpuProbe { intel: Some("i".into()), ..Default::default() }, "libmfx-gen");
        says(false, &GpuProbe { amd: Some("a".into()), ..Default::default() }, "libamfrt64");
        assert_eq!(missing_in(&dirs, false, &GpuProbe::default()), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_the_name_of_the_card() {
        assert_eq!(model("Model: \t\t NVIDIA GeForce RTX 3060\nIRQ: 1\n").as_deref(), Some("NVIDIA GeForce RTX 3060"));
        assert_eq!(model("Model: Unknown\n"), None);
    }

    #[test]
    fn every_card_is_found_and_named() {
        let root = std::env::temp_dir().join(format!("hb-gpu-{}", uuid::Uuid::new_v4()));
        let names = Names {
            pci: "# list\n1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t73bf  Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]\n\t\t1002 0e3a  Radeon RX 6900 XT\n\t15bf  Phoenix1\n102b  Matrox Electronics Systems Ltd.\n\t0522  MGA G200e\n8086  Intel Corporation\n\t56a0  DG2 [Arc A770]\n".into(),
            amd: "1.0.0\n73BF,\tC0,\tAMD Radeon RX 6900 XT\n".into(),
        };
        let all = [
            ("a", "0x030000", "0x1002", "0x73bf", "0xc0"),
            ("b", "0x030000", "0x1002", "0x73bf", "0x01"),
            ("c", "0x038000", "0x1002", "0x15bf", "0x00"),
            ("d", "0x030200", "0x10de", "0x2684", "0xa1"),
            ("e", "0x030000", "0x8086", "0x56a0", "0x08"),
            ("f", "0x030000", "0x102b", "0x0522", "0x00"),
            ("g", "0x030000", "0x1234", "0x1111", "0x00"),
            ("h", "0x020000", "0x8086", "0x56a0", "0x00"), // a network card
        ];
        for (dir, class, vendor, device, revision) in all {
            let dir = root.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (f, v) in [("class", class), ("vendor", vendor), ("device", device), ("revision", revision)] {
                std::fs::write(dir.join(f), format!("{v}\n")).unwrap();
            }
        }
        let found = cards_in(&root, &names);
        let want = [
            (Some(Vendor::Amd), "AMD Radeon RX 6900 XT"),
            (Some(Vendor::Amd), "AMD Radeon RX 6800/6800 XT / 6900 XT"),
            (Some(Vendor::Amd), "AMD Phoenix1"),
            (Some(Vendor::Nvidia), "NVIDIA graphics"),
            (Some(Vendor::Intel), "Intel Arc A770"),
            (None, "Matrox MGA G200e"),
            (None, "Graphics card 1234:1111"),
        ];
        assert_eq!(found.iter().map(|(v, n)| (*v, n.as_str())).collect::<Vec<_>>(), want);
        assert_eq!(cards_in(&root.join("none"), &names), []);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn amds_own_folder_is_added_only_when_needed() {
        let root = std::env::temp_dir().join(format!("hb-gpu-{}", uuid::Uuid::new_v4()));
        let (usual, amd) = ([root.join("usual")], [root.join("amd")]);
        assert_eq!(amf_path(&usual, &amd, None), None);
        lib(&amd[0], AMF, 2);
        let want = format!("/x:{}", amd[0].display());
        assert_eq!(amf_path(&usual, &amd, Some("/x".into())), Some(("LD_LIBRARY_PATH", want.into())));
        lib(&usual[0], AMF, 2);
        assert_eq!(amf_path(&usual, &amd, None), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
