use super::frontmatter::push_js_string;

pub(super) fn compile_inline(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        let rest = &input[i..];

        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'\n' {
                out.push_str("<br />");
                i += 2;
                continue;
            }
            let next_ch = input[i + 1..].chars().next().unwrap_or('\\');
            if is_escapable_ascii(next_ch) {
                push_jsx_text_char(&mut out, next_ch);
                i += 1 + next_ch.len_utf8();
                continue;
            }
        }

        if bytes[i] == b' ' {
            let mut sp = i;
            while sp < bytes.len() && bytes[sp] == b' ' {
                sp += 1;
            }
            if sp - i >= 2 && sp < bytes.len() && bytes[sp] == b'\n' {
                out.push_str("<br />");
                i = sp + 1;
                continue;
            }
        }

        if bytes[i] == b'`' {
            let tick_count = count_run(bytes, i, b'`');
            if let Some((content, next_idx)) = find_closing_ticks(input, i + tick_count, tick_count)
            {
                let trimmed = trim_code_span(content);
                out.push_str("<code>{");
                push_js_string(&mut out, trimmed);
                out.push_str("}</code>");
                i = next_idx;
                continue;
            }
            for _ in 0..tick_count {
                out.push('`');
            }
            i += tick_count;
            continue;
        }

        if bytes[i] == b'{' {
            if let Some(end_idx) = scan_balanced_braces(input, i) {
                out.push_str(&input[i..end_idx]);
                i = end_idx;
                continue;
            }
            out.push_str("{\"{\"}");
            i += 1;
            continue;
        }

        if bytes[i] == b'<' {
            if let Some((url, next_idx)) = parse_autolink(rest) {
                out.push_str("<a href={");
                push_js_string(&mut out, url);
                out.push_str("}>");
                push_jsx_text(&mut out, url);
                out.push_str("</a>");
                i += next_idx;
                continue;
            }
            if let Some(tag_len) = scan_inline_jsx_tag(rest) {
                out.push_str(&rest[..tag_len]);
                i += tag_len;
                continue;
            }
            out.push_str("{\"<\"}");
            i += 1;
            continue;
        }

        if bytes[i] == b'!'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'['
            && let Some((alt, url, title, consumed)) = parse_link_or_image(&input[i + 1..])
        {
            let safe_url = sanitize_url(url, true);
            out.push_str("<img src={");
            push_js_string(&mut out, safe_url);
            out.push_str("} alt={");
            push_js_string(&mut out, alt);
            out.push('}');
            if let Some(t) = title {
                out.push_str(" title={");
                push_js_string(&mut out, t);
                out.push('}');
            }
            out.push_str(" />");
            i += 1 + consumed;
            continue;
        }

        if bytes[i] == b'['
            && let Some((label, url, title, consumed)) = parse_link_or_image(rest)
        {
            let safe_url = sanitize_url(url, false);
            out.push_str("<a href={");
            push_js_string(&mut out, safe_url);
            out.push('}');
            if let Some(t) = title {
                out.push_str(" title={");
                push_js_string(&mut out, t);
                out.push('}');
            }
            out.push('>');
            out.push_str(&compile_inline(label));
            out.push_str("</a>");
            i += consumed;
            continue;
        }

        if rest.starts_with("~~")
            && let Some((inner, consumed)) = parse_delimited(rest, "~~")
        {
            out.push_str("<del>");
            out.push_str(&compile_inline(inner));
            out.push_str("</del>");
            i += consumed;
            continue;
        }

        if (rest.starts_with("**") || (rest.starts_with("__") && is_word_boundary_before(input, i)))
            && let Some((inner, consumed)) = parse_delimited(rest, &rest[..2])
        {
            out.push_str("<strong>");
            out.push_str(&compile_inline(inner));
            out.push_str("</strong>");
            i += consumed;
            continue;
        }

        if (bytes[i] == b'*' || (bytes[i] == b'_' && is_word_boundary_before(input, i)))
            && !rest.starts_with("**")
            && !rest.starts_with("__")
            && let Some((inner, consumed)) = parse_single_emphasis(rest, bytes[i])
        {
            out.push_str("<em>");
            out.push_str(&compile_inline(inner));
            out.push_str("</em>");
            i += consumed;
            continue;
        }

        let ch = rest.chars().next().unwrap_or(' ');
        push_jsx_text_char(&mut out, ch);
        i += ch.len_utf8();
    }

    out
}

