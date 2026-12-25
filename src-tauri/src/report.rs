//! The error report the user can copy: what happened, on which system, without
//! anything private in it. Nothing is sent anywhere.

use std::path::Path;

const SECRETS: &[&str] = &["password", "passwd", "token", "cookie", "authorization", "secret", "api_key", "api-key", "apikey"];
/// Lines at the end of a log that go into a report.
const LOG_LINES: usize = 60;

pub struct Report<'a> {
    pub app: &'a str,
    pub version: &'a str,
    /// What helps to understand the error, as "Name: value".
    pub context: Vec<(&'a str, String)>,
    pub error: &'a str,
    pub log: Option<&'a str>,
    /// Paths of the user's files and what to call them instead.
    pub files: Vec<(&'a str, &'a str)>,
}

impl Report<'_> {
    pub fn text(&self) -> String {
        let mut s = format!("{} {}\nSystem: {} ({})\n", self.app, self.version, system(), std::env::consts::ARCH);
        for (name, value) in self.context.iter().filter(|(_, v)| !v.is_empty()) {
            s.push_str(&format!("{name}: {value}\n"));
        }
        s.push_str(&format!("Error: {}\n", self.error));
        if let Some(log) = self.log.filter(|l| !l.trim().is_empty()) {
            let lines: Vec<&str> = log.lines().collect();
            s.push_str("\nEnd of the log:\n");
            for l in &lines[lines.len().saturating_sub(LOG_LINES)..] {
                s.push_str(l);
                s.push('\n');
            }
        }
        for (path, name) in &self.files {
            s = without_file(&s, path, name);
        }
        clean(&s, dirs::home_dir().as_deref())
    }
}

/// Replaces a path and the name of its file by `name`, keeping the extension.
fn without_file(s: &str, path: &str, name: &str) -> String {
    let p = Path::new(path);
    let part = |o: Option<&std::ffi::OsStr>| o.map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
    let (file, stem) = (part(p.file_name()), part(p.file_stem()));
    let new = p.extension().map_or(name.to_string(), |e| format!("{name}.{}", e.to_string_lossy()));
    let mut s = s.to_string();
    for (old, new) in [(path, new.as_str()), (&file, &new), (&stem, name)] {
        // Very short names would hit ordinary words.
        if old.chars().count() > 3 {
            s = s.replace(old, new);
        }
    }
    s
}

/// Takes out the home folder, passwords and everything a link may carry besides
/// the page itself.
pub fn clean(text: &str, home: Option<&Path>) -> String {
    let mut s = text.to_string();
    if let Some(home) = home.map(|h| h.to_string_lossy().into_owned()).filter(|h| h.len() > 1) {
        for h in [home.replace('\\', "\\\\"), home.replace('\\', "/"), home] {
            s = s.replace(&h, "~");
        }
    }
    let mut out: Vec<String> = s.lines().map(|l| secrets(&links(l))).collect();
    if s.ends_with('\n') {
        out.push(String::new());
    }
    out.join("\n")
}

/// Cuts a line after "password=", "--token " and the like.
fn secrets(line: &str) -> String {
    let low = line.to_ascii_lowercase();
    for word in SECRETS {
        let mut from = 0;
        while let Some(at) = low[from..].find(word).map(|i| i + from) {
            let end = at + word.len();
            let rest = low[end..].trim_start_matches(|c: char| c == '"' || c == '\'' || c.is_ascii_alphanumeric() || c == '-');
            let option = low[..at].ends_with("--") && rest.starts_with([' ', '=', ',']);
            if option || rest.starts_with([':', '=']) {
                return format!("{} [removed]", &line[..end]);
            }
            from = end;
        }
    }
    line.to_string()
}

/// Removes user names, passwords, queries and fragments from links.
fn links(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find("://") {
        let (before, after) = rest.split_at(i + 3);
        out.push_str(before);
        let end = after.find(|c: char| c.is_whitespace() || "\"'<>|)".contains(c)).unwrap_or(after.len());
        let (link, next) = after.split_at(end);
        let page = link.find(['?', '#']).map_or(link, |q| &link[..q]);
        let host_end = page.find('/').unwrap_or(page.len());
        // Whatever stands before the last @ in the host part is a login.
        let page = page[..host_end].rfind('@').map_or(page, |a| &page[a + 1..]);
        out.push_str(page);
        if link.contains(['?', '#']) {
            out.push_str("?…");
        }
        rest = next;
    }
    out + rest
}

/// Name and version of the operating system.
pub fn system() -> String {
    #[cfg(target_os = "linux")]
    let name = std::fs::read_to_string("/etc/os-release").ok().and_then(|s| {
        let v = s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))?;
        Some(v.trim_matches('"').to_string())
    });
    #[cfg(target_os = "macos")]
    let name = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok().and_then(|s| {
        let v = s.split("<key>ProductVersion</key>").nth(1)?.split("<string>").nth(1)?.split('<').next()?;
        Some(format!("macOS {v}"))
    });
    #[cfg(windows)]
    let name = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("cmd").args(["/C", "ver"]).creation_flags(CREATE_NO_WINDOW).output();
        out.ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty())
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let name: Option<String> = None;
    name.unwrap_or_else(|| std::env::consts::OS.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> String {
        clean(s, Some(Path::new("/home/ann")))
    }

    #[test]
    fn nothing_private_stays_in_a_report() {
        assert_eq!(c("open /home/ann/Videos/a.mp4 failed"), "open ~/Videos/a.mp4 failed");
        assert_eq!(clean(r"C:\Users\Ann\a C:\\Users\\Ann\\b C:/Users/Ann/c", Some(Path::new(r"C:\Users\Ann"))), r"~\a ~\\b ~/c");
        assert_eq!(c("get https://ann:pw@site.org/watch?v=1&token=abc#t now"), "get https://site.org/watch?… now".to_string());
        assert_eq!(c("proxy socks5://u:p@h:1080 used"), "proxy socks5://h:1080 used");
        assert_eq!(c("see 'https://a.org/x?y' and http://b.org"), "see 'https://a.org/x?…' and http://b.org");
        for line in ["Password: hunter2", "--password hunter2", "--video-password=hunter2", "{\"access_token\": \"hunter2\"}", "Cookie: a=hunter2", "Authorization: Bearer hunter2", "--cookies hunter2.txt"] {
            assert!(!c(line).contains("hunter2"), "{line} -> {}", c(line));
        }
        assert_eq!(c("no cookies were needed"), "no cookies were needed");
    }

    #[test]
    fn a_report_names_the_app_the_system_and_the_error_but_not_the_files() {
        let log: String = (0..100).map(|i| format!("line {i}\n")).chain(["open /v/Our Wedding.mkv: Our Wedding\n".into()]).collect();
        let r = Report {
            app: "App",
            version: "1.2.3",
            context: vec![("Mode", "simple".into()), ("Empty", String::new())],
            error: "It broke: /v/Our Wedding.mkv",
            log: Some(&log),
            files: vec![("/v/Our Wedding.mkv", "<source>")],
        };
        let t = r.text();
        assert!(t.starts_with("App 1.2.3\nSystem: "), "{t}");
        assert!(t.contains("Mode: simple\nError: It broke: <source>.mkv\n") && !t.contains("Empty"));
        assert!(t.contains("open <source>.mkv: <source>\n") && !t.contains("Wedding"));
        assert!(t.contains("line 99\n") && !t.contains("line 39\n"));
        assert!(!system().is_empty());
    }
}
