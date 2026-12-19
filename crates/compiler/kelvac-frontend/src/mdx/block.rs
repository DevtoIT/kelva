use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use kelvac_ir::wire::is_void_html_element;

use super::frontmatter::push_js_string;
use super::highlight::{MdxHighlightConfig, highlight_code_jsx, is_supported_lang};
use super::inline::{
    JsBraceScanner, compile_inline, extract_tag_name, scan_balanced_braces, scan_inline_jsx_tag,
};

#[derive(Debug)]
pub(super) struct EsmBlock {
    pub(super) start_line: u32,
    pub(super) text: String,
}

#[derive(Debug)]
pub(super) struct JsxBlock {
    pub(super) start_line: u32,
    pub(super) jsx: String,
}

#[derive(Debug, Default)]
pub(super) struct CompiledBody {
    pub(super) esm_statements: Vec<EsmBlock>,
    pub(super) jsx_blocks: Vec<JsxBlock>,
    pub(super) has_default_export: bool,
}

#[derive(Default)]
struct HeadingSlugger {
    counts: HashMap<String, usize>,
    used: HashSet<String>,
}

impl HeadingSlugger {
    fn slug(&mut self, text: &str) -> Option<String> {
        let base = slugify_heading(text);
        if base.is_empty() {
            return None;
        }
        if self.used.insert(base.clone()) {
            self.counts.entry(base.clone()).or_insert(1);
            return Some(base);
        }
        let mut n = self.counts.get(&base).copied().unwrap_or(1) + 1;
        loop {
            let candidate = format!("{base}-{n}");
            if self.used.insert(candidate.clone()) {
                self.counts.insert(base, n);
                return Some(candidate);
            }
            n += 1;
        }
    }
}

fn slugify_heading(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub(super) fn compile_blocks(
    source: &str,
    base_line: u32,
    allow_esm: bool,
    highlight: &MdxHighlightConfig,
) -> CompiledBody {
    let mut slugger = HeadingSlugger::default();
    compile_blocks_with_slugger(source, base_line, allow_esm, highlight, &mut slugger)
}

fn compile_blocks_with_slugger(
    source: &str,
    base_line: u32,
    allow_esm: bool,
    highlight: &MdxHighlightConfig,
    slugger: &mut HeadingSlugger,
) -> CompiledBody {
    let normalized = if source.contains("\r\n") {
        Cow::Owned(source.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(source)
    };
    let lines: Vec<&str> = normalized.lines().collect();
    let mut out = CompiledBody::default();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        let start_line = base_line.saturating_add(i as u32);

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        if allow_esm && is_esm_start(trimmed) {
            let (stmt, next_i, is_default) = consume_esm_statement(&lines, i);
            if is_default {
                out.has_default_export = true;
            }
            out.esm_statements.push(EsmBlock {
                start_line,
                text: stmt,
            });
            i = next_i;
            continue;
        }

        if let Some((fence_char, fence_len, info)) = parse_fence_open(trimmed) {
            let (code_jsx, next_i) =
                consume_fenced_code(&lines, i + 1, fence_char, fence_len, info, highlight);
            out.jsx_blocks.push(JsxBlock {
                start_line,
                jsx: code_jsx,
            });
            i = next_i;
            continue;
        }

        if let Some((level, content)) = parse_atx_heading(trimmed) {
            let inline = compile_inline(content);
            let jsx = match slugger.slug(content) {
                Some(id) => format!("<h{level} id=\"{id}\">{inline}</h{level}>"),
                None => format!("<h{level}>{inline}</h{level}>"),
            };
            out.jsx_blocks.push(JsxBlock { start_line, jsx });
            i += 1;
            continue;
        }

        if is_thematic_break(trimmed) {
            out.jsx_blocks.push(JsxBlock {
                start_line,
                jsx: "<hr />".to_owned(),
            });
            i += 1;
            continue;
        }

        if trimmed.starts_with('>') {
            let (bq_jsx, next_i) = consume_blockquote(&lines, i, start_line, highlight, slugger);
            out.jsx_blocks.push(JsxBlock {
                start_line,
                jsx: bq_jsx,
            });
            i = next_i;
            continue;
        }

        if is_table_start(&lines, i, trimmed) {
            let (table_jsx, next_i) = consume_table(&lines, i);
            out.jsx_blocks.push(JsxBlock {
                start_line,
                jsx: table_jsx,
            });
            i = next_i;
            continue;
        }

        if parse_list_marker(line).is_some() {
            let (list_jsx, next_i) = consume_list(&lines, i, base_line, highlight, slugger);
            out.jsx_blocks.push(JsxBlock {
                start_line,
                jsx: list_jsx,
            });
            i = next_i;
            continue;
        }

        if starts_jsx_block(trimmed) {
            let (jsx_block, next_i) = consume_jsx_block(&lines, i, start_line, highlight, slugger);
            out.jsx_blocks.push(JsxBlock {
                start_line,
                jsx: jsx_block,
            });
            i = next_i;
            continue;
        }

        if trimmed.starts_with('{')
            && let Some((expr_block, next_i)) = consume_jsx_expression_block(&lines, i)
        {
            out.jsx_blocks.push(JsxBlock {
                start_line,
                jsx: expr_block,
            });
            i = next_i;
            continue;
        }

        let (para_jsx, next_i) = consume_paragraph(&lines, i, allow_esm);
        out.jsx_blocks.push(JsxBlock {
            start_line,
            jsx: para_jsx,
        });
        i = next_i;
    }

    out
}

fn is_valid_import_binding(after: &str) -> bool {
    if after.starts_with(['{', '*', '"', '\'']) {
        return true;
    }
    let bytes = after.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
        return false;
    }
    let mut i = 1;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'$')) {
        i += 1;
    }
    let tail = after[i..].trim_start();
    tail.starts_with(',')
        || tail.starts_with('=')
        || tail
            .strip_prefix("from")
            .is_some_and(|r| r.is_empty() || r.starts_with([' ', '\t', '"', '\'']))
}

