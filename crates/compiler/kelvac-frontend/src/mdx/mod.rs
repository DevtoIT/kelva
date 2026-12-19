mod block;
mod frontmatter;
mod highlight;
mod inline;

use std::fmt;

pub use frontmatter::{FrontmatterEntry, FrontmatterValue, extract_frontmatter};
pub use highlight::{MdxHighlightClasses, MdxHighlightConfig};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdxError {
    pub message: String,
    pub line: Option<u32>,
}

impl fmt::Display for MdxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MdxError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledMdx {
    pub code: String,
    pub line_map: Vec<u32>,
}

pub fn compile(source: &str) -> Result<CompiledMdx, MdxError> {
    compile_with_name(source, "Page")
}

pub fn compile_with_name(source: &str, component_name: &str) -> Result<CompiledMdx, MdxError> {
    compile_with_options(source, component_name, &MdxHighlightConfig::default())
}

pub fn compile_with_options(
    source: &str,
    component_name: &str,
    highlight: &MdxHighlightConfig,
) -> Result<CompiledMdx, MdxError> {
    let (fm_entries, body, body_start_line) = frontmatter::extract_frontmatter_with_line(source)?;
    let compiled = block::compile_blocks(body, body_start_line, true, highlight);

    let mut out = String::new();
    let mut line_map: Vec<u32> = Vec::new();

    for stmt in &compiled.esm_statements {
        for (offset, line) in stmt.text.lines().enumerate() {
            out.push_str(line);
            out.push('\n');
            line_map.push(stmt.start_line.saturating_add(offset as u32));
        }
    }

    if !fm_entries.is_empty() {
        if !out.is_empty() {
            out.push('\n');
            line_map.push(1);
        }
        let meta_code = frontmatter::emit_meta_export(&fm_entries);
        for line in meta_code.lines() {
            out.push_str(line);
            out.push('\n');
            line_map.push(2);
        }
    }

    if compiled.has_default_export {
        if !compiled.jsx_blocks.is_empty() {
            return Err(MdxError {
                message:
                    "MDX file cannot define `export default` alongside Markdown/JSX body content"
                        .to_owned(),
                line: compiled.jsx_blocks.first().map(|b| b.start_line),
            });
        }
    } else {
        if !out.is_empty() {
            out.push('\n');
            line_map.push(body_start_line);
        }
        let comp_line = compiled
            .jsx_blocks
            .first()
            .map_or(body_start_line, |b| b.start_line);
        out.push_str("export default function ");
        out.push_str(component_name);
        out.push_str("() {\n  return (\n    <>\n");
        line_map.push(comp_line);
        line_map.push(comp_line);
        line_map.push(comp_line);

        for block in &compiled.jsx_blocks {
            for (offset, line) in block.jsx.lines().enumerate() {
                out.push_str("      ");
                out.push_str(line);
                out.push('\n');
                line_map.push(block.start_line.saturating_add(offset as u32));
            }
        }
        let end_line = compiled
            .jsx_blocks
            .last()
            .map_or(body_start_line, |b| b.start_line);
        out.push_str("    </>\n  );\n}\n");
        line_map.push(end_line);
        line_map.push(end_line);
        line_map.push(end_line);
    }

    Ok(CompiledMdx {
        code: out,
        line_map,
    })
}
