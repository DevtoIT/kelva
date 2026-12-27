mod component;
mod discover;
mod expr;
mod jsx;
mod link;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;

use oxc_ast::ast::{
    ArrowFunctionBody, ArrowFunctionExpression, BindingPattern, Declaration, Expression,
    FormalParameters, Function, ObjectExpression, ObjectPropertyKind, Statement,
};
use oxc_semantic::SymbolId;
use oxc_span::Span;

use kelvac_ir::{
    ClientChunkEntry, ClientChunkKind, ClientRouteEntry, ClientSplitManifest, IrAsyncTask,
    IrBindTarget, IrCacheScope, IrComponent, IrExpr, IrFlushPolicy, IrFunction, IrHeadMode,
    IrParam, IrRoute, IrRouteCache, IrRpcEndpoint, IrStaticHead, IrType, LocalId,
    MANIFEST_PROTOCOL_VERSION, ManifestEnumSchema, ManifestImport, ManifestModuleDecl,
    ManifestStoreBinding, ManifestStructSchema, PureFnId, SigSlotId, SsrInstr, SsrIrModule,
    compare_not_found_specificity, compare_route_specificity, optimize_module,
    prune_dead_components,
};

use crate::DiscoveredRpcInput;
use crate::capture::{TrackedSignal, symbol_referenced_in_span};
use crate::diag::FrontendDiagnostic;
use crate::graph::{LoadedGraph, ModuleId, ModuleSource, ParsedModule, resolve_symbol};
use crate::schema::{SchemaRegistry, property_key_name, unwrap_export_decl};

#[derive(Clone, Copy)]
pub(super) enum CompFnAst<'a> {
    Arrow(&'a ArrowFunctionExpression<'a>),
    Function(&'a Function<'a>),
}

impl<'a> CompFnAst<'a> {
    pub(super) fn params(&self) -> &'a FormalParameters<'a> {
        match self {
            Self::Arrow(a) => &a.params,
            Self::Function(f) => &f.params,
        }
    }

    pub(super) fn body_stmts(&self) -> Option<&'a [Statement<'a>]> {
        match self {
            Self::Arrow(a) => match &a.body {
                ArrowFunctionBody::FunctionBody(b) => Some(&b.statements),
                _ => None,
            },
            Self::Function(f) => f.body.as_ref().map(|b| b.statements.as_slice()),
        }
    }

    pub(super) fn arrow_expr_body(&self) -> Option<&'a Expression<'a>> {
        match self {
            Self::Arrow(a) => a.body.as_expression(),
            Self::Function(_) => None,
        }
    }

    pub(super) fn span(&self) -> Span {
        match self {
            Self::Arrow(a) => a.span,
            Self::Function(f) => f.span,
        }
    }
}

pub(super) struct DiscoveredComponent<'a> {
    pub(super) module_id: ModuleId,
    pub(super) name: String,
    pub(super) fn_ast: CompFnAst<'a>,
    pub(super) component_idx: u32,
    pub(super) schema_id: u16,
    pub(super) props_type: IrType,
    pub(super) async_input_fields: Option<HashSet<String>>,
}

pub(super) struct PureFnEntry<'a> {
    pub(super) id: PureFnId,
    pub(super) module_id: ModuleId,
    pub(super) name: String,
    pub(super) symbol_id: Option<SymbolId>,
    pub(super) params: Vec<IrParam>,
    pub(super) param_symbols: Vec<(SymbolId, LocalId, IrType)>,
    pub(super) param_patterns: Vec<(&'a BindingPattern<'a>, LocalId, IrType)>,
    pub(super) ret_ty: IrType,
    pub(super) ret_ty_inferred: bool,
    pub(super) fn_ast: CompFnAst<'a>,
}

#[derive(Clone)]
pub(super) struct SignalInfo {
    pub(super) slot: SigSlotId,
    pub(super) val_local: LocalId,
    pub(super) ty: IrType,
    pub(super) symbol_id: SymbolId,
}

#[derive(Clone)]
pub(super) struct LazyHandlerInfo {
    pub(super) chunk_sym: String,
    pub(super) uses_mount_scope: bool,
    pub(super) span: Span,
    pub(super) modifiers: u8,
}

#[derive(Clone)]
pub(super) struct LoweredExpr {
    pub(super) expr: IrExpr,
    pub(super) ty: IrType,
    pub(super) signal: Option<SigSlotId>,
    pub(super) reactive_signals: BTreeSet<SigSlotId>,
    pub(super) is_live_signal_value: bool,
}

impl LoweredExpr {
    pub(super) fn plain(expr: IrExpr, ty: IrType) -> Self {
        Self::with_reactive(expr, ty, BTreeSet::new())
    }

    pub(super) fn with_reactive(
        expr: IrExpr,
        ty: IrType,
        reactive_signals: BTreeSet<SigSlotId>,
    ) -> Self {
        Self {
            expr,
            ty,
            signal: None,
            reactive_signals,
            is_live_signal_value: false,
        }
    }
}

#[allow(clippy::struct_excessive_bools)]
pub(super) struct ChunkSpec<'a> {
    pub(super) source_file: &'a str,
    pub(super) component_name: &'a str,
    pub(super) kind: ClientChunkKind,
    pub(super) span: Span,
    pub(super) captured_signals: Vec<u16>,
    pub(super) captured_locals: Vec<String>,
    pub(super) signal_names: Vec<String>,
    pub(super) store_bindings: Vec<ManifestStoreBinding>,
    pub(super) imports: Vec<ManifestImport>,
    pub(super) module_decls: Vec<ManifestModuleDecl>,
    pub(super) uses_mount_scope: bool,
    pub(super) is_async: bool,
    pub(super) uses_kbp_runtime: bool,
    pub(super) needs_complex_kbp: bool,
    pub(super) needs_schemas: bool,
}

#[derive(Hash, PartialEq, Eq)]
struct ComputedDedupKey {
    source_file: String,
    code: String,
    captured_signals: Vec<u16>,
    captured_locals: Vec<String>,
    signal_names: Vec<String>,
    store_bindings: Vec<(String, Vec<(String, u32)>)>,
}

const INTERACT_TIER_SPLIT_BYTES: usize = 2048;

pub(super) struct ChunkGenerator {
    pub(super) entries: Vec<ClientChunkEntry>,
    entry_comp_names: Vec<String>,
    ordinal: u32,
    computed_dedup: HashMap<ComputedDedupKey, String>,
}