fn is_esm_start(trimmed: &str) -> bool {
    if let Some(rest) = trimmed.strip_prefix("import") {
        if rest.starts_with(['{', '*', '"', '\'']) {
            return true;
        }
        if let Some(after_ws) = rest.strip_prefix([' ', '\t']) {
            let after = after_ws.trim_start();
            return is_valid_import_binding(after)
                || after
                    .strip_prefix("type")
                    .filter(|r| r.starts_with([' ', '\t', '{', '*']))
                    .is_some_and(|r| is_valid_import_binding(r.trim_start()));
        }
        return false;
    }
    if let Some(rest) = trimmed.strip_prefix("export") {
        if rest.starts_with(['{', '*']) {
            return true;
        }
        if let Some(after_ws) = rest.strip_prefix([' ', '\t']) {
            let after = after_ws.trim_start();
            return [
                "const ",
                "let ",
                "var ",
                "function ",
                "function(",
                "async ",
                "class ",
                "type ",
                "interface ",
                "enum ",
                "default ",
                "declare ",
            ]
            .iter()
            .any(|kw| after.starts_with(kw))
                || after.starts_with(['{', '*']);
        }
    }
    false
}

fn consume_esm_statement(lines: &[&str], start: usize) -> (String, usize, bool) {
    let mut stmt = String::new();
    let mut i = start;
    let mut scanner = JsBraceScanner::default();
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;

    while i < lines.len() {
        let line = lines[i];
        if i > start {
            stmt.push('\n');
        }
        stmt.push_str(line);

        scanner.feed_esm_line(line.as_bytes(), &mut paren_depth, &mut bracket_depth);

        i += 1;
        if !scanner.is_open() && paren_depth == 0 && bracket_depth == 0 {
            let trimmed_end = line.trim_end();
            if trimmed_end.ends_with(';')
                || trimmed_end.ends_with('}')
                || i >= lines.len()
                || lines[i].trim().is_empty()
                || is_esm_start(lines[i].trim())
            {
                break;
            }
            let next_trimmed = lines[i].trim();
            if !next_trimmed.starts_with("from ")
                && !next_trimmed.starts_with("as ")
                && !trimmed_end.ends_with(',')
                && !trimmed_end.ends_with('=')
            {
                break;
            }
        }
    }

    let is_default = stmt
        .trim_start()
        .strip_prefix("export")
        .is_some_and(|r| r.trim_start().starts_with("default"));
    (stmt, i, is_default)
}

