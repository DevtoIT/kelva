use std::fmt::Write as _;

use super::MdxError;

#[derive(Debug, Clone, PartialEq)]
pub enum FrontmatterValue {
    String(String),
    Integer(i64),
    Float(f64),
    Bool(bool),
    Array(Vec<FrontmatterValue>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrontmatterEntry {
    pub key: String,
    pub value: FrontmatterValue,
}

pub fn extract_frontmatter(source: &str) -> Result<(Vec<FrontmatterEntry>, &str), MdxError> {
    let (entries, body, _) = extract_frontmatter_with_line(source)?;
    Ok((entries, body))
}

pub(super) fn extract_frontmatter_with_line(
    source: &str,
) -> Result<(Vec<FrontmatterEntry>, &str, u32), MdxError> {
    let trimmed = source.strip_prefix('\u{feff}').unwrap_or(source);
    let Some(after_open) = strip_opening_fence(trimmed) else {
        return Ok((Vec::new(), trimmed, 1));
    };

    let mut offset = 0;
    let mut closing_range = None;
    let mut line_count: u32 = 1;
    for line in after_open.split_inclusive('\n') {
        line_count += 1;
        let stripped = line.trim_end_matches(['\r', '\n']);
        if stripped == "---" || stripped == "..." {
            closing_range = Some((offset, offset + line.len(), line_count + 1));
            break;
        }
        offset += line.len();
    }

    let Some((yaml_end, body_start, body_start_line)) = closing_range else {
        return Err(MdxError {
            message: "unterminated YAML frontmatter block (missing closing `---`)".to_owned(),
            line: Some(1),
        });
    };

    let yaml = &after_open[..yaml_end];
    let body = &after_open[body_start..];
    let entries = parse_yaml_entries(yaml)?;
    Ok((entries, body, body_start_line))
}

fn strip_opening_fence(input: &str) -> Option<&str> {
    if let Some(rest) = input.strip_prefix("---\r\n") {
        Some(rest)
    } else {
        input.strip_prefix("---\n")
    }
}

fn parse_yaml_entries(yaml: &str) -> Result<Vec<FrontmatterEntry>, MdxError> {
    let lines: Vec<&str> = yaml.lines().collect();
    let mut entries = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let raw = lines[i];
        let src_line = (i as u32) + 2;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i += 1;
            continue;
        }

        if raw.starts_with([' ', '\t']) {
            return Err(MdxError {
                message: format!(
                    "unexpected indented frontmatter line {src_line}: nested YAML mappings are not supported"
                ),
                line: Some(src_line),
            });
        }

        let Some(colon_idx) = find_key_colon(raw) else {
            return Err(MdxError {
                message: format!("invalid frontmatter line {src_line}: expected `key: value`"),
                line: Some(src_line),
            });
        };

        let key = unquote_key(raw[..colon_idx].trim());
        if key.is_empty() {
            return Err(MdxError {
                message: format!("empty frontmatter key on line {src_line}"),
                line: Some(src_line),
            });
        }

        let rest = strip_inline_comment(raw[colon_idx + 1..].trim());
        if rest.is_empty() {
            let mut items = Vec::new();
            i += 1;
            while i < lines.len() {
                let next_raw = lines[i];
                let next_line = (i as u32) + 2;
                let next_trimmed = next_raw.trim();
                if next_trimmed.is_empty() || next_trimmed.starts_with('#') {
                    i += 1;
                    continue;
                }
                if let Some(item_str) = next_trimmed
                    .strip_prefix("- ")
                    .or_else(|| (next_trimmed == "-").then_some(""))
                {
                    items.push(parse_value(
                        strip_inline_comment(item_str.trim()),
                        next_line,
                    )?);
                    i += 1;
                } else if next_raw.starts_with([' ', '\t']) {
                    return Err(MdxError {
                        message: format!(
                            "nested YAML mapping under frontmatter key `{key}` on line {next_line} is not supported"
                        ),
                        line: Some(next_line),
                    });
                } else {
                    break;
                }
            }
            if items.is_empty() {
                entries.push(FrontmatterEntry {
                    key,
                    value: FrontmatterValue::String(String::new()),
                });
            } else {
                entries.push(FrontmatterEntry {
                    key,
                    value: FrontmatterValue::Array(items),
                });
            }
        } else {
            let value = parse_value(rest, src_line)?;
            entries.push(FrontmatterEntry { key, value });
            i += 1;
        }
    }

    Ok(entries)
}

#[derive(Default)]
struct QuoteState {
    in_single: bool,
    in_double: bool,
    prev_escape: bool,
}

impl QuoteState {
    const fn is_quoted(&self) -> bool {
        self.in_single || self.in_double
    }