impl ChunkGenerator {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            entry_comp_names: Vec::new(),
            ordinal: 0,
            computed_dedup: HashMap::new(),
        }
    }

    pub(super) fn push(&mut self, spec: ChunkSpec<'_>, source: &str) -> String {
        let code = source
            .get(spec.span.start as usize..spec.span.end as usize)
            .unwrap_or("")
            .to_owned();
        self.push_with_code(spec, code)
    }

    pub(super) fn push_with_code(&mut self, spec: ChunkSpec<'_>, code: String) -> String {
        if spec.kind == ClientChunkKind::ComputedFn {
            let key = ComputedDedupKey {
                source_file: spec.source_file.to_owned(),
                code: code.clone(),
                captured_signals: spec.captured_signals.clone(),
                captured_locals: spec.captured_locals.clone(),
                signal_names: spec.signal_names.clone(),
                store_bindings: spec
                    .store_bindings
                    .iter()
                    .map(|b| (b.name.clone(), b.fields.clone()))
                    .collect(),
            };
            if let Some(existing) = self.computed_dedup.get(&key) {
                return existing.clone();
            }
            let full_sym = self.emit_chunk(spec, code);
            self.computed_dedup.insert(key, full_sym.clone());
            return full_sym;
        }
        self.emit_chunk(spec, code)
    }

    fn emit_chunk(&mut self, spec: ChunkSpec<'_>, code: String) -> String {
        let ord = self.ordinal;
        self.ordinal += 1;

        let sym_prefix = chunk_kind_sym_prefix(spec.kind);
        let chunk_id = format!("__tmp_{ord}");
        let symbol = format!("{sym_prefix}{ord}");
        let full_sym = format!("{chunk_id}#{symbol}");

        self.entry_comp_names.push(spec.component_name.to_owned());
        self.entries.push(ClientChunkEntry {
            chunk_id,
            symbol,
            kind: spec.kind,
            source_file: spec.source_file.to_owned(),
            span_start: spec.span.start,
            span_end: spec.span.end,
            code,
            captured_signals: spec.captured_signals,
            captured_locals: spec.captured_locals,
            signal_names: spec.signal_names,
            store_bindings: spec.store_bindings,
            imports: spec.imports,
            module_decls: spec.module_decls,
            ref_bindings: Vec::new(),
            uses_mount_scope: spec.uses_mount_scope,
            is_async: spec.is_async,
            uses_kbp_runtime: spec.uses_kbp_runtime,
            needs_complex_kbp: spec.needs_complex_kbp,
            needs_schemas: spec.needs_schemas,
        });

        full_sym
    }

    pub(super) fn finalize_component_chunks(&mut self, start: usize, comp_body: &mut [SsrInstr]) {
        self.computed_dedup.clear();
        if start >= self.entries.len() {
            return;
        }

        let comp_name = self
            .entry_comp_names
            .get(start)
            .map_or("comp", String::as_str)
            .to_owned();
        let comp_slug = sanitize_slug(&comp_name);

        let mut tier0_signals: HashSet<u16> = HashSet::new();
        for entry in &self.entries[start..] {
            if matches!(
                entry.kind,
                ClientChunkKind::MountHook | ClientChunkKind::EffectHook
            ) {
                for &sig in &entry.captured_signals {
                    tier0_signals.insert(sig);
                }
            }
        }

        let mut tier0_indices: Vec<usize> = Vec::new();
        let mut tier1_indices: Vec<usize> = Vec::new();
        for (offset, entry) in self.entries[start..].iter().enumerate() {
            let idx = start + offset;
            let is_tier0 = match entry.kind {
                ClientChunkKind::MountHook | ClientChunkKind::EffectHook => true,
                ClientChunkKind::ComputedFn | ClientChunkKind::StructuralBlock => entry
                    .captured_signals
                    .iter()
                    .any(|sig| tier0_signals.contains(sig)),
                ClientChunkKind::LazyHandler => false,
            };
            if is_tier0 {
                tier0_indices.push(idx);
            } else {
                tier1_indices.push(idx);
            }
        }

        let should_split = if !tier0_indices.is_empty() && !tier1_indices.is_empty() {
            let tier1_bytes: usize = tier1_indices
                .iter()
                .map(|&idx| self.entries[idx].code.len())
                .sum();
            let tier0_imports: HashSet<&str> = tier0_indices
                .iter()
                .flat_map(|&idx| self.entries[idx].imports.iter().map(|i| i.source.as_str()))
                .collect();
            let tier1_has_distinct_pkg = tier1_indices.iter().any(|&idx| {
                self.entries[idx].imports.iter().any(|imp| {
                    !imp.source.starts_with('.')
                        && !imp.source.starts_with('/')
                        && !imp.source.starts_with("@kelva/")
                        && !tier0_imports.contains(imp.source.as_str())
                })
            });
            tier1_bytes >= INTERACT_TIER_SPLIT_BYTES || tier1_has_distinct_pkg
        } else {
            false
        };

        let groups: Vec<(&str, Vec<usize>)> = if should_split {
            vec![("", tier0_indices), ("_i", tier1_indices)]
        } else {
            vec![("", (start..self.entries.len()).collect())]
        };

        let mut sym_remap: HashMap<String, String> = HashMap::new();
        for (tier_suffix, indices) in groups {
            if indices.is_empty() {
                continue;
            }
            let mut m_cnt = 0u32;
            let mut e_cnt = 0u32;
            let mut h_cnt = 0u32;
            let mut c_cnt = 0u32;
            let mut b_cnt = 0u32;

            let mut local_syms: Vec<(usize, String, String)> = Vec::with_capacity(indices.len());
            for &idx in &indices {
                let entry = &self.entries[idx];
                let old_full = format!("{}#{}", entry.chunk_id, entry.symbol);
                let new_sym = match entry.kind {
                    ClientChunkKind::MountHook => {
                        let s = format!("m{m_cnt}");
                        m_cnt += 1;
                        s
                    }
                    ClientChunkKind::EffectHook => {
                        let s = format!("e{e_cnt}");
                        e_cnt += 1;
                        s
                    }
                    ClientChunkKind::LazyHandler => {
                        let s = format!("h{h_cnt}");
                        h_cnt += 1;
                        s
                    }
                    ClientChunkKind::ComputedFn => {
                        let s = format!("c{c_cnt}");
                        c_cnt += 1;
                        s
                    }
                    ClientChunkKind::StructuralBlock => {
                        let s = format!("b{b_cnt}");
                        b_cnt += 1;
                        s
                    }
                };
                local_syms.push((idx, old_full, new_sym));
            }

            let mut hasher = blake3::Hasher::new();
            hasher.update(b"KLVA-CMP-CHUNK-V2\0");
            hasher.update(comp_name.as_bytes());
            hasher.update(b"\0");
            hasher.update(tier_suffix.as_bytes());
            hasher.update(b"\0");
            for (idx, _, new_sym) in &local_syms {
                let entry = &self.entries[*idx];
                hasher.update(entry.source_file.as_bytes());
                hasher.update(b"\0");
                hasher.update(new_sym.as_bytes());
                hasher.update(b"\0");
                hasher.update(entry.code.as_bytes());
                hasher.update(b"\0");
                for &sig in &entry.captured_signals {
                    hasher.update(&sig.to_le_bytes());
                }
                for loc in &entry.captured_locals {
                    hasher.update(loc.as_bytes());
                    hasher.update(b"\0");
                }
                for imp in &entry.imports {
                    hasher.update(imp.source.as_bytes());
                    hasher.update(b":");
                    hasher.update(imp.imported.as_bytes());
                    hasher.update(b":");
                    hasher.update(imp.local.as_bytes());
                    hasher.update(b"\0");
                }
                for decl in &entry.module_decls {
                    hasher.update(&decl.span_start.to_le_bytes());
                    hasher.update(decl.code.as_bytes());
                    hasher.update(b"\0");
                }
                for rb in &entry.ref_bindings {
                    hasher.update(rb.ref_name.as_bytes());
                    hasher.update(&rb.node_slot.to_le_bytes());
                }
                hasher.update(&[
                    u8::from(entry.uses_mount_scope),
                    u8::from(entry.is_async),
                    u8::from(entry.uses_kbp_runtime),
                    u8::from(entry.needs_complex_kbp),
                    u8::from(entry.needs_schemas),
                ]);
            }
            let digest = hasher.finalize();
            let b = digest.as_bytes();
            let hex8 = format!("{:02x}{:02x}{:02x}{:02x}", b[0], b[1], b[2], b[3]);
            let chunk_id = format!("cmp_{comp_slug}{tier_suffix}_{hex8}");

            for (idx, old_full, new_sym) in local_syms {
                let new_full = format!("{chunk_id}#{new_sym}");
                sym_remap.insert(old_full, new_full);
                self.entries[idx].chunk_id.clone_from(&chunk_id);
                self.entries[idx].symbol = new_sym;
            }
        }

        if !sym_remap.is_empty() {
            rewrite_instr_syms(comp_body, &sym_remap);
        }
    }
}

const fn chunk_kind_sym_prefix(kind: ClientChunkKind) -> &'static str {
    match kind {
        ClientChunkKind::LazyHandler => "h",
        ClientChunkKind::MountHook => "m",
        ClientChunkKind::EffectHook => "e",
        ClientChunkKind::ComputedFn => "c",
        ClientChunkKind::StructuralBlock => "b",
    }
}

fn rewrite_instr_syms(instrs: &mut [SsrInstr], remap: &HashMap<String, String>) {
    for instr in instrs {
        match instr {
            SsrInstr::RegisterComputed { fn_sym, .. } => {
                if let Some(next) = remap.get(fn_sym) {
                    fn_sym.clone_from(next);
                }
            }
            SsrInstr::BindDom {
                target: IrBindTarget::StructuralBlock { block_sym, .. },
                ..
            }
            | SsrInstr::BindPropDom {
                target: IrBindTarget::StructuralBlock { block_sym, .. },
                ..
            } => {
                if let Some(next) = remap.get(block_sym) {
                    block_sym.clone_from(next);
                }
            }
            SsrInstr::WriteMountAttr { mount_syms, .. } => {
                for sym in mount_syms {
                    if let Some(next) = remap.get(sym) {
                        sym.clone_from(next);
                    }
                }
            }
            SsrInstr::WriteActionAttr { chunk_sym, .. }
            | SsrInstr::WriteIslandAttr { chunk_sym, .. } => {
                if let Some(next) = remap.get(chunk_sym) {
                    chunk_sym.clone_from(next);
                }
            }
            SsrInstr::RenderChild { handler_props, .. } => {
                for h in handler_props {
                    if let Some(next) = remap.get(&h.chunk_sym) {
                        h.chunk_sym.clone_from(next);
                    }
                }
            }
            _ => {}
        }
        instr.visit_children_mut(|child| rewrite_instr_syms(child, remap));
    }
}

pub(super) fn build_signal_chunk_meta(
    captured_signals: &[u16],
    tracked_signals: &[TrackedSignal],
) -> (Vec<String>, Vec<ManifestStoreBinding>) {
    let mut signal_names = Vec::with_capacity(captured_signals.len());
    let mut stores: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();

    for &sig_idx in captured_signals {
        if let Some(sig) = tracked_signals.iter().find(|s| s.local_sig_idx == sig_idx) {
            if let Some(field) = &sig.field_name {
                signal_names.push(String::new());
                stores
                    .entry(sig.name.clone())
                    .or_default()
                    .push((field.clone(), u32::from(sig_idx)));
            } else {
                signal_names.push(sig.name.clone());
            }
        } else {
            signal_names.push(String::new());
        }
    }

    let store_bindings = stores
        .into_iter()
        .map(|(name, fields)| ManifestStoreBinding { name, fields })
        .collect();

    (signal_names, store_bindings)
}

pub(super) fn collect_binding_symbols(pat: &BindingPattern<'_>, out: &mut Vec<(SymbolId, String)>) {
    match pat {
        BindingPattern::BindingIdentifier(id) => {
            if let Some(sym) = id.symbol_id.get() {
                out.push((sym, id.name.as_str().to_owned()));
            }
        }
        BindingPattern::ObjectPattern(obj) => {
            for prop in &obj.properties {
                collect_binding_symbols(&prop.value, out);
            }
            if let Some(rest) = &obj.rest {
                collect_binding_symbols(&rest.argument, out);
            }
        }
        BindingPattern::ArrayPattern(arr) => {
            for elem in &arr.elements {
                if let Some(p) = elem.as_binding_pattern() {
                    collect_binding_symbols(p, out);
                }
            }
            if let Some(rest) = &arr.rest {
                collect_binding_symbols(&rest.argument, out);
            }
        }
        BindingPattern::AssignmentPattern(assign) => {
            collect_binding_symbols(&assign.left, out);
        }
    }
}

fn collect_binding_symbol_ids(pat: &BindingPattern<'_>, out: &mut Vec<SymbolId>) {
    match pat {
        BindingPattern::BindingIdentifier(id) => {
            if let Some(sym) = id.symbol_id.get() {
                out.push(sym);
            }
        }
        BindingPattern::ObjectPattern(obj) => {
            for prop in &obj.properties {
                collect_binding_symbol_ids(&prop.value, out);
            }
            if let Some(rest) = &obj.rest {
                collect_binding_symbol_ids(&rest.argument, out);
            }
        }
        BindingPattern::ArrayPattern(arr) => {
            for elem in &arr.elements {
                if let Some(p) = elem.as_binding_pattern() {
                    collect_binding_symbol_ids(p, out);
                }
            }
            if let Some(rest) = &arr.rest {
                collect_binding_symbol_ids(&rest.argument, out);
            }
        }
        BindingPattern::AssignmentPattern(assign) => {
            collect_binding_symbol_ids(&assign.left, out);
        }
    }
}