fn parse_fence_open(trimmed: &str) -> Option<(u8, usize, &str)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = trimmed[count..].trim();
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first, count, info))
}

fn consume_fenced_code(
    lines: &[&str],
    start: usize,
    fence_char: u8,
    fence_len: usize,
    info: &str,
    highlight: &MdxHighlightConfig,
) -> (String, usize) {
    let mut code = String::new();
    let mut i = start;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        let close_count = trimmed.bytes().take_while(|&b| b == fence_char).count();
        if close_count >= fence_len && trimmed[close_count..].trim().is_empty() {
            i += 1;
            break;
        }
        if !code.is_empty() || i > start {
            code.push('\n');
        }
        code.push_str(lines[i]);
        i += 1;
    }

    let lang = info.split_whitespace().next().unwrap_or("");
    let mut out = String::from("<pre><code");
    if !lang.is_empty() {
        out.push_str(" className={");
        push_js_string(&mut out, &format!("language-{lang}"));
        out.push('}');
    }
    out.push('>');
    if highlight.enabled && is_supported_lang(lang) {
        highlight_code_jsx(&mut out, lang, &code, &highlight.classes);
    } else {
        out.push('{');
        push_js_string(&mut out, &code);
        out.push('}');
    }
    out.push_str("</code></pre>");
    (out, i)
}

fn parse_atx_heading(trimmed: &str) -> Option<(usize, &str)> {
    let level = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &trimmed[level..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let mut content = rest.trim();
    let without_trailing_hashes = content.trim_end_matches('#');
    if without_trailing_hashes.is_empty() || without_trailing_hashes.ends_with([' ', '\t']) {
        content = without_trailing_hashes.trim_end();
    }
    Some((level, content))
}

fn is_thematic_break(trimmed: &str) -> bool {
    let mut marker: Option<u8> = None;
    let mut count = 0usize;
    for b in trimmed.bytes() {
        if b == b' ' || b == b'\t' {
            continue;
        }
        if matches!(b, b'-' | b'*' | b'_') {
            if let Some(m) = marker {
                if m != b {
                    return false;
                }
            } else {
                marker = Some(b);
            }
            count += 1;
        } else {
            return false;
        }
    }
    count >= 3
}

fn consume_blockquote(
    lines: &[&str],
    start: usize,
    start_line: u32,
    highlight: &MdxHighlightConfig,
    slugger: &mut HeadingSlugger,
) -> (String, usize) {
    let mut inner_lines = Vec::new();
    let mut i = start;
    while i < lines.len() {
        let trimmed = lines[i].trim_start();
        if let Some(after) = trimmed.strip_prefix('>') {
            let stripped = after.strip_prefix(' ').unwrap_or(after);
            inner_lines.push(stripped);
            i += 1;
        } else {
            break;
        }
    }
    let inner_src = inner_lines.join("\n");
    let compiled = compile_blocks_with_slugger(&inner_src, start_line, false, highlight, slugger);
    let inner_jsx: Vec<&str> = compiled.jsx_blocks.iter().map(|b| b.jsx.as_str()).collect();
    (
        format!("<blockquote>\n{}\n</blockquote>", inner_jsx.join("\n")),
        i,
    )
}

#[derive(Clone, Copy)]
enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

fn is_table_start(lines: &[&str], idx: usize, trimmed: &str) -> bool {
    idx + 1 < lines.len() && trimmed.contains('|') && is_table_delimiter(lines[idx + 1].trim())
}

fn is_table_delimiter(trimmed: &str) -> bool {
    if !trimmed.contains('-') {
        return false;
    }
    let cells = split_table_row(trimmed);
    if cells.is_empty() {
        return false;
    }
    cells.iter().all(|cell| {
        let c = cell.trim();
        let inner = c.strip_prefix(':').unwrap_or(c);
        let inner = inner.strip_suffix(':').unwrap_or(inner);
        !inner.is_empty() && inner.bytes().all(|b| b == b'-')
    })
}

fn parse_table_alignments(trimmed: &str) -> Vec<TableAlign> {
    split_table_row(trimmed)
        .into_iter()
        .map(|cell| {
            let c = cell.trim();
            match (c.starts_with(':'), c.ends_with(':')) {
                (true, true) => TableAlign::Center,
                (true, false) => TableAlign::Left,
                (false, true) => TableAlign::Right,
                (false, false) => TableAlign::None,
            }
        })
        .collect()
}

fn split_table_row(row: &str) -> Vec<String> {
    let trimmed = row.trim();
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);

    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = inner.chars().peekable();
    let mut in_code = false;

    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            current.push('|');
            chars.next();
            continue;
        }
        if ch == '`' {
            in_code = !in_code;
            current.push(ch);
            continue;
        }
        if ch == '|' && !in_code {
            cells.push(current.trim().to_owned());
            current.clear();
            continue;
        }
        current.push(ch);
    }
    cells.push(current.trim().to_owned());
    cells
}

