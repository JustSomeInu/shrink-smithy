//! Tells processes apart for sure, so that an encoder left behind by a crash can
//! be ended without ever hitting someone else's. A process number alone is used
//! again after a while; together with the start time and the program it is not.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcId {
    pub pid: u32,
    /// Start time as the system counts it.
    pub started: String,
    pub exe: PathBuf,
}

/// What runs under `pid` now; None if nothing does or it cannot be told.
pub fn identify(pid: u32) -> Option<ProcId> {
    let (started, exe) = sys::look(pid)?;
    Some(ProcId { pid, started, exe })
}

impl ProcId {
    pub fn is_running(&self) -> bool {
        identify(self.pid).as_ref() == Some(self)
    }

    /// Ends the process if it is still this very one, and waits for it to go.
    pub fn end(&self) {
        if !self.is_running() {
            return;
        }
        sys::kill(self.pid);
        let since = Instant::now();
        while self.is_running() && since.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::path::PathBuf;

    pub fn look(pid: u32) -> Option<(String, PathBuf)> {
        let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The program name in brackets may hold anything; the start is field 22.
        let start = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.to_string();
        // Counted from the start of the computer, so that belongs to it.
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        // An app that was updated meanwhile leaves the running program without a file.
        let exe = exe.to_str().and_then(|e| e.strip_suffix(" (deleted)")).map(PathBuf::from).unwrap_or(exe);
        Some((format!("{}/{start}", boot.trim()), exe))
    }

    pub(super) use super::unix_kill as kill;
}

#[cfg(target_os = "macos")]
mod sys {
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    pub fn look(pid: u32) -> Option<(String, PathBuf)> {
        let id = i32::try_from(pid).ok()?;
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let len = unsafe { libc::proc_pidpath(id, path.as_mut_ptr().cast(), path.len() as u32) };
        let path = path.get(..usize::try_from(len).ok()?).filter(|p| !p.is_empty())?;
        let info = unsafe {
            let mut info: libc::proc_bsdinfo = std::mem::zeroed();
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
            let got = libc::proc_pidinfo(id, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size);
            (got == size).then_some(info)?
        };
        let started = format!("{}.{:06}", info.pbi_start_tvsec, info.pbi_start_tvusec);
        Some((started, std::ffi::OsStr::from_bytes(path).into()))
    }

    pub(super) use super::unix_kill as kill;
}

#[cfg(unix)]
fn unix_kill(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

#[cfg(windows)]
mod sys {
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    type Handle = *mut std::ffi::c_void;
    const TERMINATE: u32 = 0x0001;
    const QUERY_LIMITED: u32 = 0x1000;
    const SYNCHRONIZE: u32 = 0x0010_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CloseHandle(h: Handle) -> i32;
        fn GetProcessTimes(h: Handle, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn QueryFullProcessImageNameW(h: Handle, flags: u32, name: *mut u16, len: *mut u32) -> i32;
        fn TerminateProcess(h: Handle, code: u32) -> i32;
        fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    }

    struct Process(Handle);
    impl Process {
        fn open(pid: u32, access: u32) -> Option<Self> {
            let h = unsafe { OpenProcess(access, 0, pid) };
            (!h.is_null()).then_some(Process(h))
        }
    }
    impl Drop for Process {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn look(pid: u32) -> Option<(String, PathBuf)> {
        let p = Process::open(pid, QUERY_LIMITED | SYNCHRONIZE)?;
        // One that has ended can still be opened while someone holds on to it.
        if unsafe { WaitForSingleObject(p.0, 0) } == 0 {
            return None;
        }
        let (mut created, mut other) = (0u64, [0u64; 3]);
        let [exited, kernel, user] = &mut other;
        let mut name = vec![0u16; 32768];
        let mut len = name.len() as u32;
        let ok = unsafe {
            GetProcessTimes(p.0, &mut created, exited, kernel, user) != 0
                && QueryFullProcessImageNameW(p.0, 0, name.as_mut_ptr(), &mut len) != 0
        };
        ok.then(|| (created.to_string(), std::ffi::OsString::from_wide(&name[..len as usize]).into()))
    }

    pub fn kill(pid: u32) {
        if let Some(p) = Process::open(pid, TERMINATE) {
            unsafe { TerminateProcess(p.0, 1) };
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod sys {
    pub fn look(_pid: u32) -> Option<(String, std::path::PathBuf)> {
        None
    }
    pub fn kill(_pid: u32) {}
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn only_the_very_same_process_is_ended() {
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let id = identify(child.id()).unwrap();
        assert!(id.is_running());
        assert_ne!(identify(std::process::id()), Some(id.clone()));
        // Same number, but another start time or another program.
        ProcId { started: "x/1".into(), ..id.clone() }.end();
        ProcId { exe: "/bin/other".into(), ..id.clone() }.end();
        std::thread::sleep(Duration::from_millis(100));
        assert!(child.try_wait().unwrap().is_none(), "still running");
        id.end();
        assert!(!child.wait().unwrap().success());
        assert!(!id.is_running());
        assert_eq!(identify(child.id()), None);
    }
}
