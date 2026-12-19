use std::fmt::Write as _;

use kelvac_ir::DiagnosticLevel;
use oxc_span::Span;
use serde::{Deserialize, Serialize};

use crate::graph::ModuleSource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontendDiagnostic {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub code: String,
    pub message: String,
    pub level: DiagnosticLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_start: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_end: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_line: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

impl FrontendDiagnostic {
    pub(crate) fn error(
        file: impl Into<String>,
        line: u32,
        column: u32,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            file: file.into(),
            line,
            column,
            code: code.into(),
            message: message.into(),
            level: DiagnosticLevel::Error,
            span_start: None,
            span_end: None,
            source_line: None,
            help: None,
        }
    }

    pub(crate) fn from_span(
        src: &ModuleSource<'_>,
        span: Span,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        let (synth_line, synth_col) = src.line_index.line_col(src.source, span.start);
        if let (Some(line_map), Some(raw_src), Some(raw_idx)) =
            (&src.mdx_line_map, src.raw_source, &src.raw_line_index)
        {
            let mapped_line = line_map
                .get(synth_line.saturating_sub(1) as usize)
                .copied()
                .unwrap_or(synth_line);
            let source_line = raw_idx.line_text(raw_src, mapped_line);
            return Self {
                file: src.display_path.clone(),
                line: mapped_line,
                column: 1,
                code: code.into(),
                message: message.into(),
                level: DiagnosticLevel::Error,
                span_start: None,
                span_end: None,
                source_line,
                help: None,
            };
        }

        let source_line = src.line_index.line_text(src.source, synth_line);
        Self {
            file: src.display_path.clone(),
            line: synth_line,
            column: synth_col,
            code: code.into(),
            message: message.into(),
            level: DiagnosticLevel::Error,
            span_start: Some(span.start),
            span_end: Some(span.end),
            source_line,
            help: None,
        }
    }

    pub(crate) fn file_error(
        file: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::error(file, 1, 1, code, message)
    }

    pub(crate) fn with_source_line(mut self, source_line: Option<String>) -> Self {
        self.source_line = source_line;
        self
    }

    pub(crate) fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub(crate) fn is_error(&self) -> bool {
        self.level == DiagnosticLevel::Error
    }

    pub fn format_pretty(&self, use_color: bool) -> String {
        let (level_str, level_ansi) = match self.level {
            DiagnosticLevel::Error => ("error", "\x1b[1;31m"),
            DiagnosticLevel::Warning => ("warning", "\x1b[1;33m"),
            DiagnosticLevel::Info => ("info", "\x1b[1;36m"),
        };
        let (c_level, c_bold, c_gutter, c_help, c_reset) = if use_color {
            (level_ansi, "\x1b[1m", "\x1b[1;34m", "\x1b[1;32m", "\x1b[0m")
        } else {
            ("", "", "", "", "")
        };

        let line_num = self.line.to_string();
        let gutter_w = line_num.len().max(1);
        let pad_arrow = " ".repeat(gutter_w);
        let pad_pipe = " ".repeat(gutter_w + 1);

        let mut out = String::new();
        let _ = writeln!(
            out,
            "{c_level}{level_str}[{}]{c_reset}{c_bold}: {}{c_reset}",
            self.code, self.message
        );
        let _ = write!(
            out,
            "{pad_arrow}{c_gutter}-->{c_reset} {}:{}:{}",
            self.file, self.line, self.column
        );

        if let Some(src_line) = &self.source_line {
            let col_chars = self.column.saturating_sub(1) as usize;
            let span_bytes = match (self.span_start, self.span_end) {
                (Some(start), Some(end)) if end > start => (end - start) as usize,
                _ => 1,
            };

            let mut caret_pad = String::new();
            let mut col_byte = src_line.len();
            for (char_idx, (byte_idx, ch)) in src_line.char_indices().enumerate() {
                if char_idx < col_chars {
                    if ch == '\t' {
                        caret_pad.push('\t');
                    } else {
                        caret_pad.push(' ');
                    }
                } else {
                    col_byte = byte_idx;
                    break;
                }
            }

            let highlight_end = col_byte.saturating_add(span_bytes).min(src_line.len());
            let mut caret_len = 0usize;
            for (byte_idx, _) in src_line.char_indices() {
                if byte_idx >= col_byte && byte_idx < highlight_end {
                    caret_len += 1;
                }
            }
            let carets = "^".repeat(caret_len.max(1));

            let _ = write!(
                out,
                "\n{pad_pipe}{c_gutter}|{c_reset}\n{c_gutter}{line_num:>gutter_w$} |{c_reset} {src_line}\n{pad_pipe}{c_gutter}|{c_reset} {caret_pad}{c_level}{carets}{c_reset}"
            );
        }

        if let Some(help) = &self.help {
            let _ = write!(
                out,
                "\n{pad_pipe}{c_gutter}={c_reset} {c_help}help{c_reset}: {help}"
            );
        }

        out
    }
}

#[derive(Debug, Clone)]
pub(crate) struct LineIndex {
    line_starts: Vec<u32>,
}

impl LineIndex {
    pub(crate) fn new(source: &str) -> Self {
        let mut line_starts = vec![0u32];
        for (idx, byte) in source.bytes().enumerate() {
            if byte == b'\n' {
                line_starts.push((idx + 1) as u32);
            }
        }
        Self { line_starts }
    }

    pub(crate) fn line_col(&self, source: &str, offset: u32) -> (u32, u32) {
        let line_idx = match self.line_starts.binary_search(&offset) {
            Ok(idx) => idx,
            Err(idx) => idx.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx] as usize;
        let clamped_off = (offset as usize).min(source.len());
        let line = (line_idx as u32) + 1;
        let column = if clamped_off >= line_start {
            let mut end = clamped_off;
            while end > line_start && !source.is_char_boundary(end) {
                end -= 1;
            }
            (source[line_start..end].chars().count() as u32) + 1
        } else {
            1
        };
        (line, column)
    }

    pub(crate) fn line_text(&self, source: &str, line: u32) -> Option<String> {
        let idx = line.checked_sub(1)? as usize;
        let start = *self.line_starts.get(idx)? as usize;
        let end = self
            .line_starts
            .get(idx + 1)
            .map_or(source.len(), |&off| off as usize);
        let raw = source.get(start..end)?;
        let trimmed = raw.strip_suffix('\n').unwrap_or(raw);
        let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
        Some(trimmed.to_owned())
    }
}