fn consume_table(lines: &[&str], start: usize) -> (String, usize) {
    let headers = split_table_row(lines[start]);
    let aligns = parse_table_alignments(lines[start + 1].trim());
    let col_count = headers.len().max(aligns.len());

    let mut out = String::from("<table>\n<thead>\n<tr>");
    for col in 0..col_count {
        let cell = headers.get(col).map_or("", String::as_str);
        let align = aligns.get(col).copied().unwrap_or(TableAlign::None);
        write_table_cell(&mut out, "th", cell, align);
    }
    out.push_str("</tr>\n</thead>");

    let mut i = start + 2;
    let mut body_rows = Vec::new();
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() || !trimmed.contains('|') {
            break;
        }
        body_rows.push(split_table_row(trimmed));
        i += 1;
    }

    if !body_rows.is_empty() {
        out.push_str("\n<tbody>");
        for row in body_rows {
            out.push_str("\n<tr>");
            for col in 0..col_count {
                let cell = row.get(col).map_or("", String::as_str);
                let align = aligns.get(col).copied().unwrap_or(TableAlign::None);
                write_table_cell(&mut out, "td", cell, align);
            }
            out.push_str("</tr>");
        }
        out.push_str("\n</tbody>");
    }

    out.push_str("\n</table>");
    (out, i)
}

fn write_table_cell(out: &mut String, tag: &str, content: &str, align: TableAlign) {
    out.push('<');
    out.push_str(tag);
    match align {
        TableAlign::None => {}
        TableAlign::Left => out.push_str(" style=\"text-align: left\""),
        TableAlign::Center => out.push_str(" style=\"text-align: center\""),
        TableAlign::Right => out.push_str(" style=\"text-align: right\""),
    }
    out.push('>');
    out.push_str(&compile_inline(content));
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Unordered,
    Ordered(u64),
}

struct ListMarker<'a> {
    indent: usize,
    kind: ListKind,
    content_indent: usize,
    content: &'a str,
}

fn parse_list_marker(line: &str) -> Option<ListMarker<'_>> {
    let indent = line.bytes().take_while(|&b| b == b' ').count();
    let rest = &line[indent..];
    let bytes = rest.as_bytes();
    let first = *bytes.first()?;

    if matches!(first, b'-' | b'*' | b'+') {
        if matches!(bytes.get(1), Some(b' ' | b'\t')) {
            return Some(ListMarker {
                indent,
                kind: ListKind::Unordered,
                content_indent: indent + 2,
                content: &rest[2..],
            });
        }
        return None;
    }

    if first.is_ascii_digit() {
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0
            && digits <= 9
            && matches!(bytes.get(digits), Some(b'.' | b')'))
            && matches!(bytes.get(digits + 1), Some(b' ' | b'\t'))
            && let Ok(num) = rest[..digits].parse::<u64>()
        {
            return Some(ListMarker {
                indent,
                kind: ListKind::Ordered(num),
                content_indent: indent + digits + 2,
                content: &rest[digits + 2..],
            });
        }
    }

    None
}

