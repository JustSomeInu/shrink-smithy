//! Every text of the app has a German entry in `frontend/de.js`, with the same
//! placeholders, and no entry is left over.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use regex::Regex;

/// The same in German.
const SAME: &[&str] = &["HB", "//", "MIN", "Video", "Audio", "Auto", "Original", "100 %", "English", "Deutsch", "MP4", "MKV", "WebM", "MB", "10 MB", "25 MB", "50 MB", "100 MB"];

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

fn unescape(raw: &str) -> String {
    let continued = Regex::new(r"\\\n\s*").unwrap().replace_all(raw, "").into_owned();
    continued.replace("\\\"", "\"").replace("\\n", "\n").replace("\\\\", "\\")
}

fn find(pattern: &str, text: &str) -> Vec<String> {
    Regex::new(pattern).unwrap().captures_iter(text).map(|c| unescape(c.iter().skip(1).flatten().next().unwrap().as_str())).collect()
}

fn dictionary() -> BTreeMap<String, String> {
    let entry = Regex::new(r#"(?m)^  "((?:[^"\\]|\\.)*)":\s+"((?:[^"\\]|\\.)*)",$"#).unwrap();
    let text = read("../frontend/de.js");
    let found: Vec<_> = entry.captures_iter(&text).map(|c| (unescape(&c[1]), unescape(&c[2]))).collect();
    let entries = text.lines().filter(|l| l.starts_with("  \"")).count();
    let map: BTreeMap<_, _> = found.iter().cloned().collect();
    assert_eq!((found.len(), map.len()), (entries, entries), "an entry is written differently or twice");
    map
}

/// Texts passed to the functions of i18n.js.
fn script_texts() -> BTreeSet<String> {
    const TEXT: &str = r#""((?:[^"\\]|\\.)*)""#;
    let mut found = BTreeSet::new();
    for file in ["../frontend/i18n.js", "../frontend/app.js", "../frontend/editor.js", "../frontend/compare.js"] {
        let code = read(file);
        found.extend(find(&format!(r"\b[tN]\({TEXT}"), &code));
        found.extend(find(&format!(r"\bt\([^,()]*\? N?\(?{TEXT}"), &code));
        found.extend(find(&format!(r"\btn\([^,]*(?:\([^)]*\))?[^,]*, {TEXT}"), &code));
        found.extend(find(&format!(r"\btn\([^,]*(?:\([^)]*\))?[^,]*, {TEXT}, {TEXT}").replacen(TEXT, r#""(?:[^"\\]|\\.)*""#, 1), &code));
    }
    found.remove("…"); // a comment
    found
}

/// Texts and attributes of the page, as `collectTexts` in i18n.js finds them.
fn page_texts() -> BTreeSet<String> {
    let html = read("../frontend/index.html");
    let body = html.split_once("<body").unwrap().1;
    let body = Regex::new(r"(?s)<!--.*?-->").unwrap().replace_all(body, "").into_owned();
    let body = Regex::new(r"(?s)<code.*?</code>").unwrap().replace_all(&body, "").into_owned();
    let mut found = find(r#"(?:title|placeholder|aria-label)="([^"]*)""#, &body);
    found.extend(find(r">([^<>]+)<", &body));
    let plain = |s: String| s.split_whitespace().collect::<Vec<_>>().join(" ").replace("&amp;", "&");
    found.into_iter().map(plain).collect()
}

/// A text with its placeholders blanked out: names differ between Rust and
/// JavaScript.
fn shape(text: &str) -> String {
    Regex::new(r"(\{[^{}]*\})+").unwrap().replace_all(text.trim_start_matches(". ").trim(), "{}").into_owned()
}

fn rust_code() -> String {
    let tests = Regex::new(r"(?s)\n(/// End-to-end[^\n]*\n(///[^\n]*\n)*)?#\[cfg\(test\)\]\n(pub )?mod (tests|e2e) \{.*").unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path());
    files
        .filter(|p| !p.to_string_lossy().ends_with("_tests.rs"))
        .map(|p| tests.replace(&std::fs::read_to_string(p).unwrap(), "").into_owned())
        .collect()
}

/// What the backend tells the user.
fn messages(code: &str) -> BTreeSet<String> {
    const TEXT: &str = r#"\s*(?:format!\()?\s*"((?:[^"\\]|\\(?s:.))*)""#;
    let mut found = BTreeSet::new();
    for start in [
        r"(?:Err|ok_or|Without|failed|Failed)\(",
        r"(?:ok_or_else|map_err)\(\|\w*\|(?: \{)?",
        r"error = Some\(",
        r"check_no_range_flags\([^,]+,",
        r"note_captions\(app, &job\.id,",
        r"CPU · Software.*card.*=>",
        r"\b(?:name|description|detail):",
        r"io::Error::(?:other|new)\((?:io::ErrorKind::\w+,)?",
    ] {
        found.extend(find(&format!("{start}{TEXT}"), code));
    }
    // Whole sentences, and what `linux_gpu` and `hardware` call a card.
    found.extend(code.lines().flat_map(|l| find(r#""((?:[^"\\]|\\.)*)""#, l)).filter(|s| {
        let sentence = s.starts_with(char::is_uppercase) && s.contains(' ') && s.ends_with(['.', '?']);
        sentence || s.ends_with(" graphics") || s.starts_with("Graphics card ") || s.starts_with("CPU · ")
    }));
    // Not shown.
    found.retain(|s| !["Cancelled", "Shrink Smithy"].contains(&&**s) && !s.starts_with("NTSTATUS"));
    found.retain(|s| Regex::new(r"[A-Za-z]{2}").unwrap().is_match(&shape(s).replace("{}", "")));
    found
}

#[test]
fn every_text_has_a_german_entry() {
    let de = dictionary();
    let shapes: BTreeSet<String> = de.keys().map(|k| shape(k)).collect();
    let code = rust_code();
    // Flags, formats and signs are no words.
    let value = Regex::new(r"^(-.*|[a-z0-9]+|[^\p{L}]*)$").unwrap();
    let mut missing: Vec<String> = script_texts().into_iter().collect();
    missing.extend(page_texts().into_iter().filter(|k| !value.is_match(k)));
    missing.retain(|k| !de.contains_key(k) && !SAME.contains(&&**k));
    missing.extend(messages(&code).into_iter().filter(|m| !shapes.contains(&shape(m)) && !SAME.contains(&&**m)));
    assert!(missing.is_empty(), "without a German entry:\n{}", missing.join("\n"));
}

#[test]
fn placeholders_are_the_same_in_german() {
    let names = |s: &str| find(r"\{(\w+)\}", s).into_iter().collect::<BTreeSet<_>>();
    for (key, text) in dictionary() {
        assert_eq!(names(&key), names(&text), "{key}");
        assert_eq!(key.matches("<code>").count(), text.matches("<code>").count(), "{key}");
        assert!(!text.trim().is_empty() && text.trim() == text, "{key}");
    }
}

#[test]
fn no_entry_is_left_over() {
    let code = rust_code();
    let mut literals: BTreeSet<String> = messages(&code).iter().map(|s| shape(s)).collect();
    // Line by line, so that a lone quotation mark spoils only its own line.
    literals.extend(code.lines().flat_map(|l| find(r#""((?:[^"\\]|\\.)*)""#, l)).map(|s| shape(&s)));
    let used: BTreeSet<String> = script_texts().into_iter().chain(page_texts()).collect();
    let unused: Vec<String> =
        dictionary().into_keys().filter(|k| !used.contains(k) && !literals.contains(&shape(k))).collect();
    assert!(unused.is_empty(), "not used any more:\n{}", unused.join("\n"));
}