fn collect_top_level_value_decls(module: &ParsedModule<'_>) -> Vec<(Span, Vec<SymbolId>)> {
    let mut decls = Vec::new();
    for stmt in &module.program.body {
        let Some(decl) = unwrap_export_decl(stmt) else {
            continue;
        };
        match decl {
            Declaration::FunctionDeclaration(f) => {
                if let Some(sym) = f.id.as_ref().and_then(|id| id.symbol_id.get()) {
                    decls.push((f.span, vec![sym]));
                }
            }
            Declaration::ClassDeclaration(c) => {
                if let Some(sym) = c.id.as_ref().and_then(|id| id.symbol_id.get()) {
                    decls.push((c.span, vec![sym]));
                }
            }
            Declaration::VariableDeclaration(v) => {
                let mut syms = Vec::new();
                for d in &v.declarations {
                    collect_binding_symbol_ids(&d.id, &mut syms);
                }
                if !syms.is_empty() {
                    decls.push((v.span, syms));
                }
            }
            _ => {}
        }
    }
    decls
}

pub(super) fn collect_chunk_deps(
    module: &ParsedModule<'_>,
    source: &str,
    span: Span,
) -> (Vec<ManifestImport>, Vec<ManifestModuleDecl>) {
    let top_decls = collect_top_level_value_decls(module);
    collect_chunk_deps_with_decls(module, &top_decls, source, span)
}

fn collect_chunk_deps_with_decls(
    module: &ParsedModule<'_>,
    top_decls: &[(Span, Vec<SymbolId>)],
    source: &str,
    span: Span,
) -> (Vec<ManifestImport>, Vec<ManifestModuleDecl>) {
    let mut included = vec![false; top_decls.len()];
    let mut active_spans = vec![span];
    let mut cursor = 0;

    while cursor < active_spans.len() {
        let cur_span = active_spans[cursor];
        cursor += 1;
        for (idx, (decl_span, syms)) in top_decls.iter().enumerate() {
            if included[idx] {
                continue;
            }
            if decl_span.start <= span.start && span.end <= decl_span.end {
                continue;
            }
            if syms
                .iter()
                .any(|&sym| symbol_referenced_in_span(&module.semantic, sym, cur_span))
            {
                included[idx] = true;
                active_spans.push(*decl_span);
            }
        }
    }

    let mut module_decls = Vec::new();
    for (idx, (decl_span, _)) in top_decls.iter().enumerate() {
        if included[idx]
            && let Some(code) = source.get(decl_span.start as usize..decl_span.end as usize)
        {
            module_decls.push(ManifestModuleDecl {
                span_start: decl_span.start,
                span_end: decl_span.end,
                code: code.to_owned(),
            });
        }
    }
    module_decls.sort_by_key(|d| d.span_start);

    let mut imports = Vec::new();
    let mut seen = HashSet::new();
    for imp in &module.value_imports {
        let Some(sym) = imp.symbol_id else {
            continue;
        };
        if active_spans
            .iter()
            .any(|&s| symbol_referenced_in_span(&module.semantic, sym, s))
            && seen.insert((imp.manifest.local.clone(), imp.manifest.source.clone()))
        {
            imports.push(imp.manifest.clone());
        }
    }

    (imports, module_decls)
}

pub(super) struct ModuleConstEntry<'a> {
    pub(super) init: &'a Expression<'a>,
    pub(super) explicit_ty: Option<IrType>,
}

pub(super) struct LowerGraphCtx<'a> {
    pub(super) graph: &'a LoadedGraph<'a>,
    pub(super) parsed: &'a [ParsedModule<'a>],
    pub(super) top_level_decls: Vec<Vec<(Span, Vec<SymbolId>)>>,
    pub(super) schemas: SchemaRegistry<'a>,
    pub(super) rpcs: Vec<IrRpcEndpoint>,
    pub(super) pure_entries: Vec<PureFnEntry<'a>>,
    pub(super) pure_index: HashMap<(ModuleId, String), PureFnId>,
    pub(super) components: Vec<DiscoveredComponent<'a>>,
    pub(super) comp_index: HashMap<(ModuleId, String), u32>,
    pub(super) default_comp_index: HashMap<ModuleId, u32>,
    pub(super) module_consts: HashMap<(ModuleId, String), ModuleConstEntry<'a>>,
}

impl LowerGraphCtx<'_> {
    pub(super) fn collect_chunk_deps(
        &self,
        module: &ParsedModule<'_>,
        source: &str,
        span: Span,
    ) -> (Vec<ManifestImport>, Vec<ManifestModuleDecl>) {
        collect_chunk_deps_with_decls(module, &self.top_level_decls[module.id.0], source, span)
    }
}

pub(super) type AsyncTaskSplit = (u32, Vec<(String, IrType)>, Vec<(String, IrType)>);

pub(super) struct LowerEmitState {
    pub(super) chunks: ChunkGenerator,
    pub(super) next_async_slot: u16,
    pub(super) next_async_task: u32,
    pub(super) async_tasks: Vec<IrAsyncTask>,
    pub(super) async_task_splits: Vec<AsyncTaskSplit>,
}

impl LowerEmitState {
    fn new() -> Self {
        Self {
            chunks: ChunkGenerator::new(),
            next_async_slot: 1,
            next_async_task: 0,
            async_tasks: Vec::new(),
            async_task_splits: Vec::new(),
        }
    }
}