fn consume_list(
    lines: &[&str],
    start: usize,
    base_line: u32,
    highlight: &MdxHighlightConfig,
    slugger: &mut HeadingSlugger,
) -> (String, usize) {
    let Some(first_marker) = parse_list_marker(lines[start]) else {
        return (String::new(), start + 1);
    };
    let base_indent = first_marker.indent;
    let is_ordered = matches!(first_marker.kind, ListKind::Ordered(_));
    let start_num = match first_marker.kind {
        ListKind::Ordered(n) => n,
        ListKind::Unordered => 1,
    };

    let mut items: Vec<String> = Vec::new();
    let mut i = start;

    while i < lines.len() {
        let item_start_line = base_line.saturating_add(i as u32);
        let Some(marker) = parse_list_marker(lines[i]) else {
            break;
        };
        let same_kind = matches!(
            (is_ordered, marker.kind),
            (true, ListKind::Ordered(_)) | (false, ListKind::Unordered)
        );
        if marker.indent != base_indent || !same_kind {
            break;
        }

        let content_indent = marker.content_indent;
        let mut item_lines = vec![marker.content];
        i += 1;

        while i < lines.len() {
            let line = lines[i];
            if line.trim().is_empty() {
                if i + 1 < lines.len() {
                    let next = lines[i + 1];
                    let next_indent = next.bytes().take_while(|&b| b == b' ').count();
                    if next_indent >= content_indent {
                        item_lines.push("");
                        i += 1;
                        continue;
                    }
                    if let Some(next_marker) = parse_list_marker(next)
                        && next_marker.indent == base_indent
                    {
                        i += 1;
                        break;
                    }
                }
                break;
            }
            let cur_indent = line.bytes().take_while(|&b| b == b' ').count();
            if cur_indent >= content_indent {
                item_lines.push(&line[content_indent.min(line.len())..]);
                i += 1;
            } else {
                let trimmed = line.trim();
                if parse_list_marker(line).is_some()
                    || parse_fence_open(trimmed).is_some()
                    || parse_atx_heading(trimmed).is_some()
                    || is_thematic_break(trimmed)
                    || trimmed.starts_with('>')
                    || starts_jsx_block(trimmed)
                    || is_table_start(lines, i, trimmed)
                {
                    break;
                }
                item_lines.push(line.trim_start());
                i += 1;
            }
        }

        items.push(render_list_item(
            &item_lines,
            item_start_line,
            highlight,
            slugger,
        ));
    }

    let mut out = String::new();
    if is_ordered {
        if start_num == 1 {
            out.push_str("<ol>\n");
        } else {
            let _ = writeln!(out, "<ol start={{{start_num}}}>");
        }
    } else {
        out.push_str("<ul>\n");
    }
    for item in items {
        out.push_str(&item);
        out.push('\n');
    }
    out.push_str(if is_ordered { "</ol>" } else { "</ul>" });
    (out, i)
}

fn render_list_item(
    item_lines: &[&str],
    start_line: u32,
    highlight: &MdxHighlightConfig,
    slugger: &mut HeadingSlugger,
) -> String {
    let first = item_lines.first().copied().unwrap_or("");
    let (checkbox, adjusted_first) = if let Some(rest) = first
        .strip_prefix("[x] ")
        .or_else(|| first.strip_prefix("[X] "))
    {
        (Some(true), rest)
    } else if let Some(rest) = first.strip_prefix("[ ] ") {
        (Some(false), rest)
    } else {
        (None, first)
    };

    let has_nested_block = item_lines.iter().skip(1).any(|l| {
        let t = l.trim();
        t.is_empty()
            || parse_list_marker(l).is_some()
            || parse_fence_open(t).is_some()
            || t.starts_with('>')
    });

    let checkbox_prefix = match checkbox {
        Some(true) => "<input type=\"checkbox\" checked disabled /> ",
        Some(false) => "<input type=\"checkbox\" disabled /> ",
        None => "",
    };

    let mut combined = String::from(adjusted_first);
    for line in item_lines.iter().skip(1) {
        combined.push('\n');
        combined.push_str(line);
    }

    let body = if has_nested_block {
        compile_blocks_with_slugger(&combined, start_line, false, highlight, slugger)
            .jsx_blocks
            .into_iter()
            .map(|b| b.jsx)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        compile_inline(combined.trim())
    };
    format!("<li>{checkbox_prefix}{body}</li>")
}

