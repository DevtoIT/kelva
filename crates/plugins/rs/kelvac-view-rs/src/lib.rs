mod dev_ir;
mod discover;
mod emit;
mod expr;
mod render;
mod schema;

use kelvac_ir::{
    DiscoverContext, DiscoverOutput, PluginError, ViewEmitContext, ViewEmitOutput, ViewPlugin,
};

pub(crate) const ALLOWED_VIEW_OPTIONS: &[&str] = &["file_name", "module_name"];

#[derive(Debug, Default, Clone, Copy)]
pub struct RustViewPlugin;

impl ViewPlugin for RustViewPlugin {
    fn name(&self) -> &'static str {
        "rs"
    }

    fn discover(&self, ctx: &DiscoverContext) -> Result<DiscoverOutput, PluginError> {
        Ok(discover::discover_rust_rpcs(ctx))
    }

    fn emit(&self, ctx: &ViewEmitContext) -> Result<ViewEmitOutput, PluginError> {
        emit::emit_rust_views(ctx)
    }
}
