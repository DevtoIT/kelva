use serde::{Deserialize, Serialize};

use super::frontmatter::push_js_string;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdxHighlightConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub classes: MdxHighlightClasses,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdxHighlightClasses {
    #[serde(default = "default_keyword_class")]
    pub keyword: String,
    #[serde(default = "default_function_class")]
    pub function: String,
    #[serde(default = "default_type_class")]
    pub r#type: String,
    #[serde(default = "default_string_class")]
    pub string: String,
    #[serde(default = "default_number_class")]
    pub number: String,
    #[serde(default = "default_tag_class")]
    pub tag: String,
    #[serde(default = "default_attribute_class")]
    pub attribute: String,
    #[serde(default = "default_comment_class")]
    pub comment: String,
}

impl Default for MdxHighlightClasses {
    fn default() -> Self {
        Self {
            keyword: default_keyword_class(),
            function: default_function_class(),
            r#type: default_type_class(),
            string: default_string_class(),
            number: default_number_class(),
            tag: default_tag_class(),
            attribute: default_attribute_class(),
            comment: default_comment_class(),
        }
    }
}

fn default_keyword_class() -> String {
    "sy-kw".to_owned()
}

fn default_function_class() -> String {
    "sy-fn".to_owned()
}

fn default_type_class() -> String {
    "sy-ty".to_owned()
}

fn default_string_class() -> String {
    "sy-str".to_owned()
}

fn default_number_class() -> String {
    "sy-num".to_owned()
}

fn default_tag_class() -> String {
    "sy-tag".to_owned()
}

fn default_attribute_class() -> String {
    "sy-attr".to_owned()
}

fn default_comment_class() -> String {
    "sy-cm".to_owned()
}

#[derive(Clone, Copy)]
enum TokenKind {
    Keyword,
    Function,
    Type,
    String,
    Number,
    Tag,
    Attribute,
    Comment,
}

impl MdxHighlightClasses {
    fn class_for(&self, kind: TokenKind) -> &str {
        match kind {
            TokenKind::Keyword => &self.keyword,
            TokenKind::Function => &self.function,
            TokenKind::Type => &self.r#type,
            TokenKind::String => &self.string,
            TokenKind::Number => &self.number,
            TokenKind::Tag => &self.tag,
            TokenKind::Attribute => &self.attribute,
            TokenKind::Comment => &self.comment,
        }
    }
}

pub(super) fn is_supported_lang(lang: &str) -> bool {
    matches!(
        lang,
        "rust" | "rs" | "ts" | "tsx" | "js" | "jsx" | "toml" | "bash" | "sh"
    )
}

pub(super) fn highlight_code_jsx(
    out: &mut String,
    lang: &str,
    code: &str,
    classes: &MdxHighlightClasses,
) {
    let mut writer = JsxTokenWriter::new(out, classes);
    match lang {
        "rust" | "rs" => highlight_rust(&mut writer, code),
        "ts" | "tsx" | "js" | "jsx" => highlight_ts(&mut writer, code),
        "toml" => highlight_toml(&mut writer, code),
        "bash" | "sh" => highlight_bash(&mut writer, code),
        _ => writer.push_plain(code),
    }
    writer.finish();
}

struct JsxTokenWriter<'a> {
    out: &'a mut String,
    classes: &'a MdxHighlightClasses,
    plain_buf: String,
}

impl<'a> JsxTokenWriter<'a> {
    fn new(out: &'a mut String, classes: &'a MdxHighlightClasses) -> Self {
        Self {
            out,
            classes,
            plain_buf: String::new(),
        }
    }

    fn flush_plain(&mut self) {
        if self.plain_buf.is_empty() {
            return;
        }
        self.out.push('{');
        push_js_string(self.out, &self.plain_buf);
        self.out.push('}');
        self.plain_buf.clear();
    }

    fn push_plain(&mut self, text: &str) {
        self.plain_buf.push_str(text);
    }

    fn push_plain_char(&mut self, ch: char) {
        self.plain_buf.push(ch);
    }

    fn push_token(&mut self, kind: TokenKind, text: &str) {
        if text.is_empty() {
            return;
        }
        let class = self.classes.class_for(kind);
        if class.is_empty() {
            self.push_plain(text);
            return;
        }
        self.flush_plain();
        self.out.push_str("<span className=");
        push_js_string(self.out, class);
        self.out.push_str(">{");
        push_js_string(self.out, text);
        self.out.push_str("}</span>");
    }