fn is_self_closing_or_void_tag(tag: &str) -> bool {
    if tag.ends_with("/>") {
        return true;
    }
    extract_tag_name(tag).is_some_and(is_void_html_element)
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
struct JsxBalanceScanner {
    depth: i32,
    in_open_tag: bool,
    tag_quote: Option<u8>,
    tag_is_closing: bool,
    tag_name_buf: String,
    tag_reading_name: bool,
    tag_last_non_ws: u8,
    brace_scanner: JsBraceScanner,
    code_fence: Option<(u8, usize)>,
}

impl JsxBalanceScanner {
    fn is_balanced(&self) -> bool {
        !self.in_open_tag
            && !self.brace_scanner.is_open()
            && self.code_fence.is_none()
            && self.depth <= 0
    }

    fn feed_line(&mut self, line: &str) {
        if !self.in_open_tag && !self.brace_scanner.is_open() {
            let trimmed = line.trim();
            if let Some((fc, flen)) = self.code_fence {
                let close_count = trimmed.bytes().take_while(|&b| b == fc).count();
                if close_count >= flen && trimmed[close_count..].trim().is_empty() {
                    self.code_fence = None;
                }
                return;
            }
            if self.depth > 0
                && let Some((fc, flen, _)) = parse_fence_open(trimmed)
            {
                self.code_fence = Some((fc, flen));
                return;
            }
        }

        let bytes = line.as_bytes();
        let mut i = 0;

        while i < bytes.len() {
            if self.brace_scanner.is_open() {
                if let Some(consumed) = self.brace_scanner.feed_slice(&bytes[i..]) {
                    i += consumed;
                } else {
                    self.brace_scanner.end_line();
                    return;
                }
                continue;
            }

            if self.in_open_tag {
                let b = bytes[i];
                if let Some(q) = self.tag_quote {
                    if b == q {
                        self.tag_quote = None;
                    }
                    i += 1;
                    continue;
                }
                if self.tag_reading_name {
                    if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':') {
                        self.tag_name_buf.push(char::from(b));
                        self.tag_last_non_ws = b;
                        i += 1;
                        continue;
                    }
                    self.tag_reading_name = false;
                }
                match b {
                    b'"' | b'\'' => {
                        self.tag_quote = Some(b);
                        self.tag_last_non_ws = b;
                        i += 1;
                    }
                    b'{' => {
                        if let Some(consumed) = self.brace_scanner.feed_slice(&bytes[i..]) {
                            i += consumed;
                            self.tag_last_non_ws = b'}';
                        } else {
                            self.brace_scanner.end_line();
                            return;
                        }
                    }
                    b'>' => {
                        self.in_open_tag = false;
                        if self.tag_is_closing {
                            self.depth -= 1;
                        } else if self.tag_last_non_ws != b'/'
                            && !is_void_html_element(&self.tag_name_buf)
                        {
                            self.depth += 1;
                        }
                        self.tag_name_buf.clear();
                        i += 1;
                    }
                    _ => {
                        if !b.is_ascii_whitespace() {
                            self.tag_last_non_ws = b;
                        }
                        i += 1;
                    }
                }
                continue;
            }

            let b = bytes[i];
            if b == b'`' {
                i = skip_inline_code_span(bytes, i);
                continue;
            }
            if b == b'{' {
                if let Some(consumed) = self.brace_scanner.feed_slice(&bytes[i..]) {
                    i += consumed;
                } else {
                    self.brace_scanner.end_line();
                    return;
                }
                continue;
            }
            if b == b'<' {
                let rest = &line[i..];
                if rest.starts_with("<>") {
                    self.depth += 1;
                    i += 2;
                    continue;
                }
                if rest.starts_with("</>") {
                    self.depth -= 1;
                    i += 3;
                    continue;
                }
                if let Some(len) = scan_inline_jsx_tag(rest) {
                    let tag = &rest[..len];
                    if tag.starts_with("</") {
                        self.depth -= 1;
                    } else if !is_self_closing_or_void_tag(tag) {
                        self.depth += 1;
                    }
                    i += len;
                    continue;
                }
                let is_closing = bytes.get(i + 1) == Some(&b'/');
                let name_idx = if is_closing { i + 2 } else { i + 1 };
                if bytes
                    .get(name_idx)
                    .is_some_and(|ch| ch.is_ascii_alphabetic() || *ch == b'_')
                {
                    self.in_open_tag = true;
                    self.tag_is_closing = is_closing;
                    self.tag_quote = None;
                    self.tag_name_buf.clear();
                    self.tag_reading_name = true;
                    self.tag_last_non_ws = 0;
                    i = name_idx;
                    continue;
                }
            }
            i += 1;
        }
        self.brace_scanner.end_line();
    }
}