pub(crate) fn lower_graph<'a>(
    graph: &'a LoadedGraph<'a>,
    parsed: &'a [ParsedModule<'a>],
    chunk_base: &str,
    discovered_rpcs: &DiscoveredRpcInput<'_>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) -> (SsrIrModule, ClientSplitManifest) {
    let mut ctx = LowerGraphCtx {
        graph,
        parsed,
        top_level_decls: parsed.iter().map(collect_top_level_value_decls).collect(),
        schemas: SchemaRegistry::new(&graph.modules, parsed),
        rpcs: Vec::new(),
        pure_entries: Vec::new(),
        pure_index: HashMap::new(),
        components: Vec::new(),
        comp_index: HashMap::new(),
        default_comp_index: HashMap::new(),
        module_consts: HashMap::new(),
    };
    let mut route_heads: HashMap<ModuleId, IrHeadMode> = HashMap::new();
    let mut route_flush: HashMap<ModuleId, IrFlushPolicy> = HashMap::new();
    let mut route_caches: HashMap<ModuleId, IrRouteCache> = HashMap::new();

    for module in parsed {
        let src = &graph.modules[module.id.0];
        if src.is_rpc {
            ctx.extract_rpc_endpoints(module, diagnostics);
            continue;
        }

        extract_route_metadata(
            module,
            &mut route_heads,
            &mut route_flush,
            &mut route_caches,
        );
        ctx.collect_module_consts(module, diagnostics);
        ctx.collect_pure_functions(module, src, diagnostics);
        ctx.collect_components(module, src, diagnostics);
    }

    let merged_rpcs = ctx.schemas.merge_discovered(
        discovered_rpcs.type_pool,
        discovered_rpcs.structs,
        discovered_rpcs.enums,
        discovered_rpcs.tuples,
        discovered_rpcs.unions,
        discovered_rpcs.rpcs,
        diagnostics,
    );
    for rpc in merged_rpcs {
        if !ctx
            .rpcs
            .iter()
            .any(|existing| existing.rpc_id == rpc.rpc_id)
        {
            ctx.rpcs.push(rpc);
        }
    }

    let pure_order = topo_order_pure_functions(&ctx);
    let mut ir_functions_by_idx: Vec<Option<IrFunction>> =
        (0..ctx.pure_entries.len()).map(|_| None).collect();
    for idx in pure_order {
        if let Some(ir_fn) = component::lower_pure_function(idx, &mut ctx, diagnostics) {
            ctx.pure_entries[idx].ret_ty = ir_fn.ret_ty;
            ir_functions_by_idx[idx] = Some(ir_fn);
        }
    }
    let ir_functions: Vec<IrFunction> = ir_functions_by_idx.into_iter().flatten().collect();

    let mut emit = LowerEmitState::new();
    let mut ir_components = Vec::with_capacity(ctx.components.len());
    let mut comp_files = Vec::with_capacity(ctx.components.len());
    for comp_idx in 0..ctx.components.len() {
        let mod_id = ctx.components[comp_idx].module_id;
        comp_files.push(graph.modules[mod_id.0].display_path.clone());
        let ir_comp = component::lower_component(comp_idx, &mut ctx, &mut emit, diagnostics);
        ir_components.push(ir_comp);
    }

    let fallback_file = graph
        .modules
        .first()
        .map_or_else(|| "<project>".to_owned(), |m| m.display_path.clone());
    for (task_id, input_fields, loaded_fields) in std::mem::take(&mut emit.async_task_splits) {
        if let Some(task) = emit.async_tasks.iter_mut().find(|t| t.task_id == task_id) {
            let pascal_task = crate::schema::pascal_case(&task.name, "AsyncSlot");
            match ctx
                .schemas
                .create_named_struct_schema(format!("{pascal_task}Args"), &input_fields)
            {
                Some(args_sid) => task.input_props_type = Some(IrType::Struct(args_sid)),
                None => diagnostics.push(FrontendDiagnostic::file_error(
                    fallback_file.clone(),
                    "E0201",
                    "schema ID limit exceeded (maximum 65,534 boundary schemas per build)",
                )),
            }
            match ctx
                .schemas
                .create_named_struct_schema(format!("{pascal_task}LoadedProps"), &loaded_fields)
            {
                Some(loaded_sid) => task.loaded_props_type = Some(IrType::Struct(loaded_sid)),
                None => diagnostics.push(FrontendDiagnostic::file_error(
                    fallback_file.clone(),
                    "E0201",
                    "schema ID limit exceeded (maximum 65,534 boundary schemas per build)",
                )),
            }
        }
    }

    let mut route_pairs: Vec<(IrRoute, ClientRouteEntry)> = Vec::new();

    if let Some(discovered) = &graph.routes {
        let mut reported_dynamic_layouts: HashSet<ModuleId> = HashSet::new();
        for layout in &discovered.layouts {
            if let Some(l_mod_id) = module_id_for_path(graph, &layout.abs_file)
                && route_heads.get(&l_mod_id) == Some(&IrHeadMode::Dynamic)
                && reported_dynamic_layouts.insert(l_mod_id)
            {
                let l_src = &graph.modules[l_mod_id.0];
                diagnostics.push(FrontendDiagnostic::file_error(
                    l_src.display_path.clone(),
                    "E0304",
                    "layout files only support static `export const head = { ... }`; dynamic head is not allowed on layouts",
                ));
            }
        }

        for route in &discovered.routes {
            let Some(mod_id) = module_id_for_path(graph, &route.abs_file) else {
                continue;
            };
            let Some(comp_idx) = resolve_module_component(&ctx, mod_id) else {
                let src = &graph.modules[mod_id.0];
                diagnostics.push(FrontendDiagnostic::file_error(
                    src.display_path.clone(),
                    "E0304",
                    "route file does not export a component",
                ));
                continue;
            };

            let mut layout_indices = Vec::new();
            let mut layout_params = Vec::new();
            let mut layout_mod_ids = Vec::new();
            let mut layout_names = Vec::new();
            let mut layout_files = Vec::new();
            for layout in &route.layouts {
                if let Some(l_mod_id) = module_id_for_path(graph, &layout.abs_file) {
                    if route_heads.get(&l_mod_id) == Some(&IrHeadMode::Dynamic)
                        && reported_dynamic_layouts.insert(l_mod_id)
                    {
                        let l_src = &graph.modules[l_mod_id.0];
                        diagnostics.push(FrontendDiagnostic::file_error(
                            l_src.display_path.clone(),
                            "E0304",
                            "layout files only support static `export const head = { ... }`; dynamic head is not allowed on layouts",
                        ));
                    }
                    if let Some(l_idx) = resolve_module_component(&ctx, l_mod_id) {
                        layout_indices.push(l_idx);
                        layout_params.push(layout.params.clone());
                        layout_mod_ids.push(l_mod_id);
                        layout_names.push(ctx.components[l_idx as usize].name.clone());
                        layout_files.push(graph.modules[l_mod_id.0].display_path.clone());
                    } else {
                        let l_src = &graph.modules[l_mod_id.0];
                        diagnostics.push(FrontendDiagnostic::file_error(
                            l_src.display_path.clone(),
                            "E0304",
                            "layout file does not export a component",
                        ));
                    }
                }
            }

            let comp_name = ctx.components[comp_idx as usize].name.clone();
            let source_file = graph.modules[mod_id.0].display_path.clone();
            let (head, layout_head) =
                resolve_route_head(route_heads.get(&mod_id), &layout_mod_ids, &route_heads);

            let ir_route = IrRoute {
                path: route.path.clone(),
                component_idx: comp_idx,
                layout_indices,
                not_found: route.not_found,
                flush_policy: route_flush
                    .get(&mod_id)
                    .copied()
                    .unwrap_or(IrFlushPolicy::AfterGuard),
                head,
                layout_head,
                params: route.params.clone(),
                layout_params,
                page_async_task_ids: Vec::new(),
                layout_async_task_ids: Vec::new(),
                layout_async_task_ids_by_depth: Vec::new(),
                events: Vec::new(),
                page_events: Vec::new(),
                layout_events: Vec::new(),
                stylesheets: Vec::new(),
                cache: route_caches.get(&mod_id).cloned().filter(|c| !c.is_empty()),
            };

            let client_route = ClientRouteEntry {
                path: route.path.clone(),
                component: comp_name,
                source_file,
                layouts: layout_names,
                layout_files,
                component_files: Vec::new(),
                mount_chunks: Vec::new(),
                layout_chunks: Vec::new(),
                page_chunks: Vec::new(),
                stylesheets: Vec::new(),
                not_found: route.not_found,
            };

            route_pairs.push((ir_route, client_route));
        }
    }

    route_pairs.sort_by(|(a, _), (b, _)| match (a.not_found, b.not_found) {
        (false, true) => std::cmp::Ordering::Less,
        (true, false) => std::cmp::Ordering::Greater,
        (false, false) => compare_route_specificity(&a.path, &b.path),
        (true, true) => compare_not_found_specificity(&a.path, &b.path),
    });

    let (ir_routes, mut client_routes): (Vec<IrRoute>, Vec<ClientRouteEntry>) =
        route_pairs.into_iter().unzip();

    let (type_pool, struct_schemas, enum_schemas, tuple_schemas, union_schemas) =
        ctx.schemas.into_parts();
    let module_id = compute_module_id(&graph.modules);
    let stylesheet = detect_project_stylesheet(graph, parsed);
    let global_stylesheets = collect_global_stylesheets(graph, parsed);
    let has_nav = !client_routes.is_empty();

    let comp_css_map: Vec<Vec<String>> = ctx
        .components
        .iter()
        .map(|c| parsed[c.module_id.0].css_imports.clone())
        .collect();

    let mut ir = SsrIrModule {
        module_id,
        build_hash: 0,
        type_pool,
        structs: struct_schemas,
        enums: enum_schemas,
        tuples: tuple_schemas,
        unions: union_schemas,
        functions: ir_functions,
        components: ir_components,
        routes: ir_routes,
        rpcs: ctx.rpcs,
        async_tasks: emit.async_tasks,
    };

    optimize_module(&mut ir);

    let mut reachable_cache: HashMap<u32, ReachableInfo> = HashMap::new();

    for task in &mut ir.async_tasks {
        let info = get_or_collect_reachable(
            task.component_idx,
            &mut reachable_cache,
            &ir.components,
            &comp_files,
            &comp_css_map,
        );
        task.events = info.events.iter().cloned().collect();
    }

    let task_events_by_id: HashMap<u32, Vec<String>> = ir
        .async_tasks
        .iter()
        .map(|t| (t.task_id, t.events.clone()))
        .collect();

    for (ir_route, client_route) in ir.routes.iter_mut().zip(client_routes.iter_mut()) {
        let page_info = get_or_collect_reachable(
            ir_route.component_idx,
            &mut reachable_cache,
            &ir.components,
            &comp_files,
            &comp_css_map,
        )
        .clone();

        let mut layout_info = ReachableInfo::default();
        let mut seen_layout_tasks: HashSet<u32> = HashSet::new();
        let mut per_layout_events = Vec::with_capacity(ir_route.layout_indices.len());
        let mut per_layout_tasks = Vec::with_capacity(ir_route.layout_indices.len());
        for &l_idx in &ir_route.layout_indices {
            let l_info = get_or_collect_reachable(
                l_idx,
                &mut reachable_cache,
                &ir.components,
                &comp_files,
                &comp_css_map,
            );
            per_layout_events.push(l_info.events.iter().cloned().collect());
            let mut depth_tasks = Vec::new();
            for &tid in &l_info.task_ids {
                if seen_layout_tasks.insert(tid) {
                    layout_info.task_ids.push(tid);
                    depth_tasks.push(tid);
                }
            }
            per_layout_tasks.push(depth_tasks);
            layout_info.files.extend(l_info.files.iter().cloned());
            layout_info.events.extend(l_info.events.iter().cloned());
            layout_info.chunks.extend(l_info.chunks.iter().cloned());
            layout_info
                .mount_chunks
                .extend(l_info.mount_chunks.iter().cloned());
            layout_info
                .stylesheets
                .extend(l_info.stylesheets.iter().cloned());
        }

        let mut all_events: BTreeSet<String> = BTreeSet::new();
        all_events.extend(page_info.events.iter().cloned());
        all_events.extend(layout_info.events.iter().cloned());
        for &tid in page_info.task_ids.iter().chain(layout_info.task_ids.iter()) {
            if let Some(tevs) = task_events_by_id.get(&tid) {
                all_events.extend(tevs.iter().cloned());
            }
        }

        let mut route_css: BTreeSet<String> = BTreeSet::new();
        route_css.extend(layout_info.stylesheets.iter().cloned());
        route_css.extend(page_info.stylesheets.iter().cloned());
        let route_css_vec: Vec<String> = route_css.into_iter().collect();

        ir_route.page_async_task_ids = page_info.task_ids;
        ir_route.layout_async_task_ids = layout_info.task_ids;
        ir_route.layout_async_task_ids_by_depth = per_layout_tasks;
        ir_route.events = all_events.into_iter().collect();
        ir_route.page_events = page_info.events.into_iter().collect();
        ir_route.layout_events = per_layout_events;
        ir_route.stylesheets.clone_from(&route_css_vec);

        let excluded: HashSet<&str> = std::iter::once(client_route.source_file.as_str())
            .chain(client_route.layout_files.iter().map(String::as_str))
            .collect();
        let extra_files: BTreeSet<String> = page_info
            .files
            .into_iter()
            .chain(layout_info.files)
            .filter(|f| !excluded.contains(f.as_str()))
            .collect();
        client_route.component_files = extra_files.into_iter().collect();

        let mut mount_chunks: BTreeSet<String> = BTreeSet::new();
        mount_chunks.extend(layout_info.mount_chunks);
        mount_chunks.extend(page_info.mount_chunks);
        client_route.mount_chunks = mount_chunks.into_iter().collect();
        client_route.layout_chunks = layout_info.chunks.into_iter().collect();
        client_route.page_chunks = page_info.chunks.into_iter().collect();
        client_route.stylesheets = route_css_vec;
    }

    prune_dead_components(&mut ir);

    if !ir.routes.is_empty() {
        let mut live_chunk_ids: HashSet<String> = HashSet::new();
        for comp in &ir.components {
            collect_referenced_chunk_ids(&comp.body, &mut live_chunk_ids);
        }
        emit.chunks
            .entries
            .retain(|e| live_chunk_ids.contains(&e.chunk_id));
    }

    let (client_struct_ids, client_enum_ids) =
        collect_client_decoded_schemas(&ir, &emit.chunks.entries);
    let manifest_structs = ir
        .structs
        .iter()
        .filter(|s| client_struct_ids.contains(&s.schema_id))
        .map(|s| ManifestStructSchema::from_ir(s, &ir.type_pool))
        .collect();
    let mut manifest_enums = Vec::new();
    for e in ir
        .enums
        .iter()
        .filter(|e| client_enum_ids.contains(&e.schema_id))
    {
        match ManifestEnumSchema::try_from_ir(e, &ir.type_pool) {
            Ok(manifest_enum) => manifest_enums.push(manifest_enum),
            Err(msg) => diagnostics.push(FrontendDiagnostic::file_error(
                fallback_file.clone(),
                "E0201",
                msg,
            )),
        }
    }

    let mut manifest = ClientSplitManifest {
        protocol_version: MANIFEST_PROTOCOL_VERSION,
        build_hash: 0,
        chunk_base: chunk_base.to_owned(),
        has_nav,
        stylesheet,
        stylesheets: global_stylesheets,
        structs: manifest_structs,
        enums: manifest_enums,
        entries: emit.chunks.entries,
        routes: client_routes,
    };

    let manifest_json =
        serde_json::to_vec(&manifest).expect("ClientSplitManifest serialization is infallible");
    let build_hash = ir.compute_build_hash(&manifest_json);
    ir.build_hash = build_hash;
    manifest.build_hash = build_hash;

    (ir, manifest)
}