    fn finish(mut self) {
        self.flush_plain();
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn scan_line_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn scan_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

fn scan_number(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    if bytes[i] == b'0'
        && i + 1 < bytes.len()
        && matches!(bytes[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
    {
        i += 2;
        while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
            i += 1;
        }
        return i;
    }
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
        i += 1;
    }
    if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
        i += 1;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            i += 1;
        }
    }
    while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
        i += 1;
    }
    i
}

fn next_non_ws(bytes: &[u8], mut i: usize) -> Option<u8> {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    bytes.get(i).copied()
}

fn highlight_rust(w: &mut JsxTokenWriter<'_>, code: &str) {
    const KEYWORDS: &[&str] = &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
        "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
        "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait",
        "true", "type", "unsafe", "use", "where", "while",
    ];
    const PRIMITIVES: &[&str] = &[
        "bool", "char", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "str", "u8",
        "u16", "u32", "u64", "u128", "usize",
    ];

    let bytes = code.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let end = scan_line_end(bytes, i);
            w.push_token(TokenKind::Comment, &code[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let end = scan_block_comment(bytes, i);
            w.push_token(TokenKind::Comment, &code[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'#'
            && (bytes.get(i + 1) == Some(&b'[')
                || (bytes.get(i + 1) == Some(&b'!') && bytes.get(i + 2) == Some(&b'[')))
        {
            let mut end = if bytes.get(i + 1) == Some(&b'!') {
                i + 3
            } else {
                i + 2
            };
            let mut depth = 1_usize;
            while end < bytes.len() && depth > 0 {
                if bytes[end] == b'[' {
                    depth += 1;
                } else if bytes[end] == b']' {
                    depth -= 1;
                }
                end += 1;
            }
            w.push_token(TokenKind::Attribute, &code[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'b' && bytes.get(i + 1) == Some(&b'"') {
            let end = scan_quoted(bytes, i + 1, b'"');
            w.push_token(TokenKind::String, &code[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'"' {
            let end = scan_quoted(bytes, i, b'"');
            w.push_token(TokenKind::String, &code[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'\'' {
            if bytes.get(i + 1) == Some(&b'\\')
                && let Some(tail) = bytes.get(i + 3..)
                && let Some(rel) = tail.iter().position(|&b| b == b'\'')
            {
                let end = i + 3 + rel + 1;
                w.push_token(TokenKind::String, &code[i..end]);
                i = end;
                continue;
            }
            if bytes.get(i + 2) == Some(&b'\'') {
                w.push_token(TokenKind::String, &code[i..i + 3]);
                i += 3;
                continue;
            }
            if bytes.get(i + 1).is_some_and(|&b| is_ident_start(b)) {
                let mut end = i + 2;
                while end < bytes.len() && is_ident_continue(bytes[end]) {
                    end += 1;
                }
                w.push_token(TokenKind::Attribute, &code[i..end]);
                i = end;
                continue;
            }
        }
        if bytes[i].is_ascii_digit() {
            let end = scan_number(bytes, i);
            w.push_token(TokenKind::Number, &code[i..end]);
            i = end;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let mut end = i + 1;
            while end < bytes.len() && is_ident_continue(bytes[end]) {
                end += 1;
            }
            let ident = &code[i..end];
            if bytes.get(end) == Some(&b'!') {
                w.push_token(TokenKind::Function, &code[i..=end]);
                i = end + 1;
                continue;
            }
            if KEYWORDS.contains(&ident) {
                w.push_token(TokenKind::Keyword, ident);
            } else if PRIMITIVES.contains(&ident) || ident.as_bytes()[0].is_ascii_uppercase() {
                w.push_token(TokenKind::Type, ident);
            } else if next_non_ws(bytes, end) == Some(b'(') {
                w.push_token(TokenKind::Function, ident);
            } else {
                w.push_plain(ident);
            }
            i = end;
            continue;
        }

        let ch_len = code[i..].chars().next().map_or(1, char::len_utf8);
        w.push_plain(&code[i..i + ch_len]);
        i += ch_len;
    }
}

fn highlight_ts(w: &mut JsxTokenWriter<'_>, code: &str) {
    const KEYWORDS: &[&str] = &[
        "as",
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "default",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "interface",
        "let",
        "new",
        "null",
        "of",
        "readonly",
        "return",
        "static",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "type",
        "typeof",
        "undefined",
        "var",
        "void",
        "while",
    ];
    const PRIMITIVES: &[&str] = &[
        "any", "bigint", "boolean", "never", "number", "object", "string", "symbol", "unknown",
    ];

    let bytes = code.as_bytes();
    let mut i = 0;
    let mut prev_non_ws: Option<u8> = None;
    let mut in_jsx_open_tag = false;
    let mut jsx_expr_depth = 0_usize;

    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let end = scan_line_end(bytes, i);
            w.push_token(TokenKind::Comment, &code[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let end = scan_block_comment(bytes, i);
            w.push_token(TokenKind::Comment, &code[i..end]);
            i = end;
            continue;
        }
        if matches!(bytes[i], b'"' | b'\'' | b'`') {
            let end = scan_quoted(bytes, i, bytes[i]);
            w.push_token(TokenKind::String, &code[i..end]);
            prev_non_ws = Some(bytes[i]);
            i = end;
            continue;
        }

        if in_jsx_open_tag && jsx_expr_depth == 0 {
            if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'>') {
                w.push_token(TokenKind::Tag, "/>");
                in_jsx_open_tag = false;
                prev_non_ws = Some(b'>');
                i += 2;
                continue;
            }
            if bytes[i] == b'>' {
                w.push_token(TokenKind::Tag, ">");
                in_jsx_open_tag = false;
                prev_non_ws = Some(b'>');
                i += 1;
                continue;
            }
            if bytes[i] == b'{' {
                jsx_expr_depth = 1;
                w.push_plain_char('{');
                prev_non_ws = Some(b'{');
                i += 1;
                continue;
            }
            if is_ident_start(bytes[i]) {
                let mut end = i + 1;
                while end < bytes.len()
                    && (is_ident_continue(bytes[end]) || matches!(bytes[end], b'-' | b'$'))
                {
                    end += 1;
                }
                w.push_token(TokenKind::Attribute, &code[i..end]);
                prev_non_ws = Some(bytes[end - 1]);
                i = end;
                continue;
            }
        }

        if jsx_expr_depth > 0 {
            if bytes[i] == b'{' {
                jsx_expr_depth += 1;
            } else if bytes[i] == b'}' {
                jsx_expr_depth -= 1;
            }
        }

        if bytes[i] == b'<'
            && bytes.get(i + 1) == Some(&b'/')
            && bytes.get(i + 2).is_some_and(|&b| b.is_ascii_alphabetic())
        {
            let mut end = i + 3;
            while end < bytes.len() && (is_ident_continue(bytes[end]) || bytes[end] == b'.') {
                end += 1;
            }
            if bytes.get(end) == Some(&b'>') {
                end += 1;
            }
            w.push_token(TokenKind::Tag, &code[i..end]);
            prev_non_ws = Some(b'>');
            i = end;
            continue;
        }

        let can_start_jsx =
            !matches!(prev_non_ws, Some(b) if is_ident_continue(b) || matches!(b, b')' | b']'));
        if can_start_jsx
            && bytes[i] == b'<'
            && bytes.get(i + 1).is_some_and(|&b| b.is_ascii_alphabetic())
        {
            let mut end = i + 2;
            while end < bytes.len() && (is_ident_continue(bytes[end]) || bytes[end] == b'.') {
                end += 1;
            }
            w.push_token(TokenKind::Tag, &code[i..end]);
            in_jsx_open_tag = true;
            prev_non_ws = Some(bytes[end - 1]);
            i = end;
            continue;
        }

        if bytes[i].is_ascii_digit() {
            let end = scan_number(bytes, i);
            w.push_token(TokenKind::Number, &code[i..end]);
            prev_non_ws = Some(bytes[end - 1]);
            i = end;
            continue;
        }

        if is_ident_start(bytes[i]) || bytes[i] == b'$' {
            let mut end = i + 1;
            while end < bytes.len() && (is_ident_continue(bytes[end]) || bytes[end] == b'$') {
                end += 1;
            }
            let ident = &code[i..end];
            if KEYWORDS.contains(&ident) {
                w.push_token(TokenKind::Keyword, ident);
            } else if PRIMITIVES.contains(&ident) || ident.as_bytes()[0].is_ascii_uppercase() {
                w.push_token(TokenKind::Type, ident);
            } else if next_non_ws(bytes, end) == Some(b'(') {
                w.push_token(TokenKind::Function, ident);
            } else {
                w.push_plain(ident);
            }
            prev_non_ws = Some(bytes[end - 1]);
            i = end;
            continue;
        }

        let ch_len = code[i..].chars().next().map_or(1, char::len_utf8);
        w.push_plain(&code[i..i + ch_len]);
        if !bytes[i].is_ascii_whitespace() {
            prev_non_ws = Some(bytes[i]);
        }
        i += ch_len;
    }
}

fn highlight_toml(w: &mut JsxTokenWriter<'_>, code: &str) {
    for (idx, line) in code.split('\n').enumerate() {
        if idx > 0 {
            w.push_plain_char('\n');
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        w.push_plain(&line[..indent]);

        if trimmed.starts_with('#') {
            w.push_token(TokenKind::Comment, trimmed);
            continue;
        }
        if trimmed.starts_with('[') {
            if let Some(comment_idx) = trimmed.find(" #") {
                w.push_token(TokenKind::Tag, &trimmed[..comment_idx]);
                w.push_token(TokenKind::Comment, &trimmed[comment_idx..]);
            } else {
                w.push_token(TokenKind::Tag, trimmed);
            }
            continue;
        }

        if let Some(eq_idx) = trimmed.find('=') {
            let key = &trimmed[..eq_idx];
            let key_trimmed = key.trim_end();
            w.push_token(TokenKind::Attribute, key_trimmed);
            w.push_plain(&key[key_trimmed.len()..]);
            w.push_plain_char('=');
            highlight_toml_value(w, &trimmed[eq_idx + 1..]);
        } else {
            highlight_toml_value(w, trimmed);
        }
    }
}

fn highlight_toml_value(w: &mut JsxTokenWriter<'_>, value: &str) {
    let bytes = value.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'#' {
            w.push_token(TokenKind::Comment, &value[i..]);
            return;
        }
        if matches!(bytes[i], b'"' | b'\'') {
            let end = scan_quoted(bytes, i, bytes[i]);
            w.push_token(TokenKind::String, &value[i..end]);
            i = end;
            continue;
        }
        if bytes[i].is_ascii_digit() {
            let end = scan_number(bytes, i);
            w.push_token(TokenKind::Number, &value[i..end]);
            i = end;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let mut end = i + 1;
            while end < bytes.len() && (is_ident_continue(bytes[end]) || bytes[end] == b'-') {
                end += 1;
            }
            let ident = &value[i..end];
            if matches!(ident, "true" | "false") {
                w.push_token(TokenKind::Keyword, ident);
            } else if next_non_ws(bytes, end) == Some(b'=') {
                w.push_token(TokenKind::Attribute, ident);
            } else {
                w.push_plain(ident);
            }
            i = end;
            continue;
        }

        let ch_len = value[i..].chars().next().map_or(1, char::len_utf8);
        w.push_plain(&value[i..i + ch_len]);
        i += ch_len;
    }
}

fn highlight_bash(w: &mut JsxTokenWriter<'_>, code: &str) {
    const KEYWORDS: &[&str] = &[
        "case", "cd", "do", "done", "elif", "else", "esac", "export", "fi", "for", "if", "in",
        "local", "return", "then", "until", "while",
    ];

    for (idx, line) in code.split('\n').enumerate() {
        if idx > 0 {
            w.push_plain_char('\n');
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut expect_cmd = true;

        while i < bytes.len() {
            if bytes[i].is_ascii_whitespace() {
                w.push_plain_char(bytes[i] as char);
                i += 1;
                continue;
            }
            if bytes[i] == b'#' {
                w.push_token(TokenKind::Comment, &line[i..]);
                break;
            }
            if matches!(bytes[i], b'"' | b'\'') {
                let end = scan_quoted(bytes, i, bytes[i]);
                w.push_token(TokenKind::String, &line[i..end]);
                expect_cmd = false;
                i = end;
                continue;
            }
            if bytes[i] == b'$' {
                let mut end = i + 1;
                if bytes.get(end) == Some(&b'{') {
                    while end < bytes.len() && bytes[end] != b'}' {
                        end += 1;
                    }
                    if end < bytes.len() {
                        end += 1;
                    }
                } else {
                    while end < bytes.len() && is_ident_continue(bytes[end]) {
                        end += 1;
                    }
                }
                w.push_token(TokenKind::Attribute, &line[i..end]);
                expect_cmd = false;
                i = end;
                continue;
            }
            if matches!(bytes[i], b'|' | b'&' | b';') {
                let mut end = i + 1;
                if bytes.get(end) == Some(&bytes[i]) {
                    end += 1;
                }
                w.push_plain(&line[i..end]);
                expect_cmd = true;
                i = end;
                continue;
            }

            let mut end = i;
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && !matches!(bytes[end], b'|' | b'&' | b';' | b'"' | b'\'')
            {
                end += 1;
            }
            let word = &line[i..end];
            if expect_cmd {
                if KEYWORDS.contains(&word) {
                    w.push_token(TokenKind::Keyword, word);
                } else {
                    w.push_token(TokenKind::Function, word);
                }
                expect_cmd = false;
            } else if word.starts_with('-') {
                w.push_token(TokenKind::Attribute, word);
            } else if word.bytes().all(|b| b.is_ascii_digit()) {
                w.push_token(TokenKind::Number, word);
            } else {
                w.push_plain(word);
            }
            i = end;
        }
    }
}