fn starts_jsx_block(trimmed: &str) -> bool {
    if !trimmed.starts_with('<') {
        return false;
    }
    if let Some(after) = trimmed.strip_prefix('<')
        && (after.starts_with("http://") || after.starts_with("https://"))
    {
        return false;
    }
    if trimmed.starts_with("<>") || trimmed.starts_with("</") {
        return true;
    }
    let bytes = trimmed.as_bytes();
    if !bytes
        .get(1)
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
    {
        return false;
    }
    if let Some(tag_len) = scan_inline_jsx_tag(trimmed) {
        if trimmed[tag_len..].trim().is_empty() {
            return true;
        }
        let mut scanner = JsxBalanceScanner::default();
        scanner.feed_line(trimmed);
        return !scanner.is_balanced() || trimmed.ends_with('>');
    }
    let mut end_name = 2;
    while end_name < bytes.len()
        && (bytes[end_name].is_ascii_alphanumeric()
            || matches!(bytes[end_name], b'_' | b'-' | b'.' | b':'))
    {
        end_name += 1;
    }
    end_name == bytes.len() || bytes[end_name].is_ascii_whitespace()
}

fn consume_jsx_block(
    lines: &[&str],
    start: usize,
    start_line: u32,
    highlight: &MdxHighlightConfig,
    slugger: &mut HeadingSlugger,
) -> (String, usize) {
    let mut buf = String::new();
    let mut i = start;
    let mut scanner = JsxBalanceScanner::default();

    while i < lines.len() {
        let line = lines[i];
        if i > start {
            buf.push('\n');
        }
        buf.push_str(line);
        scanner.feed_line(line);
        i += 1;

        if scanner.is_balanced() {
            break;
        }
    }

    let compiled = compile_jsx_block_markdown(&buf, start_line, highlight, slugger);
    (compiled, i)
}

fn skip_inline_code_span(bytes: &[u8], start: usize) -> usize {
    let mut tick_count = 0;
    while start + tick_count < bytes.len() && bytes[start + tick_count] == b'`' {
        tick_count += 1;
    }
    let mut j = start + tick_count;
    while j < bytes.len() && bytes[j] != b'\n' {
        if bytes[j] == b'`' {
            let mut run = 0;
            while j + run < bytes.len() && bytes[j + run] == b'`' {
                run += 1;
            }
            if run == tick_count {
                return j + run;
            }
            j += run;
        } else {
            j += 1;
        }
    }
    start + tick_count
}

fn find_matching_close_tag(rest: &str) -> Option<(usize, usize)> {
    let bytes = rest.as_bytes();
    let mut depth: i32 = 1;
    let mut i = 0;
    let mut at_line_start = false;
    let mut code_fence: Option<(u8, usize)> = None;

    while i < bytes.len() {
        if at_line_start {
            let line_end = rest[i..]
                .find('\n')
                .map_or(bytes.len(), |offset| i + offset);
            let trimmed = rest[i..line_end].trim();
            if let Some((fc, flen)) = code_fence {
                let close_count = trimmed.bytes().take_while(|&b| b == fc).count();
                if close_count >= flen && trimmed[close_count..].trim().is_empty() {
                    code_fence = None;
                }
                i = (line_end + 1).min(bytes.len());
                continue;
            }
            if let Some((fc, flen, _)) = parse_fence_open(trimmed) {
                code_fence = Some((fc, flen));
                i = (line_end + 1).min(bytes.len());
                continue;
            }
            at_line_start = false;
        }

        if bytes[i] == b'\n' {
            at_line_start = true;
            i += 1;
            continue;
        }
        if bytes[i] == b'`' {
            i = skip_inline_code_span(bytes, i);
            continue;
        }
        if bytes[i] == b'{' {
            if let Some(end) = scan_balanced_braces(rest, i) {
                i = end;
                continue;
            }
            return None;
        }
        if bytes[i] == b'<'
            && let Some(len) = scan_inline_jsx_tag(&rest[i..])
        {
            let tag = &rest[i..i + len];
            if tag.starts_with("</") {
                depth -= 1;
                if depth == 0 {
                    return Some((i, len));
                }
            } else if !is_self_closing_or_void_tag(tag) {
                depth += 1;
            }
            i += len;
            continue;
        }
        i += 1;
    }
    None
}