fn topo_order_pure_functions(ctx: &LowerGraphCtx<'_>) -> Vec<usize> {
    let n = ctx.pure_entries.len();
    if n <= 1 {
        return (0..n).collect();
    }

    let mut deps: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (caller_idx, caller) in ctx.pure_entries.iter().enumerate() {
        let module = &ctx.parsed[caller.module_id.0];
        let span = caller.fn_ast.span();
        for (callee_idx, callee) in ctx.pure_entries.iter().enumerate() {
            if callee_idx == caller_idx || callee.module_id != caller.module_id {
                continue;
            }
            if callee
                .symbol_id
                .is_some_and(|sym| symbol_referenced_in_span(&module.semantic, sym, span))
            {
                deps[caller_idx].push(callee_idx);
            }
        }
        for imp in &module.value_imports {
            if imp
                .symbol_id
                .is_some_and(|sym| symbol_referenced_in_span(&module.semantic, sym, span))
                && let Some(callee_id) = resolve_symbol(
                    ctx.parsed,
                    caller.module_id,
                    &imp.manifest.local,
                    |mod_id, sym| ctx.pure_index.get(&(mod_id, sym.to_owned())).copied(),
                    |_| None,
                )
            {
                let callee_idx = callee_id.0 as usize;
                if callee_idx != caller_idx && !deps[caller_idx].contains(&callee_idx) {
                    deps[caller_idx].push(callee_idx);
                }
            }
        }
    }

    let mut state = vec![0u8; n];
    let mut order = Vec::with_capacity(n);
    for idx in 0..n {
        visit_pure_fn_dep(idx, &deps, &mut state, &mut order);
    }
    order
}

fn visit_pure_fn_dep(idx: usize, deps: &[Vec<usize>], state: &mut [u8], order: &mut Vec<usize>) {
    if state[idx] != 0 {
        return;
    }
    state[idx] = 1;
    for &dep in &deps[idx] {
        visit_pure_fn_dep(dep, deps, state, order);
    }
    state[idx] = 2;
    order.push(idx);
}

#[derive(Clone, Default)]
struct ReachableInfo {
    task_ids: Vec<u32>,
    files: BTreeSet<String>,
    events: BTreeSet<String>,
    chunks: BTreeSet<String>,
    mount_chunks: BTreeSet<String>,
    stylesheets: BTreeSet<String>,
}

fn get_or_collect_reachable<'a>(
    root: u32,
    cache: &'a mut HashMap<u32, ReachableInfo>,
    components: &[IrComponent],
    comp_files: &[String],
    comp_css: &[Vec<String>],
) -> &'a ReachableInfo {
    cache
        .entry(root)
        .or_insert_with(|| collect_reachable_info(&[root], components, comp_files, comp_css))
}

fn collect_reachable_info(
    roots: &[u32],
    components: &[IrComponent],
    comp_files: &[String],
    comp_css: &[Vec<String>],
) -> ReachableInfo {
    let mut visited: HashSet<u32> = HashSet::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    for &root in roots {
        if visited.insert(root) {
            queue.push_back(root);
        }
    }

    let mut info = ReachableInfo::default();
    let mut seen_tasks: HashSet<u32> = HashSet::new();

    while let Some(comp_idx) = queue.pop_front() {
        if let Some(file) = comp_files.get(comp_idx as usize) {
            info.files.insert(file.clone());
        }
        if let Some(css_list) = comp_css.get(comp_idx as usize) {
            for css in css_list {
                info.stylesheets.insert(css.clone());
            }
        }
        let Some(comp) = components.get(comp_idx as usize) else {
            continue;
        };
        walk_instrs_for_reachability(
            &comp.body,
            &mut visited,
            &mut queue,
            &mut seen_tasks,
            &mut info,
        );
    }

    info
}

fn chunk_id_from_sym(sym: &str) -> Option<&str> {
    let id = sym.split('#').next().unwrap_or(sym);
    (!id.is_empty()).then_some(id)
}

fn split_chunk_sym(sym: &str) -> Option<(&str, &str)> {
    let (cid, symbol) = sym.split_once('#')?;
    (!cid.is_empty() && !symbol.is_empty()).then_some((cid, symbol))
}

fn collect_referenced_chunk_ids(instrs: &[SsrInstr], out: &mut HashSet<String>) {
    for instr in instrs {
        match instr {
            SsrInstr::WriteActionAttr { chunk_sym, .. }
            | SsrInstr::WriteIslandAttr { chunk_sym, .. } => {
                if let Some(cid) = chunk_id_from_sym(chunk_sym) {
                    out.insert(cid.to_owned());
                }
            }
            SsrInstr::WriteMountAttr { mount_syms, .. } => {
                for sym in mount_syms {
                    if let Some(cid) = chunk_id_from_sym(sym) {
                        out.insert(cid.to_owned());
                    }
                }
            }
            SsrInstr::RegisterComputed { fn_sym, .. } => {
                if let Some(cid) = chunk_id_from_sym(fn_sym) {
                    out.insert(cid.to_owned());
                }
            }
            SsrInstr::BindDom {
                target: IrBindTarget::StructuralBlock { block_sym, .. },
                ..
            }
            | SsrInstr::BindPropDom {
                target: IrBindTarget::StructuralBlock { block_sym, .. },
                ..
            } => {
                if let Some(cid) = chunk_id_from_sym(block_sym) {
                    out.insert(cid.to_owned());
                }
            }
            SsrInstr::RenderChild { handler_props, .. } => {
                for h in handler_props {
                    if let Some(cid) = chunk_id_from_sym(&h.chunk_sym) {
                        out.insert(cid.to_owned());
                    }
                }
            }
            _ => {}
        }
        instr.visit_children(|child| collect_referenced_chunk_ids(child, out));
    }
}

fn walk_instrs_for_reachability(
    instrs: &[SsrInstr],
    visited: &mut HashSet<u32>,
    queue: &mut VecDeque<u32>,
    seen_tasks: &mut HashSet<u32>,
    info: &mut ReachableInfo,
) {
    for instr in instrs {
        match instr {
            SsrInstr::RenderAsyncBoundary { task_id, .. } if seen_tasks.insert(*task_id) => {
                info.task_ids.push(*task_id);
            }
            SsrInstr::RenderChild {
                component_idx,
                handler_props,
                ..
            } => {
                for h in handler_props {
                    if let Some(cid) = chunk_id_from_sym(&h.chunk_sym) {
                        info.chunks.insert(cid.to_owned());
                    }
                }
                if visited.insert(*component_idx) {
                    queue.push_back(*component_idx);
                }
            }
            SsrInstr::WriteActionAttr {
                event, chunk_sym, ..
            } => {
                info.events.insert(event.clone());
                if let Some(cid) = chunk_id_from_sym(chunk_sym) {
                    info.chunks.insert(cid.to_owned());
                }
            }
            SsrInstr::WriteForwardedActionAttr { event, .. } => {
                info.events.insert(event.clone());
            }
            SsrInstr::WriteMountAttr {
                mount_syms,
                trigger,
                ..
            } => {
                for sym in mount_syms {
                    if let Some(cid) = chunk_id_from_sym(sym) {
                        info.chunks.insert(cid.to_owned());
                        if trigger.is_none() {
                            info.mount_chunks.insert(cid.to_owned());
                        }
                    }
                }
            }
            SsrInstr::WriteIslandAttr { chunk_sym, .. } => {
                if let Some(cid) = chunk_id_from_sym(chunk_sym) {
                    info.chunks.insert(cid.to_owned());
                }
            }
            SsrInstr::RegisterComputed { fn_sym, .. } => {
                if let Some(cid) = chunk_id_from_sym(fn_sym) {
                    info.chunks.insert(cid.to_owned());
                }
            }
            SsrInstr::BindDom {
                target: IrBindTarget::StructuralBlock { block_sym, .. },
                ..
            }
            | SsrInstr::BindPropDom {
                target: IrBindTarget::StructuralBlock { block_sym, .. },
                ..
            } => {
                if let Some(cid) = chunk_id_from_sym(block_sym) {
                    info.chunks.insert(cid.to_owned());
                }
            }
            _ => {}
        }
        instr.visit_children(&mut |block| {
            walk_instrs_for_reachability(block, visited, queue, seen_tasks, info);
        });
    }
}