fn push_jsx_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        push_jsx_text_char(out, ch);
    }
}

fn push_jsx_text_char(out: &mut String, ch: char) {
    match ch {
        '{' => out.push_str("{\"{\"}"),
        '}' => out.push_str("{\"}\"}"),
        '<' => out.push_str("{\"<\"}"),
        '>' => out.push_str("{\">\"}"),
        _ => out.push(ch),
    }
}

fn is_escapable_ascii(ch: char) -> bool {
    matches!(
        ch,
        '\\' | '`'
            | '*'
            | '_'
            | '{'
            | '}'
            | '['
            | ']'
            | '('
            | ')'
            | '#'
            | '+'
            | '-'
            | '.'
            | '!'
            | '<'
            | '>'
            | '|'
            | '~'
    )
}

fn count_run(bytes: &[u8], start: usize, target: u8) -> usize {
    let mut count = 0;
    while start + count < bytes.len() && bytes[start + count] == target {
        count += 1;
    }
    count
}

fn find_closing_ticks(input: &str, start: usize, tick_count: usize) -> Option<(&str, usize)> {
    let bytes = input.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = count_run(bytes, i, b'`');
            if run == tick_count {
                return Some((&input[start..i], i + run));
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

fn trim_code_span(content: &str) -> &str {
    if content.len() >= 2
        && content.starts_with(' ')
        && content.ends_with(' ')
        && content.bytes().any(|b| b != b' ')
    {
        &content[1..content.len() - 1]
    } else {
        content
    }
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
pub(super) struct JsBraceScanner {
    pub(super) depth: usize,
    quote: Option<u8>,
    in_template: bool,
    template_expr_depths: Vec<usize>,
    in_block_comment: bool,
    in_line_comment: bool,
    prev_escape: bool,
}

impl JsBraceScanner {
    pub(super) fn is_open(&self) -> bool {
        self.depth > 0
            || self.quote.is_some()
            || self.in_template
            || !self.template_expr_depths.is_empty()
            || self.in_block_comment
    }

    pub(super) fn feed_slice(&mut self, bytes: &[u8]) -> Option<usize> {
        self.feed_impl(bytes, true, None, None)
    }

    pub(super) fn feed_esm_line(
        &mut self,
        bytes: &[u8],
        paren_depth: &mut usize,
        bracket_depth: &mut usize,
    ) {
        let _ = self.feed_impl(bytes, false, Some(paren_depth), Some(bracket_depth));
        self.end_line();
    }

    fn feed_impl(
        &mut self,
        bytes: &[u8],
        stop_on_close: bool,
        mut paren_depth: Option<&mut usize>,
        mut bracket_depth: Option<&mut usize>,
    ) -> Option<usize> {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if self.in_line_comment {
                if b == b'\n' {
                    self.in_line_comment = false;
                }
                i += 1;
                continue;
            }
            if self.in_block_comment {
                if b == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    self.in_block_comment = false;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if let Some(q) = self.quote {
                if self.prev_escape {
                    self.prev_escape = false;
                } else if b == b'\\' {
                    self.prev_escape = true;
                } else if b == q {
                    self.quote = None;
                }
                i += 1;
                continue;
            }
            if self.in_template {
                if self.prev_escape {
                    self.prev_escape = false;
                    i += 1;
                } else if b == b'\\' {
                    self.prev_escape = true;
                    i += 1;
                } else if b == b'`' {
                    self.in_template = false;
                    i += 1;
                } else if b == b'$' && bytes.get(i + 1) == Some(&b'{') {
                    self.template_expr_depths.push(self.depth);
                    self.depth += 1;
                    self.in_template = false;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                self.in_line_comment = true;
                i += 2;
                continue;
            }
            if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
                self.in_block_comment = true;
                i += 2;
                continue;
            }
            match b {
                b'"' | b'\'' => self.quote = Some(b),
                b'`' => self.in_template = true,
                b'{' => self.depth += 1,
                b'}' => {
                    if stop_on_close {
                        if self.depth == 0 {
                            return None;
                        }
                        self.depth -= 1;
                        if self.template_expr_depths.last().copied() == Some(self.depth) {
                            self.template_expr_depths.pop();
                            self.in_template = true;
                        } else if self.depth == 0 {
                            return Some(i + 1);
                        }
                    } else {
                        self.depth = self.depth.saturating_sub(1);
                        if self.template_expr_depths.last().copied() == Some(self.depth) {
                            self.template_expr_depths.pop();
                            self.in_template = true;
                        }
                    }
                }
                b'(' => {
                    if let Some(d) = paren_depth.as_mut() {
                        **d += 1;
                    }
                }
                b')' => {
                    if let Some(d) = paren_depth.as_mut() {
                        **d = d.saturating_sub(1);
                    }
                }
                b'[' => {
                    if let Some(d) = bracket_depth.as_mut() {
                        **d += 1;
                    }
                }
                b']' => {
                    if let Some(d) = bracket_depth.as_mut() {
                        **d = d.saturating_sub(1);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        None
    }

    pub(super) fn end_line(&mut self) {
        self.in_line_comment = false;
        self.prev_escape = false;
    }
}

pub(super) fn scan_balanced_braces(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    if bytes.get(start) != Some(&b'{') {
        return None;
    }
    let mut scanner = JsBraceScanner::default();
    scanner.feed_slice(&bytes[start..]).map(|rel| start + rel)
}

fn parse_autolink(rest: &str) -> Option<(&str, usize)> {
    let after_open = rest.strip_prefix('<')?;
    let end = after_open.find('>')?;
    let candidate = &after_open[..end];
    if (candidate.starts_with("http://") || candidate.starts_with("https://"))
        && !candidate.chars().any(char::is_whitespace)
    {
        return Some((candidate, end + 2));
    }
    None
}

pub(super) fn extract_tag_name(tag: &str) -> Option<&str> {
    let bytes = tag.as_bytes();
    if bytes.first() != Some(&b'<') {
        return None;
    }
    let mut i = 1;
    if bytes.get(i) == Some(&b'/') {
        i += 1;
    }
    let start = i;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-' | b'.' | b':'))
    {
        i += 1;
    }
    (i > start).then(|| &tag[start..i])
}

pub(super) fn scan_inline_jsx_tag(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b'<') {
        return None;
    }
    if rest.starts_with("<>") {
        return Some(2);
    }
    if rest.starts_with("</>") {
        return Some(3);
    }

    let mut i = 1;
    let is_closing = bytes.get(i) == Some(&b'/');
    if is_closing {
        i += 1;
    }

    let first = *bytes.get(i)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-' | b'.' | b':'))
    {
        i += 1;
    }

    if is_closing {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        return (bytes.get(i) == Some(&b'>')).then_some(i + 1);
    }

    if !matches!(
        bytes.get(i),
        Some(b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'>')
    ) {
        return None;
    }

    let mut quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => {
                quote = Some(b);
                i += 1;
            }
            b'{' => {
                let end = scan_balanced_braces(rest, i)?;
                i = end;
            }
            b'>' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn sanitize_url(url: &str, allow_data_image: bool) -> &str {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return "";
    }
    let normalized: String = trimmed
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect();
    let Some(colon_pos) = normalized.find(':') else {
        return trimmed;
    };
    let before_colon = &normalized[..colon_pos];
    if before_colon.contains(['/', '?', '#']) {
        return trimmed;
    }
    let scheme = before_colon.to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" | "mailto" | "tel" => trimmed,
        "data" if allow_data_image => {
            let payload = normalized[colon_pos + 1..].to_ascii_lowercase();
            let safe_image = [
                "image/png;",
                "image/jpeg;",
                "image/jpg;",
                "image/gif;",
                "image/webp;",
                "image/avif;",
            ]
            .iter()
            .any(|prefix| payload.starts_with(prefix));
            if safe_image { trimmed } else { "" }
        }
        _ => "",
    }
}

fn next_char_len(s: &str, idx: usize) -> usize {
    s.get(idx..)
        .and_then(|rest| rest.chars().next())
        .map_or(1, char::len_utf8)
}

fn parse_link_or_image(rest: &str) -> Option<(&str, &str, Option<&str>, usize)> {
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b'[') {
        return None;
    }
    let mut bracket_depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 1 + next_char_len(rest, i + 1),
            b'[' => {
                bracket_depth += 1;
                i += 1;
            }
            b']' => {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    break;
                }
                i += 1;
            }
            _ => i += next_char_len(rest, i),
        }
    }
    if bracket_depth != 0 || bytes.get(i + 1) != Some(&b'(') {
        return None;
    }
    let label = &rest[1..i];
    let dest_start = i + 2;
    let mut paren_depth = 1usize;
    let mut j = dest_start;
    let mut in_title = false;
    while j < bytes.len() {
        let b = bytes[j];
        if in_title {
            if b == b'\\' && j + 1 < bytes.len() {
                j += 1 + next_char_len(rest, j + 1);
                continue;
            }
            if b == b'"' {
                in_title = false;
                j += 1;
            } else {
                j += next_char_len(rest, j);
            }
            continue;
        }
        match b {
            b'\\' if j + 1 < bytes.len() => j += 1 + next_char_len(rest, j + 1),
            b'"' => {
                in_title = true;
                j += 1;
            }
            b'(' => {
                paren_depth += 1;
                j += 1;
            }
            b')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    let raw_dest = rest[dest_start..j].trim();
                    let (url, title) = split_url_and_title(raw_dest);
                    return Some((label, url, title, j + 1));
                }
                j += 1;
            }
            _ => j += next_char_len(rest, j),
        }
    }
    None
}

