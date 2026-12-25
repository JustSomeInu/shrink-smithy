//! Whether the computer runs on battery. Anything that cannot be read, and every
//! computer without a battery, counts as mains power.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// A read that takes longer than this counts as unreadable.
const READ_TIMEOUT: Duration = Duration::from_secs(4);

/// Where Linux lists its power supplies; other systems ignore it.
pub const SUPPLIES: &str = "/sys/class/power_supply";

pub async fn on_battery(supplies: &Path) -> bool {
    tokio::time::timeout(READ_TIMEOUT, read(supplies.to_path_buf())).await.unwrap_or(false)
}

#[cfg(target_os = "linux")]
async fn read(supplies: PathBuf) -> bool {
    tauri::async_runtime::spawn_blocking(move || linux(&supplies)).await.unwrap_or(false)
}

#[cfg(target_os = "macos")]
async fn read(_: PathBuf) -> bool {
    let mut cmd = tokio::process::Command::new("/usr/bin/pmset");
    cmd.args(["-g", "ps"]).stdin(std::process::Stdio::null()).kill_on_drop(true);
    cmd.output().await.is_ok_and(|o| pmset(&String::from_utf8_lossy(&o.stdout)))
}

#[cfg(windows)]
async fn read(_: PathBuf) -> bool {
    /// SYSTEM_POWER_STATUS
    #[repr(C)]
    #[derive(Default)]
    struct Status {
        ac_line: u8,
        battery_flag: u8,
        percent: u8,
        saver: u8,
        seconds_left: u32,
        seconds_full: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemPowerStatus(status: *mut Status) -> i32;
    }
    let mut s = Status::default();
    unsafe { GetSystemPowerStatus(&mut s) != 0 && windows_status(s.ac_line, s.battery_flag) }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
async fn read(_: PathBuf) -> bool {
    false
}

/// On battery when one of the computer's own batteries is being drained and no
/// charger is connected. A battery that drains with the charger connected (one
/// that is too weak, for example) is mains power, or the queue would stop and
/// start all the time.
#[cfg(any(target_os = "linux", test))]
fn linux(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    let (mut mains, mut usb, mut draining) = (None, false, false);
    for e in entries.flatten() {
        let get = |name: &str| std::fs::read_to_string(e.path().join(name)).unwrap_or_default().trim().to_string();
        match get("type").as_str() {
            "Mains" => mains = Some(mains.unwrap_or(false) || get("online") == "1"),
            "USB" => usb |= get("online") == "1",
            // Mice, headsets and the like report "Device" as their scope.
            "Battery" if get("scope") != "Device" => draining |= get("status") == "Discharging",
            _ => {}
        }
    }
    // USB ports also count as online while they feed something else, so they are
    // only asked when there is no regular charger entry.
    draining && !mains.unwrap_or(usb)
}

/// `pmset -g ps` begins with "Now drawing from 'Battery Power'" or "'AC Power'".
#[cfg(any(target_os = "macos", test))]
fn pmset(out: &str) -> bool {
    out.lines().any(|l| l.starts_with("Now drawing from 'Battery Power'"))
}

/// ACLineStatus is 0 on battery, 1 on mains, 255 unknown. BatteryFlag has bit 128
/// set without a battery, and is 255 when unknown.
#[cfg(any(windows, test))]
fn windows_status(ac_line: u8, battery_flag: u8) -> bool {
    ac_line == 0 && battery_flag & 128 == 0
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Writes one supply below `dir`, e.g. `("BAT0", &[("type", "Battery")])`.
    pub fn supply(dir: &Path, name: &str, values: &[(&str, &str)]) {
        let d = dir.join(name);
        std::fs::create_dir_all(&d).unwrap();
        for (k, v) in values {
            std::fs::write(d.join(k), format!("{v}\n")).unwrap();
        }
    }

    #[test]
    fn linux_supplies() {
        let bat = |status: &'static str| ("BAT0", vec![("type", "Battery"), ("status", status)]);
        let ac = |online: &'static str| ("AC", vec![("type", "Mains"), ("online", online)]);
        let usb = |online: &'static str| ("ucsi0", vec![("type", "USB"), ("online", online)]);
        let mouse = ("hid0", vec![("type", "Battery"), ("scope", "Device"), ("status", "Discharging")]);
        let idle = ("BAT1", vec![("type", "Battery"), ("status", "Not charging")]);
        let cases = [
            ("unplugged", vec![ac("0"), bat("Discharging")], true),
            ("second battery idle", vec![ac("0"), bat("Discharging"), idle], true),
            ("no charger entry", vec![bat("Discharging")], true),
            ("a phone hangs on a USB port", vec![ac("0"), usb("1"), bat("Discharging")], true),
            ("charging", vec![ac("1"), bat("Charging")], false),
            ("weak charger", vec![ac("1"), bat("Discharging")], false),
            ("charger on USB only", vec![usb("1"), bat("Discharging")], false),
            ("charging, charger entry wrong", vec![ac("0"), bat("Charging")], false),
            ("desktop with a wireless mouse", vec![mouse.clone()], false),
            ("desktop with an entry for its outlet", vec![ac("0"), mouse], false),
            ("unreadable battery", vec![ac("0"), ("BAT0", vec![("type", "Battery")])], false),
            ("nothing listed", vec![], false),
        ];
        for (what, supplies, expected) in cases {
            let dir = std::env::temp_dir().join(format!("hbgui-power-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            for (name, values) in supplies {
                supply(&dir, name, &values);
            }
            assert_eq!(linux(&dir), expected, "{what}");
            std::fs::remove_dir_all(&dir).unwrap();
            assert!(!linux(&dir), "no such folder");
        }
    }

    #[test]
    fn macos_and_windows_answers() {
        assert!(pmset("Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t80%; discharging; 4:10 remaining\n"));
        assert!(!pmset("Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t80%; charging\n"));
        assert!(!pmset("Now drawing from 'AC Power'\n") && !pmset(""));
        assert!(windows_status(0, 1) && windows_status(0, 0));
        for (ac, flag) in [(1, 8), (1, 128), (0, 128), (255, 255), (0, 255), (255, 1)] {
            assert!(!windows_status(ac, flag), "{ac} {flag}");
        }
    }
}