fn collect_client_decoded_schemas(
    ir: &SsrIrModule,
    entries: &[ClientChunkEntry],
) -> (HashSet<u16>, HashSet<u16>) {
    let mut queue: VecDeque<IrType> = VecDeque::new();

    for rpc in &ir.rpcs {
        for &(_, ty) in &rpc.params {
            queue.push_back(ty);
        }
        queue.push_back(rpc.ret_ty);
    }

    let needed_chunks: HashMap<(&str, &str), &[u16]> = entries
        .iter()
        .filter(|e| e.needs_schemas)
        .map(|e| {
            (
                (e.chunk_id.as_str(), e.symbol.as_str()),
                e.captured_signals.as_slice(),
            )
        })
        .collect();
    if !needed_chunks.is_empty() {
        for comp in &ir.components {
            let mut captured_sigs = HashSet::new();
            collect_referenced_chunk_signals(&comp.body, &needed_chunks, &mut captured_sigs);
            if !captured_sigs.is_empty() {
                expand_transitive_computed_signals(&comp.body, &mut captured_sigs);
                collect_component_signal_types(&comp.body, &captured_sigs, &mut queue);
            }
        }
    }

    let reachable = ir.collect_reachable_types(queue, std::iter::empty());
    (reachable.structs, reachable.enums)
}

fn collect_referenced_chunk_signals(
    instrs: &[SsrInstr],
    needed: &HashMap<(&str, &str), &[u16]>,
    out: &mut HashSet<u32>,
) {
    for instr in instrs {
        match instr {
            SsrInstr::WriteActionAttr { chunk_sym, .. }
            | SsrInstr::WriteIslandAttr { chunk_sym, .. } => {
                if let Some(key) = split_chunk_sym(chunk_sym)
                    && let Some(&sigs) = needed.get(&key)
                {
                    out.extend(sigs.iter().map(|&s| u32::from(s)));
                }
            }
            SsrInstr::WriteMountAttr { mount_syms, .. } => {
                for sym in mount_syms {
                    if let Some(key) = split_chunk_sym(sym)
                        && let Some(&sigs) = needed.get(&key)
                    {
                        out.extend(sigs.iter().map(|&s| u32::from(s)));
                    }
                }
            }
            SsrInstr::RegisterComputed { fn_sym, .. } => {
                if let Some(key) = split_chunk_sym(fn_sym)
                    && let Some(&sigs) = needed.get(&key)
                {
                    out.extend(sigs.iter().map(|&s| u32::from(s)));
                }
            }
            SsrInstr::BindDom {
                target: IrBindTarget::StructuralBlock { block_sym, .. },
                ..
            }
            | SsrInstr::BindPropDom {
                target: IrBindTarget::StructuralBlock { block_sym, .. },
                ..
            } => {
                if let Some(key) = split_chunk_sym(block_sym)
                    && let Some(&sigs) = needed.get(&key)
                {
                    out.extend(sigs.iter().map(|&s| u32::from(s)));
                }
            }
            SsrInstr::RenderChild { handler_props, .. } => {
                for h in handler_props {
                    if let Some(key) = split_chunk_sym(&h.chunk_sym)
                        && let Some(&sigs) = needed.get(&key)
                    {
                        out.extend(sigs.iter().map(|&s| u32::from(s)));
                    }
                }
            }
            _ => {}
        }
        instr.visit_children(|child| {
            collect_referenced_chunk_signals(child, needed, out);
        });
    }
}

fn expand_transitive_computed_signals(instrs: &[SsrInstr], captured_sigs: &mut HashSet<u32>) {
    let mut comp_deps: Vec<(u32, Vec<u32>)> = Vec::new();
    collect_computed_signal_edges(instrs, &mut comp_deps);
    loop {
        let mut added = false;
        for (target, deps) in &comp_deps {
            if captured_sigs.contains(target) {
                for &dep in deps {
                    if captured_sigs.insert(dep) {
                        added = true;
                    }
                }
            }
        }
        if !added {
            break;
        }
    }
}

fn collect_computed_signal_edges(instrs: &[SsrInstr], out: &mut Vec<(u32, Vec<u32>)>) {
    for instr in instrs {
        if let SsrInstr::RegisterComputed {
            target_sig, deps, ..
        } = instr
        {
            out.push((target_sig.0, deps.iter().map(|d| d.0).collect()));
        }
        instr.visit_children(|child| collect_computed_signal_edges(child, out));
    }
}

fn collect_component_signal_types(
    instrs: &[SsrInstr],
    captured_sigs: &HashSet<u32>,
    queue: &mut VecDeque<IrType>,
) {
    for instr in instrs {
        if let SsrInstr::AllocSignal { dst, ty, .. } = instr
            && captured_sigs.contains(&dst.0)
        {
            queue.push_back(*ty);
        }
        instr.visit_children(|child| collect_component_signal_types(child, captured_sigs, queue));
    }
}

fn is_root_layout(rel_file: &str) -> bool {
    !rel_file.contains('/') && !rel_file.contains('\\')
}

fn collect_global_stylesheets(graph: &LoadedGraph<'_>, parsed: &[ParsedModule<'_>]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(discovered) = &graph.routes
        && !discovered.routes.is_empty()
    {
        for layout in discovered
            .layouts
            .iter()
            .filter(|l| is_root_layout(&l.rel_file))
        {
            if let Some(mod_id) = module_id_for_path(graph, layout.abs_file.as_path()) {
                for css in &parsed[mod_id.0].css_imports {
                    if seen.insert(css.clone()) {
                        out.push(css.clone());
                    }
                }
            }
        }
        return out;
    }
    for module in parsed {
        for css in &module.css_imports {
            if seen.insert(css.clone()) {
                out.push(css.clone());
            }
        }
    }
    out
}

fn module_id_for_path(graph: &LoadedGraph<'_>, abs_file: &Path) -> Option<ModuleId> {
    if let Some(&id) = graph.path_to_module.get(abs_file) {
        return Some(id);
    }
    let canonical = std::fs::canonicalize(abs_file).ok()?;
    graph.path_to_module.get(&canonical).copied()
}

fn resolve_module_component(ctx: &LowerGraphCtx<'_>, mod_id: ModuleId) -> Option<u32> {
    ctx.default_comp_index.get(&mod_id).copied().or_else(|| {
        ctx.components
            .iter()
            .find(|c| c.module_id == mod_id)
            .map(|c| c.component_idx)
    })
}