fn compile_jsx_block_markdown(
    block: &str,
    start_line: u32,
    highlight: &MdxHighlightConfig,
    slugger: &mut HeadingSlugger,
) -> String {
    let trimmed = block.trim();
    if !trimmed.contains('\n') {
        return block.to_owned();
    }
    let Some(open_len) = scan_inline_jsx_tag(trimmed) else {
        return block.to_owned();
    };
    let open_tag = &trimmed[..open_len];
    if open_tag.starts_with("</") || is_self_closing_or_void_tag(open_tag) {
        return block.to_owned();
    }
    let rest = &trimmed[open_len..];
    let Some((close_start, close_len)) = find_matching_close_tag(rest) else {
        return block.to_owned();
    };
    let close_tail = &rest[close_start..];
    if !close_tail[close_len..].trim().is_empty() {
        return block.to_owned();
    }
    let inner = &rest[..close_start];
    if !inner.contains('\n') {
        return block.to_owned();
    }
    let dedented = dedent_block(inner);
    if dedented.trim().is_empty() {
        return block.to_owned();
    }
    let open_newlines = open_tag.bytes().filter(|&b| b == b'\n').count() as u32;
    let compiled_inner = compile_blocks_with_slugger(
        &dedented,
        start_line.saturating_add(open_newlines).saturating_add(1),
        false,
        highlight,
        slugger,
    );
    let inner_jsx: Vec<&str> = compiled_inner
        .jsx_blocks
        .iter()
        .map(|b| b.jsx.as_str())
        .collect();
    let close_tag = &close_tail[..close_len];
    format!("{open_tag}\n{}\n{close_tag}", inner_jsx.join("\n"))
}

fn dedent_block(input: &str) -> String {
    let min_indent = input
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.bytes().take_while(|&b| b == b' ' || b == b'\t').count())
        .min()
        .unwrap_or(0);
    if min_indent == 0 {
        return input.to_owned();
    }
    input
        .lines()
        .map(|l| {
            if l.len() >= min_indent
                && l.as_bytes()[..min_indent]
                    .iter()
                    .all(|&b| b == b' ' || b == b'\t')
            {
                &l[min_indent..]
            } else {
                l.trim_start()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn consume_jsx_expression_block(lines: &[&str], start: usize) -> Option<(String, usize)> {
    let mut buf = String::new();
    let mut scanner = JsBraceScanner::default();

    for (offset, line) in lines[start..].iter().enumerate() {
        if offset > 0 {
            buf.push('\n');
        }
        buf.push_str(line);

        let scan_slice = if offset == 0 { line.trim_start() } else { line };
        if let Some(consumed) = scanner.feed_slice(scan_slice.as_bytes()) {
            if scan_slice[consumed..].trim().is_empty() {
                return Some((buf, start + offset + 1));
            }
            return None;
        }
        scanner.end_line();
    }
    None
}

fn consume_paragraph(lines: &[&str], start: usize, allow_esm: bool) -> (String, usize) {
    let mut para_lines = vec![lines[start].trim_start()];
    let mut i = start + 1;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty()
            || (allow_esm && is_esm_start(trimmed))
            || parse_fence_open(trimmed).is_some()
            || parse_atx_heading(trimmed).is_some()
            || is_thematic_break(trimmed)
            || trimmed.starts_with('>')
            || parse_list_marker(line).is_some()
            || starts_jsx_block(trimmed)
            || is_table_start(lines, i, trimmed)
        {
            break;
        }
        para_lines.push(line.trim_start());
        i += 1;
    }

    if let Some(last) = para_lines.last_mut() {
        *last = last.trim_end();
    }

    let joined = para_lines.join("\n");
    let inline = compile_inline(&joined);
    (format!("<p>{inline}</p>"), i)
}
