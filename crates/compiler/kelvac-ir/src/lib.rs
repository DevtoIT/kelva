pub mod dev_protocol;
pub mod ir;
pub mod layout;
pub mod manifest;
pub mod opt;
pub mod plugin;
pub mod route_sort;
pub mod wire;

pub use dev_protocol::{DEV_PROTOCOL_VERSION, DevPropsPayload, IrValue};
pub use ir::{
    AttrBindKind, BinOpKind, BuiltinOp, IrAsyncTask, IrBindTarget, IrComponent, IrEnumSchema,
    IrEnumVariant, IrExpr, IrFlushPolicy, IrFunction, IrHandlerProp, IrHeadMode, IrParam,
    IrPureStmt, IrRoute, IrRouteParam, IrRpcEndpoint, IrStaticHead, IrStructField, IrStructSchema,
    IrTupleSchema, IrType, IrUnionSchema, LocalId, NodeSlotId, PureFnId, ReachableTypes,
    ScopeSlotId, SigSlotId, SsrInstr, SsrIrModule, TextRunSlotId, TextSegLen, TypeId, UnaryOpKind,
    escape_html_bytes, try_utf16_code_units, utf16_code_units, write_escaped_html,
};
pub use layout::{align_up, field_layout, layout_struct_fields};
pub use manifest::{
    ClientChunkEntry, ClientChunkKind, ClientRefBinding, ClientRouteEntry, ClientSplitManifest,
    MANIFEST_PROTOCOL_VERSION, ManifestEnumSchema, ManifestEnumVariant, ManifestFieldType,
    ManifestImport, ManifestModuleDecl, ManifestStoreBinding, ManifestStructField,
    ManifestStructSchema,
};
pub use opt::{
    coalesce_static_bytes, elide_escapes, eliminate_dead_scopes_and_nodes, optimize_module,
    prune_dead_components, prune_dead_structs,
};
pub use plugin::{
    AssetManifestSummary, DiagnosticLevel, DiscoverContext, DiscoverOutput, GeneratedFile,
    PLUGIN_PROTOCOL_VERSION, PathValidationError, PluginDiagnostic, PluginEnvelope, PluginError,
    PluginKind, PluginOptions, PluginResponse, TransportEmitContext, TransportPlugin,
    ViewEmitContext, ViewEmitOutput, ViewPlugin, run_transport_cli, run_view_cli,
    validate_discover_output_paths, validate_generated_file_paths, validate_output_path,
    validate_response_paths, validate_view_output_paths,
};
pub use route_sort::{compare_not_found_specificity, compare_route_specificity, route_segments};
