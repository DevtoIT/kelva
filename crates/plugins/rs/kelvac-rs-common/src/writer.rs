use std::fmt::{self, Write as _};

#[derive(Debug, Default, Clone)]
pub struct CodeWriter {
    buf: String,
    indent: usize,
}

impl CodeWriter {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: String::with_capacity(capacity),
            indent: 0,
        }
    }

    pub fn into_string(self) -> String {
        self.buf
    }

    pub fn indent(&mut self) {
        self.indent += 1;
    }

    pub fn dedent(&mut self) {
        self.indent = self.indent.saturating_sub(1);
    }

    pub fn blank(&mut self) {
        self.buf.push('\n');
    }

    pub fn line(&mut self, text: &str) {
        if !text.is_empty() {
            self.write_indent();
            self.buf.push_str(text);
        }
        self.buf.push('\n');
    }

    pub fn line_fmt(&mut self, args: fmt::Arguments<'_>) {
        self.write_indent();
        let _ = self.buf.write_fmt(args);
        self.buf.push('\n');
    }

    pub fn block(&mut self, header: &str, body: impl FnOnce(&mut Self)) {
        self.write_indent();
        self.buf.push_str(header);
        self.buf.push_str(" {\n");
        self.indent += 1;
        body(self);
        self.indent -= 1;
        self.write_indent();
        self.buf.push_str("}\n");
    }

    pub fn block_suffix(&mut self, header: &str, suffix: &str, body: impl FnOnce(&mut Self)) {
        self.write_indent();
        self.buf.push_str(header);
        self.buf.push_str(" {\n");
        self.indent += 1;
        body(self);
        self.indent -= 1;
        self.write_indent();
        self.buf.push('}');
        self.buf.push_str(suffix);
        self.buf.push('\n');
    }

    pub fn current_indent(&self) -> String {
        " ".repeat(self.indent * 4)
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.buf.push_str("    ");
        }
    }
}