fn split_url_and_title(raw: &str) -> (&str, Option<&str>) {
    let (url, title) = if let Some(quote_idx) = raw.find(" \"")
        && let Some(stripped) = raw[quote_idx + 2..].strip_suffix('"')
    {
        (raw[..quote_idx].trim(), Some(stripped))
    } else {
        (raw, None)
    };
    let url = url
        .strip_prefix('<')
        .and_then(|u| u.strip_suffix('>'))
        .unwrap_or(url);
    (url, title)
}

fn is_word_boundary_before(input: &str, pos: usize) -> bool {
    input[..pos]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric())
}

fn advance_escape_or_code_span(body: &str, i: usize) -> Option<usize> {
    let bytes = body.as_bytes();
    if bytes[i] == b'\\' && i + 1 < bytes.len() {
        return Some(i + 1 + next_char_len(body, i + 1));
    }
    if bytes[i] == b'`' {
        let ticks = count_run(bytes, i, b'`');
        return Some(
            find_closing_ticks(body, i + ticks, ticks).map_or(i + ticks, |(_, next)| next),
        );
    }
    None
}

fn parse_delimited<'a>(rest: &'a str, delim: &str) -> Option<(&'a str, usize)> {
    let body = rest.strip_prefix(delim)?;
    if body.is_empty() || body.starts_with(char::is_whitespace) {
        return None;
    }
    let dlen = delim.len();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i + dlen <= bytes.len() {
        if let Some(next) = advance_escape_or_code_span(body, i) {
            i = next;
            continue;
        }
        if body[i..].starts_with(delim) {
            let inner = &body[..i];
            if !inner.is_empty() && !inner.ends_with(char::is_whitespace) {
                return Some((inner, dlen + i + dlen));
            }
        }
        i += next_char_len(body, i);
    }
    None
}

fn parse_single_emphasis(rest: &str, marker: u8) -> Option<(&str, usize)> {
    let body = &rest[1..];
    if body.is_empty() || body.starts_with(char::is_whitespace) {
        return None;
    }
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next) = advance_escape_or_code_span(body, i) {
            i = next;
            continue;
        }
        if bytes[i] == marker {
            if bytes.get(i + 1) == Some(&marker) {
                i += 2;
                continue;
            }
            let inner = &body[..i];
            let valid_after = marker == b'*'
                || body[i + 1..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric());
            if !inner.is_empty() && !inner.ends_with(char::is_whitespace) && valid_after {
                return Some((inner, 1 + i + 1));
            }
        }
        i += next_char_len(body, i);
    }
    None
}
