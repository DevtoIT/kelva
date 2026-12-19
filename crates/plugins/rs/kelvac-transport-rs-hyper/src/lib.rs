mod emit;
mod plan;
mod routes;
mod rpc;

use kelvac_ir::{PluginError, PluginResponse, TransportEmitContext, TransportPlugin};

pub(crate) const ALLOWED_TRANSPORT_OPTIONS: &[&str] = &[
    "file_name",
    "views_module",
    "asset_base",
    "chunk_base",
    "loader_src",
    "stylesheet_href",
    "nav_src",
    "prefetch",
    "prefetch_src",
    "secure_cookie",
];

#[derive(Debug, Default, Clone, Copy)]
pub struct HyperTransportPlugin;

impl TransportPlugin for HyperTransportPlugin {
    fn name(&self) -> &'static str {
        "rs-hyper"
    }

    fn emit(&self, ctx: &TransportEmitContext) -> Result<PluginResponse, PluginError> {
        emit::emit_hyper_transport(ctx)
    }
}
