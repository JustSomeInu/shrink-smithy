//! Incremental parser for HandBrakeCLI `--json` output.
//!
//! HandBrakeCLI prints labeled, pretty-printed JSON blocks such as
//! `Version: {`, `JSON Title Set: {` and `Progress: {` on stdout, interleaved
//! with plain log lines. We detect a `Label: {` header, then track brace depth
//! (string- and escape-aware) until the block closes.

#[derive(Debug, Clone, PartialEq)]
pub struct JsonBlock {
    pub label: String,
    pub value: serde_json::Value,
}

#[derive(Default)]
pub struct JsonBlockParser {
    label: Option<String>,
    buf: String,
    depth: i32,
    in_string: bool,
    escaped: bool,
}

impl JsonBlockParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one line (without trailing newline). Returns completed blocks.
    pub fn push_line(&mut self, line: &str) -> Vec<JsonBlock> {
        let mut out = Vec::new();
        let mut rest: &str = line;

        loop {
            if self.label.is_none() {
                match find_header(rest) {
                    Some((label, body_start)) => {
                        self.label = Some(label);
                        self.buf.clear();
                        self.depth = 0;
                        self.in_string = false;
                        self.escaped = false;
                        rest = &rest[body_start..];
                    }
                    None => return out,
                }
            }

            // Inside a block: scan characters until depth returns to zero.
            let mut consumed = rest.len();
            let mut closed = false;
            for (i, c) in rest.char_indices() {
                self.buf.push(c);
                if self.in_string {
                    if self.escaped {
                        self.escaped = false;
                    } else if c == '\\' {
                        self.escaped = true;
                    } else if c == '"' {
                        self.in_string = false;
                    }
                    continue;
                }
                match c {
                    '"' => self.in_string = true,
                    '{' | '[' => self.depth += 1,
                    '}' | ']' => {
                        self.depth -= 1;
                        if self.depth == 0 {
                            consumed = i + c.len_utf8();
                            closed = true;
                            break;
                        }
                    }
                    _ => {}
                }
            }

            if closed {
                let label = self.label.take().unwrap_or_default();
                let text = std::mem::take(&mut self.buf);
                if let Ok(value) = serde_json::from_str(&text) {
                    out.push(JsonBlock { label, value });
                }
                rest = &rest[consumed..];
                if rest.trim().is_empty() {
                    return out;
                }
            } else {
                self.buf.push('\n');
                return out;
            }
        }
    }
}

/// Finds `Label: {` where Label is made of letters/spaces. Returns the label and
/// the byte offset of the opening brace.
fn find_header(line: &str) -> Option<(String, usize)> {
    let colon = line.find(": {")?;
    let label = line[..colon].trim();
    if label.is_empty() || !label.chars().all(|c| c.is_ascii_alphabetic() || c == ' ') {
        return None;
    }
    Some((label.to_string(), colon + 2))
}

/// Parses a whole captured stdout into blocks.
pub fn parse_all(text: &str) -> Vec<JsonBlock> {
    let mut p = JsonBlockParser::new();
    text.lines().flat_map(|l| p.push_line(l)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multiline_labeled_blocks_mixed_with_logs() {
        let text = "[12:00:00] hb_init: starting libhb thread\n\
Version: {\n    \"VersionString\": \"1.11.2\"\n}\n\
some log line with { brace\n\
JSON Title Set: {\n    \"TitleList\": [\n        {\"Name\": \"a } b\"}\n    ]\n}\n";
        let blocks = parse_all(text);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].label, "Version");
        assert_eq!(blocks[0].value["VersionString"], "1.11.2");
        assert_eq!(blocks[1].label, "JSON Title Set");
        assert_eq!(blocks[1].value["TitleList"][0]["Name"], "a } b");
    }

    #[test]
    fn handles_escaped_quotes_and_single_line_blocks() {
        let blocks = parse_all("Progress: {\"State\": \"WORKING\", \"x\": \"q\\\"}\"}");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].value["State"], "WORKING");
    }

    #[test]
    fn streaming_line_by_line() {
        let mut p = JsonBlockParser::new();
        assert!(p.push_line("Progress: {").is_empty());
        assert!(p.push_line("  \"State\": \"WORKDONE\",").is_empty());
        assert!(p.push_line("  \"WorkDone\": {\"Error\": 0}").is_empty());
        let b = p.push_line("}");
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].value["WorkDone"]["Error"], 0);
    }

    #[test]
    fn ignores_non_header_colon_lines() {
        assert!(parse_all("[15:26:47] thread 1: {weird}\nEncoder: x265").is_empty());
    }
}