    const fn step(&mut self, ch: char) -> bool {
        if self.in_double {
            if self.prev_escape {
                self.prev_escape = false;
            } else if ch == '\\' {
                self.prev_escape = true;
            } else if ch == '"' {
                self.in_double = false;
            }
            return true;
        }
        if self.in_single {
            if ch == '\'' {
                self.in_single = false;
            }
            return true;
        }
        match ch {
            '"' => {
                self.in_double = true;
                true
            }
            '\'' => {
                self.in_single = true;
                true
            }
            _ => false,
        }
    }
}

fn find_key_colon(line: &str) -> Option<usize> {
    let mut quotes = QuoteState::default();
    for (idx, ch) in line.char_indices() {
        if quotes.step(ch) {
            continue;
        }
        if ch == ':' {
            return Some(idx);
        }
    }
    None
}

fn unquote_key(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        raw[1..raw.len() - 1].to_owned()
    } else {
        raw.to_owned()
    }
}

fn strip_inline_comment(raw: &str) -> &str {
    let mut quotes = QuoteState::default();
    let mut prev_space = true;

    for (idx, ch) in raw.char_indices() {
        if quotes.step(ch) {
            prev_space = false;
            continue;
        }
        match ch {
            '#' if prev_space => return raw[..idx].trim_end(),
            c if c.is_whitespace() => prev_space = true,
            _ => prev_space = false,
        }
    }
    raw.trim_end()
}

fn parse_value(raw: &str, line: u32) -> Result<FrontmatterValue, MdxError> {
    if raw.starts_with('{') {
        return Err(MdxError {
            message: format!(
                "inline YAML object on frontmatter line {line} is not supported; use top-level scalar or array entries"
            ),
            line: Some(line),
        });
    }
    if let Some(after_open) = raw.strip_prefix('[') {
        let Some(inner) = after_open.strip_suffix(']') else {
            return Err(MdxError {
                message: format!("unterminated array in frontmatter on line {line}"),
                line: Some(line),
            });
        };
        let mut items = Vec::new();
        for part in split_flow_items(inner, line)? {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                items.push(parse_value(trimmed, line)?);
            }
        }
        return Ok(FrontmatterValue::Array(items));
    }
    Ok(parse_scalar(raw))
}

fn split_flow_items(input: &str, line: u32) -> Result<Vec<&str>, MdxError> {
    let mut items = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut quotes = QuoteState::default();

    for (idx, ch) in input.char_indices() {
        if quotes.step(ch) {
            continue;
        }
        match ch {
            '[' => depth += 1,
            ']' => {
                depth = depth.checked_sub(1).ok_or_else(|| MdxError {
                    message: "unmatched `]` in frontmatter array".to_owned(),
                    line: Some(line),
                })?;
            }
            ',' if depth == 0 => {
                items.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }

    if quotes.is_quoted() || depth != 0 {
        return Err(MdxError {
            message: "unterminated string or array in frontmatter".to_owned(),
            line: Some(line),
        });
    }

    items.push(&input[start..]);
    Ok(items)
}

fn parse_scalar(raw: &str) -> FrontmatterValue {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        return FrontmatterValue::String(unescape_double_quoted(&raw[1..raw.len() - 1]));
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return FrontmatterValue::String(raw[1..raw.len() - 1].replace("''", "'"));
    }
    match raw {
        "true" | "True" | "TRUE" => return FrontmatterValue::Bool(true),
        "false" | "False" | "FALSE" => return FrontmatterValue::Bool(false),
        _ => {}
    }
    if let Ok(i) = raw.parse::<i64>() {
        return FrontmatterValue::Integer(i);
    }
    if let Ok(f) = raw.parse::<f64>()
        && f.is_finite()
    {
        return FrontmatterValue::Float(f);
    }
    FrontmatterValue::String(raw.to_owned())
}

fn unescape_double_quoted(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') | None => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn emit_meta_export(entries: &[FrontmatterEntry]) -> String {
    let mut out = String::from("export const meta = {");
    for (idx, entry) in entries.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        } else {
            out.push(' ');
        }
        if is_js_ident(&entry.key) {
            out.push_str(&entry.key);
        } else {
            push_js_string(&mut out, &entry.key);
        }
        out.push_str(": ");
        push_js_value(&mut out, &entry.value);
    }
    if !entries.is_empty() {
        out.push(' ');
    }
    out.push_str("};\n");
    out
}

fn push_js_value(out: &mut String, val: &FrontmatterValue) {
    match val {
        FrontmatterValue::String(s) => push_js_string(out, s),
        FrontmatterValue::Integer(i) => {
            let _ = write!(out, "{i}");
        }
        FrontmatterValue::Float(f) => {
            let _ = write!(out, "{f}");
        }
        FrontmatterValue::Bool(b) => {
            out.push_str(if *b { "true" } else { "false" });
        }
        FrontmatterValue::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                push_js_value(out, item);
            }
            out.push(']');
        }
    }
}

pub(super) fn push_js_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn is_js_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}
