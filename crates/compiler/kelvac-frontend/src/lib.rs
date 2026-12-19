mod capture;
mod diag;
mod graph;
mod lower;
pub mod mdx;
mod routes;
mod schema;
pub mod ts_client;
mod verify;

use std::path::PathBuf;

use kelvac_ir::{
    ClientSplitManifest, DiscoverOutput, IrEnumSchema, IrRpcEndpoint, IrStructSchema,
    IrTupleSchema, IrType, IrUnionSchema, SsrIrModule,
};
use oxc_allocator::Allocator;
use serde::{Deserialize, Serialize};

pub use diag::FrontendDiagnostic;
pub use mdx::{MdxHighlightClasses, MdxHighlightConfig};
pub use ts_client::emit_ts_rpc_client;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompileOptions {
    pub entry: PathBuf,
    #[serde(default)]
    pub tsconfig: Option<PathBuf>,
    #[serde(default)]
    pub chunk_base: String,
    #[serde(default)]
    pub discovered_type_pool: Vec<IrType>,
    #[serde(default)]
    pub discovered_structs: Vec<IrStructSchema>,
    #[serde(default)]
    pub discovered_enums: Vec<IrEnumSchema>,
    #[serde(default)]
    pub discovered_tuples: Vec<IrTupleSchema>,
    #[serde(default)]
    pub discovered_unions: Vec<IrUnionSchema>,
    #[serde(default)]
    pub discovered_rpcs: Vec<IrRpcEndpoint>,
    #[serde(default)]
    pub mdx_highlight: MdxHighlightConfig,
}

impl CompileOptions {
    #[must_use]
    pub fn with_discovered(mut self, discovered: &DiscoverOutput) -> Self {
        self.discovered_type_pool.clone_from(&discovered.type_pool);
        self.discovered_structs.clone_from(&discovered.structs);
        self.discovered_enums.clone_from(&discovered.enums);
        self.discovered_tuples.clone_from(&discovered.tuples);
        self.discovered_unions.clone_from(&discovered.unions);
        self.discovered_rpcs.clone_from(&discovered.rpcs);
        self
    }
}

pub(crate) struct DiscoveredRpcInput<'a> {
    pub(crate) type_pool: &'a [IrType],
    pub(crate) structs: &'a [IrStructSchema],
    pub(crate) enums: &'a [IrEnumSchema],
    pub(crate) tuples: &'a [IrTupleSchema],
    pub(crate) unions: &'a [IrUnionSchema],
    pub(crate) rpcs: &'a [IrRpcEndpoint],
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompileOutput {
    pub ir: SsrIrModule,
    pub manifest: ClientSplitManifest,
    pub diagnostics: Vec<FrontendDiagnostic>,
}

pub fn compile_project(options: &CompileOptions) -> Result<CompileOutput, Vec<FrontendDiagnostic>> {
    let allocator = Allocator::default();
    let (loaded, parsed) = graph::load_and_parse_project_graph(
        &allocator,
        &options.entry,
        options.tsconfig.as_deref(),
        &options.mdx_highlight,
    )?;

    let discovered = DiscoveredRpcInput {
        type_pool: &options.discovered_type_pool,
        structs: &options.discovered_structs,
        enums: &options.discovered_enums,
        tuples: &options.discovered_tuples,
        unions: &options.discovered_unions,
        rpcs: &options.discovered_rpcs,
    };
    let mut diagnostics = Vec::new();
    let (ir, manifest) = lower::lower_graph(
        &loaded,
        &parsed,
        &options.chunk_base,
        &discovered,
        &mut diagnostics,
    );

    if diagnostics.iter().any(FrontendDiagnostic::is_error) {
        return Err(diagnostics);
    }

    Ok(CompileOutput {
        ir,
        manifest,
        diagnostics,
    })
}