fn compute_module_id(modules: &[ModuleSource<'_>]) -> u32 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"KLVA-MOD-V1\0");
    for m in modules {
        hasher.update(m.display_path.as_bytes());
        hasher.update(b"\0");
    }
    let bytes = hasher.finalize();
    let b = bytes.as_bytes();
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn detect_project_stylesheet(
    graph: &LoadedGraph<'_>,
    parsed: &[ParsedModule<'_>],
) -> Option<String> {
    if let Some(discovered) = &graph.routes
        && !discovered.routes.is_empty()
    {
        for layout in discovered
            .layouts
            .iter()
            .filter(|l| is_root_layout(&l.rel_file))
        {
            if let Some(mod_id) = module_id_for_path(graph, layout.abs_file.as_path())
                && let Some(css) = parsed[mod_id.0].css_imports.first()
            {
                return Some(css.clone());
            }
        }
        return None;
    }
    for module in parsed {
        if let Some(css) = module.css_imports.first() {
            return Some(css.clone());
        }
    }
    None
}

fn compose_title_str(child: &str, parent: &str) -> String {
    match (child.is_empty(), parent.is_empty()) {
        (false, false) => {
            if parent.contains("%title%") {
                parent.replace("%title%", child)
            } else {
                child.to_owned()
            }
        }
        (true, false) => {
            if parent.contains("%title%") {
                String::new()
            } else {
                parent.to_owned()
            }
        }
        (false, true) => child.to_owned(),
        (true, true) => String::new(),
    }
}

fn merge_static_head_fields(
    child: &IrStaticHead,
    parent: &IrStaticHead,
    title: String,
) -> IrStaticHead {
    let description = child
        .description
        .clone()
        .or_else(|| parent.description.clone());
    let canonical = child.canonical.clone().or_else(|| parent.canonical.clone());

    let mut meta = Vec::with_capacity(parent.meta.len() + child.meta.len());
    for (name, content) in &parent.meta {
        if !child.meta.iter().any(|(n, _)| n == name) {
            meta.push((name.clone(), content.clone()));
        }
    }
    meta.extend(child.meta.iter().cloned());

    let mut meta_properties =
        Vec::with_capacity(parent.meta_properties.len() + child.meta_properties.len());
    for (prop, content) in &parent.meta_properties {
        if !child.meta_properties.iter().any(|(p, _)| p == prop) {
            meta_properties.push((prop.clone(), content.clone()));
        }
    }
    meta_properties.extend(child.meta_properties.iter().cloned());

    IrStaticHead {
        title,
        description,
        canonical,
        meta,
        meta_properties,
    }
}

fn merge_static_head(child: &IrStaticHead, parent: &IrStaticHead) -> IrStaticHead {
    let title = compose_title_str(&child.title, &parent.title);
    merge_static_head_fields(child, parent, title)
}

fn merge_dynamic_layout_head(child: &IrStaticHead, parent: &IrStaticHead) -> IrStaticHead {
    let title = if child.title.is_empty() {
        parent.title.clone()
    } else {
        compose_title_str(&child.title, &parent.title)
    };
    merge_static_head_fields(child, parent, title)
}

fn static_head_from_mode(mode: &IrHeadMode) -> Option<IrStaticHead> {
    match mode {
        IrHeadMode::Static {
            title,
            description,
            canonical,
            meta,
            meta_properties,
        } => Some(IrStaticHead {
            title: title.clone(),
            description: description.clone(),
            canonical: canonical.clone(),
            meta: meta.clone(),
            meta_properties: meta_properties.clone(),
        }),
        IrHeadMode::None | IrHeadMode::Dynamic => None,
    }
}

fn resolve_route_head(
    page_head: Option<&IrHeadMode>,
    layout_mod_ids: &[ModuleId],
    route_heads: &HashMap<ModuleId, IrHeadMode>,
) -> (IrHeadMode, Option<IrStaticHead>) {
    match page_head {
        Some(IrHeadMode::Dynamic) => {
            let mut merged: Option<IrStaticHead> = None;
            for l_mod_id in layout_mod_ids.iter().rev() {
                if let Some(parent) = route_heads.get(l_mod_id).and_then(static_head_from_mode) {
                    merged = Some(match merged {
                        None => parent,
                        Some(child) => merge_dynamic_layout_head(&child, &parent),
                    });
                }
            }
            (IrHeadMode::Dynamic, merged.filter(|h| !h.is_empty()))
        }
        None | Some(IrHeadMode::None | IrHeadMode::Static { .. }) => {
            let mut merged = page_head
                .and_then(static_head_from_mode)
                .unwrap_or_default();
            for l_mod_id in layout_mod_ids.iter().rev() {
                if let Some(parent) = route_heads.get(l_mod_id).and_then(static_head_from_mode) {
                    merged = merge_static_head(&merged, &parent);
                }
            }
            let head = if merged.is_empty() {
                IrHeadMode::None
            } else {
                IrHeadMode::Static {
                    title: merged.title,
                    description: merged.description,
                    canonical: merged.canonical,
                    meta: merged.meta,
                    meta_properties: merged.meta_properties,
                }
            };
            (head, None)
        }
    }
}

fn extract_route_metadata(
    module: &ParsedModule<'_>,
    route_heads: &mut HashMap<ModuleId, IrHeadMode>,
    route_flush: &mut HashMap<ModuleId, IrFlushPolicy>,
    route_caches: &mut HashMap<ModuleId, IrRouteCache>,
) {
    let mut head_mode = IrHeadMode::None;
    let mut meta_static: Option<StaticMetaInfo> = None;
    let mut saw_head = false;
    let mut explicit_cache: Option<IrRouteCache> = None;
    let mut meta_cache: Option<IrRouteCache> = None;
    let mut stale_time_ms: Option<u64> = None;

    for stmt in &module.program.body {
        let Statement::ExportDeclaration(export) = stmt else {
            continue;
        };
        match &export.declaration {
            Declaration::FunctionDeclaration(func) => {
                if func
                    .id
                    .as_ref()
                    .is_some_and(|id| id.name.as_str() == "head")
                {
                    head_mode = IrHeadMode::Dynamic;
                    saw_head = true;
                }
            }
            Declaration::VariableDeclaration(var_decl) => {
                for d in &var_decl.declarations {
                    let BindingPattern::BindingIdentifier(id) = &d.id else {
                        continue;
                    };
                    let Some(init) = &d.init else {
                        continue;
                    };
                    match id.name.as_str() {
                        "head" => {
                            saw_head = true;
                            classify_head_export(init, &mut head_mode);
                        }
                        "meta" => {
                            if let Some(static_meta) = extract_static_meta(init) {
                                meta_static = Some(static_meta);
                            }
                            if let Some(mc) = extract_meta_cache(init) {
                                meta_cache = Some(mc);
                            }
                        }
                        "dynamicHead" => {
                            if matches!(
                                unwrap_ts_wrappers(init),
                                Expression::BooleanLiteral(b) if b.value
                            ) {
                                head_mode = IrHeadMode::Dynamic;
                                saw_head = true;
                            }
                        }
                        "flushPolicy" => {
                            if let Some(policy) = extract_flush_policy(init) {
                                route_flush.insert(module.id, policy);
                            }
                        }
                        "cache" => {
                            if let Some(parsed_cache) = extract_route_cache(init) {
                                explicit_cache = Some(parsed_cache);
                            }
                        }
                        "staleTime" => {
                            if let Some(ms) = extract_static_u64_expr(init) {
                                stale_time_ms = Some(ms);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    let mut resolved_cache = explicit_cache.or(meta_cache).unwrap_or_default();
    if resolved_cache.client_ttl.is_none()
        && let Some(ms) = stale_time_ms
    {
        resolved_cache.client_ttl = Some(ms_to_ttl_secs(ms));
    }
    if !resolved_cache.is_empty() {
        route_caches.insert(module.id, resolved_cache);
    }

    if saw_head {
        if let IrHeadMode::Static {
            title,
            description,
            canonical,
            meta,
            meta_properties,
        } = &head_mode
            && let Some(meta_info) = meta_static
        {
            head_mode = IrHeadMode::Static {
                title: if title.is_empty() {
                    meta_info.title.unwrap_or_default()
                } else {
                    title.clone()
                },
                description: description.clone().or(meta_info.description),
                canonical: canonical.clone().or(meta_info.canonical),
                meta: meta.clone(),
                meta_properties: meta_properties.clone(),
            };
        }
        route_heads.insert(module.id, head_mode);
    } else if let Some(meta_info) = meta_static {
        route_heads.insert(
            module.id,
            IrHeadMode::Static {
                title: meta_info.title.unwrap_or_default(),
                description: meta_info.description,
                canonical: meta_info.canonical,
                meta: Vec::new(),
                meta_properties: Vec::new(),
            },
        );
    }
}

struct StaticMetaInfo {
    title: Option<String>,
    description: Option<String>,
    canonical: Option<String>,
}

fn find_object_prop<'a>(obj: &'a ObjectExpression<'a>, target: &str) -> Option<&'a Expression<'a>> {
    for prop in &obj.properties {
        if let ObjectPropertyKind::ObjectProperty(p) = prop
            && property_key_name(&p.key).as_deref() == Some(target)
        {
            return Some(&p.value);
        }
    }
    None
}

fn extract_static_string_expr(expr: &Expression<'_>) -> Option<String> {
    if let Expression::StringLiteral(lit) = unwrap_ts_wrappers(expr)
        && let Some(val) = lit.value.as_str()
    {
        return Some(val.to_owned());
    }
    None
}

fn extract_static_meta(expr: &Expression<'_>) -> Option<StaticMetaInfo> {
    let Expression::ObjectExpression(obj) = unwrap_ts_wrappers(expr) else {
        return None;
    };
    let title = find_object_prop(obj, "title").and_then(extract_static_string_expr);
    let description = find_object_prop(obj, "description").and_then(extract_static_string_expr);
    let canonical = find_object_prop(obj, "canonical").and_then(extract_static_string_expr);
    if title.is_none() && description.is_none() && canonical.is_none() {
        return None;
    }
    Some(StaticMetaInfo {
        title,
        description,
        canonical,
    })
}

type StaticMetaPairs = (Vec<(String, String)>, Vec<(String, String)>);

fn extract_static_meta_array(expr: &Expression<'_>) -> Option<StaticMetaPairs> {
    let Expression::ArrayExpression(arr) = unwrap_ts_wrappers(expr) else {
        return None;
    };
    let mut meta = Vec::new();
    let mut meta_properties = Vec::new();
    for elem in &arr.elements {
        let elem_expr = elem.as_expression()?;
        let Expression::ObjectExpression(obj) = unwrap_ts_wrappers(elem_expr) else {
            return None;
        };
        let content = find_object_prop(obj, "content").and_then(extract_static_string_expr)?;
        if let Some(name) = find_object_prop(obj, "name").and_then(extract_static_string_expr) {
            meta.push((name, content));
        } else {
            let prop = find_object_prop(obj, "property").and_then(extract_static_string_expr)?;
            meta_properties.push((prop, content));
        }
    }
    Some((meta, meta_properties))
}

fn classify_head_export(expr: &Expression<'_>, mode: &mut IrHeadMode) {
    match unwrap_ts_wrappers(expr) {
        Expression::ObjectExpression(obj) => {
            let desc_expr = find_object_prop(obj, "description");
            let desc_static = desc_expr.and_then(extract_static_string_expr);
            if desc_expr.is_some() && desc_static.is_none() {
                *mode = IrHeadMode::Dynamic;
                return;
            }
            let canon_expr = find_object_prop(obj, "canonical");
            let canon_static = canon_expr.and_then(extract_static_string_expr);
            if canon_expr.is_some() && canon_static.is_none() {
                *mode = IrHeadMode::Dynamic;
                return;
            }
            let meta_expr = find_object_prop(obj, "meta");
            let (meta_static, meta_props_static) = if let Some(expr) = meta_expr {
                let Some(parsed) = extract_static_meta_array(expr) else {
                    *mode = IrHeadMode::Dynamic;
                    return;
                };
                parsed
            } else {
                (Vec::new(), Vec::new())
            };
            let title_expr = find_object_prop(obj, "title");
            let title_static = title_expr.and_then(extract_static_string_expr);
            if title_expr.is_some() && title_static.is_none() {
                *mode = IrHeadMode::Dynamic;
                return;
            }
            if (title_static.is_some()
                || desc_static.is_some()
                || canon_static.is_some()
                || !meta_static.is_empty()
                || !meta_props_static.is_empty())
                && *mode != IrHeadMode::Dynamic
            {
                *mode = IrHeadMode::Static {
                    title: title_static.unwrap_or_default(),
                    description: desc_static,
                    canonical: canon_static,
                    meta: meta_static,
                    meta_properties: meta_props_static,
                };
            }
        }
        Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) => {
            *mode = IrHeadMode::Dynamic;
        }
        Expression::StringLiteral(lit) if lit.value.as_str() == Some("dynamic") => {
            *mode = IrHeadMode::Dynamic;
        }
        _ => {}
    }
}

fn extract_flush_policy(expr: &Expression<'_>) -> Option<IrFlushPolicy> {
    match unwrap_parens(expr) {
        Expression::StringLiteral(s) => match s.value.as_str() {
            Some("immediate_head" | "ImmediateHead") => Some(IrFlushPolicy::ImmediateHead),
            Some("after_guard" | "AfterGuard") => Some(IrFlushPolicy::AfterGuard),
            _ => None,
        },
        Expression::StaticMemberExpression(m) => match m.property.name.as_str() {
            "ImmediateHead" => Some(IrFlushPolicy::ImmediateHead),
            "AfterGuard" => Some(IrFlushPolicy::AfterGuard),
            _ => None,
        },
        Expression::TSAsExpression(ts_as) => extract_flush_policy(&ts_as.expression),
        _ => None,
    }
}

fn extract_static_u64_expr(expr: &Expression<'_>) -> Option<u64> {
    match unwrap_ts_wrappers(expr) {
        Expression::NumericLiteral(n) if n.value.is_finite() && n.value >= 0.0 => {
            Some(n.value.trunc() as u64)
        }
        _ => None,
    }
}

fn extract_static_u32_expr(expr: &Expression<'_>) -> Option<u32> {
    let val = extract_static_u64_expr(expr)?;
    Some(u32::try_from(val).unwrap_or(u32::MAX))
}

fn ms_to_ttl_secs(ms: u64) -> u32 {
    if ms == 0 {
        return 0;
    }
    let secs = ms.div_ceil(1000);
    u32::try_from(secs).unwrap_or(u32::MAX)
}

fn extract_cache_scope(expr: &Expression<'_>) -> Option<IrCacheScope> {
    match extract_static_string_expr(expr).as_deref() {
        Some("public") => Some(IrCacheScope::Public),
        Some("private") => Some(IrCacheScope::Private),
        Some("no-store" | "no_store" | "noStore") => Some(IrCacheScope::NoStore),
        _ => None,
    }
}

fn extract_cache_from_obj(expr: &Expression<'_>, allow_meta_aliases: bool) -> Option<IrRouteCache> {
    let Expression::ObjectExpression(obj) = unwrap_ts_wrappers(expr) else {
        return None;
    };
    let client_ttl = find_object_prop(obj, "clientTtl")
        .and_then(extract_static_u32_expr)
        .or_else(|| {
            allow_meta_aliases
                .then(|| {
                    find_object_prop(obj, "staleTime")
                        .and_then(extract_static_u64_expr)
                        .map(ms_to_ttl_secs)
                })
                .flatten()
        });
    let scope = if allow_meta_aliases {
        find_object_prop(obj, "cacheScope").or_else(|| find_object_prop(obj, "scope"))
    } else {
        find_object_prop(obj, "scope")
    }
    .and_then(extract_cache_scope);
    let cache = IrRouteCache {
        max_age: find_object_prop(obj, "maxAge").and_then(extract_static_u32_expr),
        s_max_age: find_object_prop(obj, "sMaxAge").and_then(extract_static_u32_expr),
        stale_while_revalidate: find_object_prop(obj, "staleWhileRevalidate")
            .and_then(extract_static_u32_expr),
        client_ttl,
        scope,
    };
    (!cache.is_empty()).then_some(cache)
}

fn extract_route_cache(expr: &Expression<'_>) -> Option<IrRouteCache> {
    extract_cache_from_obj(expr, false)
}

fn extract_meta_cache(expr: &Expression<'_>) -> Option<IrRouteCache> {
    extract_cache_from_obj(expr, true)
}

pub(super) fn extract_fn_return_expr<'a>(expr: &'a Expression<'a>) -> Option<&'a Expression<'a>> {
    match unwrap_parens(expr) {
        Expression::ArrowFunctionExpression(arrow) => match &arrow.body {
            ArrowFunctionBody::FunctionBody(body) => body.statements.iter().find_map(|s| match s {
                Statement::ReturnStatement(ret) => ret.argument.as_ref(),
                _ => None,
            }),
            _ => arrow.body.as_expression(),
        },
        Expression::FunctionExpression(func) => func.body.as_ref().and_then(|b| {
            b.statements.iter().find_map(|s| match s {
                Statement::ReturnStatement(ret) => ret.argument.as_ref(),
                _ => None,
            })
        }),
        _ => None,
    }
}

pub(super) fn unwrap_parens<'a>(mut expr: &'a Expression<'a>) -> &'a Expression<'a> {
    while let Expression::ParenthesizedExpression(p) = expr {
        expr = &p.expression;
    }
    expr
}

pub(super) fn unwrap_ts_wrappers<'a>(mut expr: &'a Expression<'a>) -> &'a Expression<'a> {
    loop {
        match expr {
            Expression::ParenthesizedExpression(p) => expr = &p.expression,
            Expression::TSAsExpression(a) => expr = &a.expression,
            Expression::TSSatisfiesExpression(s) => expr = &s.expression,
            Expression::TSNonNullExpression(n) => expr = &n.expression,
            _ => return expr,
        }
    }
}

pub(super) fn is_type_assignable(from: IrType, to: IrType) -> bool {
    from == to || (from.is_numeric() && to.is_numeric())
}

pub(super) fn coalesce_str_parts(parts: Vec<IrExpr>) -> Vec<IrExpr> {
    let mut out: Vec<IrExpr> = Vec::with_capacity(parts.len());
    for part in parts {
        match part {
            IrExpr::ConstStr(s) => {
                if s.is_empty() && !out.is_empty() {
                    continue;
                }
                if let Some(IrExpr::ConstStr(prev)) = out.last_mut() {
                    prev.push_str(&s);
                } else {
                    out.push(IrExpr::ConstStr(s));
                }
            }
            other => out.push(other),
        }
    }
    out
}

pub(super) fn is_expr_async(expr: &Expression<'_>) -> bool {
    match unwrap_parens(expr) {
        Expression::ArrowFunctionExpression(a) => a.r#async,
        Expression::FunctionExpression(f) => f.r#async,
        _ => false,
    }
}

pub(super) fn is_zero_literal(expr: &Expression<'_>) -> bool {
    matches!(unwrap_parens(expr), Expression::NumericLiteral(n) if n.value == 0.0)
}

pub(super) fn is_nullish_literal(expr: &Expression<'_>) -> bool {
    matches!(unwrap_parens(expr), Expression::NullLiteral(_))
        || matches!(unwrap_parens(expr), Expression::Identifier(id) if id.name.as_str() == "undefined")
}

pub(super) fn promote_to_f64(expr: IrExpr, ty: IrType) -> IrExpr {
    if ty == IrType::F64 {
        return expr;
    }
    match expr {
        IrExpr::ConstI32(v) => IrExpr::ConstF64(f64::from(v)),
        IrExpr::ConstI64(v) => IrExpr::ConstF64(v as f64),
        other => IrExpr::Cast {
            expr: Box::new(other),
            target_ty: IrType::F64,
        },
    }
}

fn f64_fits_i32(v: f64) -> bool {
    v.is_finite() && v.fract() == 0.0 && v >= f64::from(i32::MIN) && v <= f64::from(i32::MAX)
}

fn f64_fits_i64(v: f64) -> bool {
    v.is_finite() && v.fract() == 0.0 && v >= (i64::MIN as f64) && v < (i64::MAX as f64)
}

pub(super) fn coerce_expr_to_type(expr: IrExpr, from: IrType, to: IrType) -> IrExpr {
    if from == to {
        return expr;
    }
    match (expr, to) {
        (IrExpr::ConstF64(v), IrType::I32) if f64_fits_i32(v) => IrExpr::ConstI32(v as i32),
        (IrExpr::ConstF64(v), IrType::I64) if f64_fits_i64(v) => IrExpr::ConstI64(v as i64),
        (IrExpr::ConstI32(v), IrType::F64) => IrExpr::ConstF64(f64::from(v)),
        (other, target_ty) if from.is_numeric() && target_ty.is_numeric() => IrExpr::Cast {
            expr: Box::new(other),
            target_ty,
        },
        (other, _) => other,
    }
}

pub(super) fn align_numeric_pair(
    lhs: IrExpr,
    lhs_ty: IrType,
    rhs: IrExpr,
    rhs_ty: IrType,
) -> (IrExpr, IrExpr, IrType) {
    if lhs_ty == rhs_ty {
        return (lhs, rhs, lhs_ty);
    }
    if let IrExpr::ConstF64(v) = rhs
        && ((lhs_ty == IrType::I32 && f64_fits_i32(v))
            || (lhs_ty == IrType::I64 && f64_fits_i64(v)))
    {
        return (lhs, coerce_expr_to_type(rhs, rhs_ty, lhs_ty), lhs_ty);
    }
    if let IrExpr::ConstF64(v) = lhs
        && ((rhs_ty == IrType::I32 && f64_fits_i32(v))
            || (rhs_ty == IrType::I64 && f64_fits_i64(v)))
    {
        return (coerce_expr_to_type(lhs, lhs_ty, rhs_ty), rhs, rhs_ty);
    }
    if lhs_ty == IrType::F64 || rhs_ty == IrType::F64 {
        return (
            promote_to_f64(lhs, lhs_ty),
            promote_to_f64(rhs, rhs_ty),
            IrType::F64,
        );
    }
    if lhs_ty == IrType::I64 || rhs_ty == IrType::I64 {
        return (
            coerce_expr_to_type(lhs, lhs_ty, IrType::I64),
            coerce_expr_to_type(rhs, rhs_ty, IrType::I64),
            IrType::I64,
        );
    }
    (lhs, rhs, lhs_ty)
}

fn sanitize_slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            if out.len() >= 8 {
                break;
            }
        }
    }
    if out.is_empty() {
        "comp".to_owned()
    } else {
        out
    }
}
