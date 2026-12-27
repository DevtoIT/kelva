use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use kelvac_ir::ManifestImport;
use oxc_allocator::Allocator;
use oxc_ast::ast::{
    BindingPattern, Declaration, ExportDefaultDeclarationKind, ImportDeclarationSpecifier,
    ImportOrExportKind, ModuleExportName, Program, Statement,
};
use oxc_parser::Parser;
use oxc_resolver::{
    ResolveOptions, Resolver, TsconfigDiscovery, TsconfigOptions, TsconfigReferences,
};
use oxc_semantic::{Semantic, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, SourceType, Span};

use crate::diag::{FrontendDiagnostic, LineIndex};
use crate::routes::{DiscoveredRoutes, discover_routes, to_posix_path};
use crate::schema::{pascal_case, unwrap_export_decl};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ModuleId(pub(crate) usize);

#[derive(Debug, Clone)]
pub(crate) struct ModuleSource<'a> {
    pub(crate) id: ModuleId,
    pub(crate) path: PathBuf,
    pub(crate) display_path: String,
    pub(crate) source: &'a str,
    pub(crate) raw_source: Option<&'a str>,
    pub(crate) raw_line_index: Option<LineIndex>,
    pub(crate) mdx_line_map: Option<Vec<u32>>,
    pub(crate) is_rpc: bool,
    pub(crate) line_index: LineIndex,
    pub(crate) imports: HashMap<String, ModuleId>,
    pub(crate) css_imports: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct LoadedGraph<'a> {
    pub(crate) modules: Vec<ModuleSource<'a>>,
    pub(crate) path_to_module: HashMap<PathBuf, ModuleId>,
    pub(crate) routes: Option<DiscoveredRoutes>,
}

#[derive(Debug, Clone)]
pub(crate) enum ImportedBinding {
    Named(String),
    Default,
    Namespace,
}

#[derive(Debug, Clone)]
pub(crate) enum Reexport {
    Named {
        source: ModuleId,
        imported: String,
        exported: String,
    },
    All {
        source: ModuleId,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct ValueImportInfo {
    pub(crate) symbol_id: Option<SymbolId>,
    pub(crate) manifest: ManifestImport,
}

pub(crate) struct ParsedModule<'a> {
    pub(crate) id: ModuleId,
    pub(crate) program: &'a Program<'a>,
    pub(crate) semantic: Semantic<'a>,
    pub(crate) kelva_imports: HashMap<String, String>,
    pub(crate) local_imports: HashMap<String, (ModuleId, ImportedBinding)>,
    pub(crate) local_decls: HashSet<String>,
    pub(crate) value_imports: Vec<ValueImportInfo>,
    pub(crate) reexports: Vec<Reexport>,
    pub(crate) css_imports: Vec<String>,
}

impl ParsedModule<'_> {
    pub(crate) fn kelva_symbol<'s>(&'s self, local_name: &'s str) -> Option<&'s str> {
        if let Some(canonical) = self.kelva_imports.get(local_name) {
            return Some(canonical.as_str());
        }
        if self.local_imports.contains_key(local_name) || self.local_decls.contains(local_name) {
            return None;
        }
        if is_builtin_kelva_symbol(local_name) {
            return Some(local_name);
        }
        None
    }
}

fn is_builtin_kelva_symbol(name: &str) -> bool {
    matches!(
        name,
        "signal"
            | "store"
            | "computed"
            | "ref"
            | "onMountClient"
            | "effectClient"
            | "lazy$"
            | "Component"
            | "AsyncComponent"
            | "Signal"
            | "ReadonlySignal"
            | "ElementRef"
            | "ServerHandle"
            | "TrustedHtml"
            | "AsyncBoundary"
            | "Form"
            | "Slot"
            | "Link"
            | "i32"
            | "i64"
            | "f64"
    )
}

fn is_kelva_lowered_intrinsic(name: &str) -> bool {
    matches!(
        name,
        "signal" | "store" | "computed" | "ref" | "onMountClient" | "effectClient" | "lazy$"
    )
}

fn collect_top_level_decls(stmts: &[Statement<'_>], out: &mut HashSet<String>) {
    for stmt in stmts {
        if let Some(decl) = unwrap_export_decl(stmt) {
            match decl {
                Declaration::VariableDeclaration(vd) => {
                    for d in &vd.declarations {
                        collect_binding_names(&d.id, out);
                    }
                }
                Declaration::FunctionDeclaration(f) => {
                    if let Some(id) = &f.id {
                        out.insert(id.name.as_str().to_owned());
                    }
                }
                Declaration::ClassDeclaration(c) => {
                    if let Some(id) = &c.id {
                        out.insert(id.name.as_str().to_owned());
                    }
                }
                Declaration::TSInterfaceDeclaration(d) => {
                    out.insert(d.id.name.as_str().to_owned());
                }
                Declaration::TSTypeAliasDeclaration(d) => {
                    out.insert(d.id.name.as_str().to_owned());
                }
                Declaration::TSEnumDeclaration(d) => {
                    out.insert(d.id.name.as_str().to_owned());
                }
                Declaration::TSNamespaceDeclaration(d) => {
                    out.insert(d.id.name.as_str().to_owned());
                }
                _ => {}
            }
        } else if let Statement::ExportDefaultDeclaration(export) = stmt {
            match &export.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                    if let Some(id) = &f.id {
                        out.insert(id.name.as_str().to_owned());
                    }
                }
                ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                    if let Some(id) = &c.id {
                        out.insert(id.name.as_str().to_owned());
                    }
                }
                ExportDefaultDeclarationKind::TSInterfaceDeclaration(d) => {
                    out.insert(d.id.name.as_str().to_owned());
                }
                _ => {}
            }
        }
    }
}

fn collect_binding_names(pat: &BindingPattern<'_>, out: &mut HashSet<String>) {
    match pat {
        BindingPattern::BindingIdentifier(id) => {
            out.insert(id.name.as_str().to_owned());
        }
        BindingPattern::AssignmentPattern(a) => collect_binding_names(&a.left, out),
        BindingPattern::ObjectPattern(obj) => {
            for prop in &obj.properties {
                collect_binding_names(&prop.value, out);
            }
            if let Some(rest) = &obj.rest {
                collect_binding_names(&rest.argument, out);
            }
        }
        BindingPattern::ArrayPattern(arr) => {
            for elem in &arr.elements {
                if let Some(p) = elem.as_binding_pattern() {
                    collect_binding_names(p, out);
                }
            }
            if let Some(rest) = &arr.rest {
                collect_binding_names(&rest.argument, out);
            }
        }
    }
}

pub(crate) fn resolve_symbol<'a, T>(
    parsed: &'a [ParsedModule<'_>],
    module_id: ModuleId,
    name: &'a str,
    lookup_local: impl Fn(ModuleId, &str) -> Option<T>,
    lookup_default: impl Fn(ModuleId) -> Option<T>,
) -> Option<T> {
    if let Some(found) = lookup_local(module_id, name) {
        return Some(found);
    }
    resolve_symbol_inner(
        parsed,
        module_id,
        name,
        false,
        &lookup_local,
        &lookup_default,
        &mut HashSet::new(),
    )
}

fn resolve_symbol_inner<'a, T>(
    parsed: &'a [ParsedModule<'_>],
    module_id: ModuleId,
    name: &'a str,
    follow_reexports: bool,
    lookup_local: &impl Fn(ModuleId, &str) -> Option<T>,
    lookup_default: &impl Fn(ModuleId) -> Option<T>,
    visited: &mut HashSet<(ModuleId, &'a str)>,
) -> Option<T> {
    if !visited.insert((module_id, name)) {
        return None;
    }

    if follow_reexports {
        if name == "default"
            && let Some(found) = lookup_default(module_id)
        {
            return Some(found);
        }
        if let Some(found) = lookup_local(module_id, name) {
            return Some(found);
        }
    }

    let module = &parsed[module_id.0];
    if let Some((target_mod, binding)) = module.local_imports.get(name) {
        match binding {
            ImportedBinding::Named(imported) => {
                if let Some(found) = resolve_symbol_inner(
                    parsed,
                    *target_mod,
                    imported,
                    true,
                    lookup_local,
                    lookup_default,
                    visited,
                ) {
                    return Some(found);
                }
            }
            ImportedBinding::Default => {
                return resolve_symbol_inner(
                    parsed,
                    *target_mod,
                    "default",
                    true,
                    lookup_local,
                    lookup_default,
                    visited,
                );
            }
            ImportedBinding::Namespace => return None,
        }
    }

    if follow_reexports {
        for reexport in &module.reexports {
            match reexport {
                Reexport::Named {
                    source,
                    imported,
                    exported,
                } if exported == name => {
                    if let Some(found) = resolve_symbol_inner(
                        parsed,
                        *source,
                        imported,
                        true,
                        lookup_local,
                        lookup_default,
                        visited,
                    ) {
                        return Some(found);
                    }
                }
                Reexport::All { source } if name != "default" => {
                    if let Some(found) = resolve_symbol_inner(
                        parsed,
                        *source,
                        name,
                        true,
                        lookup_local,
                        lookup_default,
                        visited,
                    ) {
                        return Some(found);
                    }
                }
                Reexport::Named { .. } | Reexport::All { .. } => {}
            }
        }
    }

    None
}

pub(crate) fn load_and_parse_project_graph<'a>(
    allocator: &'a Allocator,
    entry: &Path,
    tsconfig: Option<&Path>,
    mdx_highlight: &crate::mdx::MdxHighlightConfig,
) -> Result<(LoadedGraph<'a>, Vec<ParsedModule<'a>>), Vec<FrontendDiagnostic>> {
    let canonical_entry = fs::canonicalize(entry).unwrap_or_else(|_| entry.to_path_buf());
    let (seed_files, discovered_routes, project_root) = if canonical_entry.is_dir() {
        let routes = discover_routes(&canonical_entry)?;
        let mut seeds = Vec::new();
        for layout in &routes.layouts {
            seeds.push(layout.abs_file.clone());
        }
        for route in &routes.routes {
            seeds.push(route.abs_file.clone());
        }
        let root = canonical_entry
            .parent()
            .unwrap_or(&canonical_entry)
            .to_path_buf();
        (seeds, Some(routes), root)
    } else if canonical_entry.is_file() {
        let root = canonical_entry
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        (vec![canonical_entry.clone()], None, root)
    } else {
        return Err(vec![FrontendDiagnostic::file_error(
            to_posix_path(entry),
            "E0101",
            format!("entry path not found: {}", entry.display()),
        )]);
    };

    let tsconfig_discovery = match tsconfig {
        Some(cfg) => {
            let abs = fs::canonicalize(cfg).unwrap_or_else(|_| cfg.to_path_buf());
            Some(TsconfigDiscovery::Manual(TsconfigOptions {
                config_file: abs,
                references: TsconfigReferences::Auto,
            }))
        }
        None => Some(TsconfigDiscovery::Auto),
    };

    let resolver = Resolver::new(ResolveOptions {
        extensions: vec![
            ".tsx".into(),
            ".ts".into(),
            ".mdx".into(),
            ".mts".into(),
            ".cts".into(),
            ".jsx".into(),
            ".js".into(),
            ".mjs".into(),
            ".cjs".into(),
        ],
        extension_alias: vec![
            (
                ".js".into(),
                vec![".ts".into(), ".tsx".into(), ".js".into()],
            ),
            (".mjs".into(), vec![".mts".into(), ".mjs".into()]),
            (".cjs".into(), vec![".cts".into(), ".cjs".into()]),
        ],
        condition_names: vec!["import".into(), "types".into(), "default".into()],
        tsconfig: tsconfig_discovery,
        ..ResolveOptions::default()
    });

    let mut modules: Vec<ModuleSource<'a>> = Vec::new();
    let mut programs: Vec<&'a Program<'a>> = Vec::new();
    let mut path_to_module: HashMap<PathBuf, ModuleId> = HashMap::new();
    let mut canon_cache: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut queue: VecDeque<ModuleId> = VecDeque::new();
    let mut io_diagnostics: Vec<FrontendDiagnostic> = Vec::new();
    let mut parse_diagnostics: Vec<FrontendDiagnostic> = Vec::new();

    let mut unique_seeds: Vec<PathBuf> = Vec::with_capacity(seed_files.len());
    let mut seen_seeds: HashSet<PathBuf> = HashSet::with_capacity(seed_files.len());
    for seed in seed_files {
        let canonical = canonicalize_cached(&seed, &mut canon_cache);
        if seen_seeds.insert(canonical.clone()) {
            unique_seeds.push(canonical);
        }
    }

    let preloaded_seeds = preload_files_parallel(&unique_seeds, &project_root, mdx_highlight);
    for (canonical, loaded) in unique_seeds.into_iter().zip(preloaded_seeds) {
        match loaded {
            Ok(pre) => {
                let (module, program) = parse_preloaded_module(
                    allocator,
                    ModuleId(modules.len()),
                    pre,
                    &mut parse_diagnostics,
                );
                let id = module.id;
                path_to_module.insert(canonical, id);
                modules.push(module);
                programs.push(program);
                queue.push_back(id);
            }
            Err(diag) => io_diagnostics.push(*diag),
        }
    }

    while let Some(mod_id) = queue.pop_front() {
        let specifiers = collect_module_specifiers(programs[mod_id.0]);
        let current_path = modules[mod_id.0].path.clone();
        let mut resolved_map = HashMap::new();
        let mut css_imports = Vec::new();

        for (specifier, span) in specifiers {
            if is_external_builtin_specifier(&specifier) {
                continue;
            }
            match resolver.resolve_file(&current_path, &specifier) {
                Ok(resolution) => {
                    let target_path = resolution.full_path();
                    if is_css_extension(&target_path) && !is_node_modules_path(&target_path) {
                        let canonical_css = canonicalize_cached(&target_path, &mut canon_cache);
                        let rel_css = relative_display_path(&canonical_css, &project_root);
                        if !css_imports.contains(&rel_css) {
                            css_imports.push(rel_css);
                        }
                        continue;
                    }
                    if is_node_modules_path(&target_path) || !is_source_extension(&target_path) {
                        continue;
                    }
                    let canonical = canonicalize_cached(&target_path, &mut canon_cache);
                    let target_id = if let Some(&existing) = path_to_module.get(&canonical) {
                        existing
                    } else {
                        match load_and_parse_module(
                            allocator,
                            ModuleId(modules.len()),
                            &canonical,
                            &project_root,
                            mdx_highlight,
                            &mut parse_diagnostics,
                        ) {
                            Ok((target_mod, program)) => {
                                let new_id = target_mod.id;
                                path_to_module.insert(canonical, new_id);
                                modules.push(target_mod);
                                programs.push(program);
                                queue.push_back(new_id);
                                new_id
                            }
                            Err(diag) => {
                                io_diagnostics.push(*diag);
                                continue;
                            }
                        }
                    };
                    resolved_map.insert(specifier, target_id);
                }
                Err(err) => {
                    if specifier.starts_with('.')
                        || specifier.starts_with('/')
                        || specifier.starts_with("@/")
                        || specifier.starts_with("~/")
                        || specifier.starts_with('#')
                    {
                        io_diagnostics.push(FrontendDiagnostic::from_span(
                            &modules[mod_id.0],
                            span,
                            "E0102",
                            format!("failed to resolve import \"{specifier}\": {err}"),
                        ));
                    } else if is_css_specifier(&specifier) && !css_imports.contains(&specifier) {
                        css_imports.push(specifier);
                    }
                }
            }
        }

        modules[mod_id.0].imports = resolved_map;
        modules[mod_id.0].css_imports = css_imports;
    }

    if !io_diagnostics.is_empty() {
        return Err(io_diagnostics);
    }

    let mut diagnostics = parse_diagnostics;
    let mut parsed_modules = Vec::with_capacity(modules.len());

    for (module, program) in modules.iter().zip(programs) {
        let sem_ret = SemanticBuilder::new().with_build_nodes(true).build(program);
        push_oxc_diagnostics!(module, &sem_ret.diagnostics, "E0002", diagnostics);

        let mut kelva_imports = HashMap::new();
        let mut local_imports = HashMap::new();
        let mut local_decls = HashSet::new();
        let mut value_imports = Vec::new();
        let mut reexports = Vec::new();
        let css_imports = module.css_imports.clone();

        collect_top_level_decls(&program.body, &mut local_decls);

        for stmt in &program.body {
            match stmt {
                Statement::ImportDeclaration(decl) => {
                    let Some(spec) = decl.source.value.as_str() else {
                        continue;
                    };
                    let is_kelva_pkg = is_kelva_package(spec);
                    let target_mod = module.imports.get(spec).copied();
                    let is_value_decl = decl.import_kind != ImportOrExportKind::Type;

                    if let Some(specifiers) = &decl.specifiers {
                        for item in specifiers {
                            match item {
                                ImportDeclarationSpecifier::ImportSpecifier(s) => {
                                    let imported = export_name_str(&s.imported);
                                    let local = s.local.name.as_str().to_owned();
                                    let is_val =
                                        is_value_decl && s.import_kind != ImportOrExportKind::Type;
                                    if is_kelva_pkg {
                                        kelva_imports.insert(local.clone(), imported.clone());
                                        if is_val && !is_kelva_lowered_intrinsic(&imported) {
                                            value_imports.push(ValueImportInfo {
                                                symbol_id: s.local.symbol_id.get(),
                                                manifest: ManifestImport {
                                                    local,
                                                    imported,
                                                    source: spec.to_owned(),
                                                    is_default: false,
                                                    is_namespace: false,
                                                },
                                            });
                                        }
                                    } else {
                                        if let Some(target_id) = target_mod {
                                            local_imports.insert(
                                                local.clone(),
                                                (
                                                    target_id,
                                                    ImportedBinding::Named(imported.clone()),
                                                ),
                                            );
                                        }
                                        if is_val && !is_css_specifier(spec) {
                                            value_imports.push(ValueImportInfo {
                                                symbol_id: s.local.symbol_id.get(),
                                                manifest: ManifestImport {
                                                    local,
                                                    imported,
                                                    source: spec.to_owned(),
                                                    is_default: false,
                                                    is_namespace: false,
                                                },
                                            });
                                        }
                                    }
                                }
                                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                                    let local = s.local.name.as_str().to_owned();
                                    if let Some(target_id) = target_mod {
                                        local_imports.insert(
                                            local.clone(),
                                            (target_id, ImportedBinding::Default),
                                        );
                                    }
                                    if is_value_decl && !is_css_specifier(spec) {
                                        value_imports.push(ValueImportInfo {
                                            symbol_id: s.local.symbol_id.get(),
                                            manifest: ManifestImport {
                                                local,
                                                imported: "default".to_owned(),
                                                source: spec.to_owned(),
                                                is_default: true,
                                                is_namespace: false,
                                            },
                                        });
                                    }
                                }
                                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                                    let local = s.local.name.as_str().to_owned();
                                    if let Some(target_id) = target_mod {
                                        local_imports.insert(
                                            local.clone(),
                                            (target_id, ImportedBinding::Namespace),
                                        );
                                    }
                                    if is_value_decl && !is_css_specifier(spec) {
                                        value_imports.push(ValueImportInfo {
                                            symbol_id: s.local.symbol_id.get(),
                                            manifest: ManifestImport {
                                                local,
                                                imported: "*".to_owned(),
                                                source: spec.to_owned(),
                                                is_default: false,
                                                is_namespace: true,
                                            },
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                Statement::ExportFromDeclaration(decl) => {
                    if let Some(spec) = decl.source.value.as_str()
                        && let Some(&target_id) = module.imports.get(spec)
                    {
                        for spec in &decl.specifiers {
                            reexports.push(Reexport::Named {
                                source: target_id,
                                imported: export_name_str(&spec.local),
                                exported: export_name_str(&spec.exported),
                            });
                        }
                    }
                }
                Statement::ExportAllDeclaration(decl) => {
                    if let Some(spec) = decl.source.value.as_str()
                        && let Some(&target_id) = module.imports.get(spec)
                    {
                        reexports.push(Reexport::All { source: target_id });
                    }
                }
                _ => {}
            }
        }

        parsed_modules.push(ParsedModule {
            id: module.id,
            program,
            semantic: sem_ret.semantic,
            kelva_imports,
            local_imports,
            local_decls,
            value_imports,
            reexports,
            css_imports,
        });
    }

    if diagnostics.iter().any(FrontendDiagnostic::is_error) {
        return Err(diagnostics);
    }

    Ok((
        LoadedGraph {
            modules,
            path_to_module,
            routes: discovered_routes,
        },
        parsed_modules,
    ))
}

fn mdx_component_name_from_path(display_path: &str) -> String {
    let trimmed = display_path
        .strip_prefix("src/routes/")
        .or_else(|| display_path.strip_prefix("routes/"))
        .unwrap_or(display_path);
    let without_ext = trimmed
        .strip_suffix(".mdx")
        .or_else(|| trimmed.strip_suffix(".MDX"))
        .unwrap_or(trimmed);

    let mut segments: Vec<&str> = without_ext
        .split('/')
        .filter(|s| !(s.is_empty() || (s.starts_with('(') && s.ends_with(')'))))
        .collect();

    if segments
        .last()
        .is_some_and(|last| *last == "index" || last.starts_with("index@"))
        && segments.len() > 1
    {
        segments.pop();
    }

    let mut out = String::new();
    for seg in segments {
        let cleaned = seg
            .trim_start_matches("[...")
            .trim_start_matches('[')
            .trim_end_matches(']');
        out.push_str(&pascal_case(cleaned, ""));
    }

    if out.is_empty() || out == "Index" {
        return "IndexPage".to_owned();
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert_str(0, "Route");
    }
    if !out.ends_with("Page") {
        out.push_str("Page");
    }
    out
}

struct PreloadedModule {
    abs_path: PathBuf,
    display_path: String,
    compiled_code: String,
    raw_source: Option<String>,
    mdx_line_map: Option<Vec<u32>>,
}

fn canonicalize_cached(path: &Path, cache: &mut HashMap<PathBuf, PathBuf>) -> PathBuf {
    if let Some(cached) = cache.get(path) {
        return cached.clone();
    }
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    cache.insert(path.to_path_buf(), canon.clone());
    canon
}

fn preload_single_file(
    abs_path: &Path,
    project_root: &Path,
    mdx_highlight: &crate::mdx::MdxHighlightConfig,
) -> Result<PreloadedModule, Box<FrontendDiagnostic>> {
    let display_path = relative_display_path(abs_path, project_root);
    let raw_source_owned = fs::read_to_string(abs_path).map_err(|err| {
        Box::new(FrontendDiagnostic::file_error(
            display_path.clone(),
            "E0102",
            format!("failed to read source file {}: {err}", abs_path.display()),
        ))
    })?;

    if is_mdx_path(abs_path) {
        let comp_name = mdx_component_name_from_path(&display_path);
        let mdx = crate::mdx::compile_with_options(&raw_source_owned, &comp_name, mdx_highlight)
            .map_err(|err| {
                let raw_idx = LineIndex::new(&raw_source_owned);
                let line = err.line.unwrap_or(1);
                let src_line = raw_idx.line_text(&raw_source_owned, line);
                Box::new(
                    FrontendDiagnostic::error(
                        display_path.clone(),
                        line,
                        1,
                        "E0001",
                        format!("MDX error: {err}"),
                    )
                    .with_source_line(src_line),
                )
            })?;
        Ok(PreloadedModule {
            abs_path: abs_path.to_path_buf(),
            display_path,
            compiled_code: mdx.code,
            raw_source: Some(raw_source_owned),
            mdx_line_map: Some(mdx.line_map),
        })
    } else {
        Ok(PreloadedModule {
            abs_path: abs_path.to_path_buf(),
            display_path,
            compiled_code: raw_source_owned,
            raw_source: None,
            mdx_line_map: None,
        })
    }
}

fn preload_files_parallel(
    paths: &[PathBuf],
    project_root: &Path,
    mdx_highlight: &crate::mdx::MdxHighlightConfig,
) -> Vec<Result<PreloadedModule, Box<FrontendDiagnostic>>> {
    if paths.len() < 4 {
        return paths
            .iter()
            .map(|p| preload_single_file(p, project_root, mdx_highlight))
            .collect();
    }
    let workers = std::thread::available_parallelism()
        .map_or(2, std::num::NonZeroUsize::get)
        .min(paths.len());
    let chunk_size = paths.len().div_ceil(workers);
    let mut chunks_out: Vec<Vec<Result<PreloadedModule, Box<FrontendDiagnostic>>>> = Vec::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = paths
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|p| preload_single_file(p, project_root, mdx_highlight))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for handle in handles {
            match handle.join() {
                Ok(res) => chunks_out.push(res),
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
    });
    chunks_out.into_iter().flatten().collect()
}

fn parse_preloaded_module<'a>(
    allocator: &'a Allocator,
    id: ModuleId,
    pre: PreloadedModule,
    parse_diagnostics: &mut Vec<FrontendDiagnostic>,
) -> (ModuleSource<'a>, &'a Program<'a>) {
    let source: &'a str = allocator.alloc_str(&pre.compiled_code);
    let (raw_source, raw_line_index) = match pre.raw_source {
        Some(raw) => {
            let raw_alloc: &'a str = allocator.alloc_str(&raw);
            (Some(raw_alloc), Some(LineIndex::new(raw_alloc)))
        }
        None => (None, None),
    };
    let source_type = source_type_for_path(&pre.abs_path);
    let is_rpc = is_rpc_path(&pre.abs_path);
    let line_index = LineIndex::new(source);
    let module = ModuleSource {
        id,
        path: pre.abs_path,
        display_path: pre.display_path,
        source,
        raw_source,
        raw_line_index,
        mdx_line_map: pre.mdx_line_map,
        is_rpc,
        line_index,
        imports: HashMap::new(),
        css_imports: Vec::new(),
    };
    let parsed = Parser::new(allocator, source, source_type).parse();
    push_oxc_diagnostics!(&module, &parsed.diagnostics, "E0001", parse_diagnostics);
    let program: &'a Program<'a> = allocator.alloc(parsed.program);
    (module, program)
}

fn load_and_parse_module<'a>(
    allocator: &'a Allocator,
    id: ModuleId,
    abs_path: &Path,
    project_root: &Path,
    mdx_highlight: &crate::mdx::MdxHighlightConfig,
    parse_diagnostics: &mut Vec<FrontendDiagnostic>,
) -> Result<(ModuleSource<'a>, &'a Program<'a>), Box<FrontendDiagnostic>> {
    let pre = preload_single_file(abs_path, project_root, mdx_highlight)?;
    Ok(parse_preloaded_module(
        allocator,
        id,
        pre,
        parse_diagnostics,
    ))
}

macro_rules! push_oxc_diagnostics {
    ($module:expr, $oxc_diags:expr, $code:expr, $diagnostics:expr) => {
        for err in $oxc_diags {
            let span = err.labels.first().map_or(Span::new(0, 0), |l| {
                let start = l.offset();
                Span::new(start, start.saturating_add(l.len()))
            });
            $diagnostics.push(FrontendDiagnostic::from_span(
                $module,
                span,
                $code,
                err.message.to_string(),
            ));
        }
    };
}
use push_oxc_diagnostics;

fn relative_display_path(abs_path: &Path, project_root: &Path) -> String {
    abs_path
        .strip_prefix(project_root)
        .map_or_else(|_| to_posix_path(abs_path), to_posix_path)
}

fn collect_module_specifiers(program: &Program<'_>) -> Vec<(String, Span)> {
    let mut specs = Vec::new();
    for stmt in &program.body {
        let source = match stmt {
            Statement::ImportDeclaration(decl) => Some(&decl.source),
            Statement::ExportFromDeclaration(decl) => Some(&decl.source),
            Statement::ExportAllDeclaration(decl) => Some(&decl.source),
            _ => None,
        };
        if let Some(src) = source
            && let Some(s) = src.value.as_str()
        {
            specs.push((s.to_owned(), src.span()));
        }
    }
    specs
}

pub(crate) fn export_name_str(name: &ModuleExportName<'_>) -> String {
    match name {
        ModuleExportName::IdentifierName(id) => id.name.as_str().to_owned(),
        ModuleExportName::IdentifierReference(id) => id.name.as_str().to_owned(),
        ModuleExportName::StringLiteral(lit) => lit.value.as_str().unwrap_or("").to_owned(),
    }
}

fn source_type_for_path(path: &Path) -> SourceType {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return SourceType::ts();
    };
    if ext.eq_ignore_ascii_case("tsx")
        || ext.eq_ignore_ascii_case("jsx")
        || ext.eq_ignore_ascii_case("mdx")
    {
        SourceType::tsx()
    } else {
        SourceType::ts()
    }
}

fn is_mdx_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mdx"))
}

fn is_rpc_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.ends_with(".rpc.ts") || name.ends_with(".rpc.tsx"))
}

fn is_kelva_package(specifier: &str) -> bool {
    specifier == "@kelva/core"
        || specifier.starts_with("@kelva/core/")
        || specifier == "@kelva/router"
        || specifier.starts_with("@kelva/router/")
}

fn is_external_builtin_specifier(specifier: &str) -> bool {
    is_kelva_package(specifier)
        || specifier.starts_with("virtual:")
        || specifier.starts_with("node:")
}

fn is_node_modules_path(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "node_modules")
}

fn is_source_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    ["ts", "tsx", "mdx", "mts", "cts", "js", "jsx", "mjs", "cjs"]
        .iter()
        .any(|&allowed| ext.eq_ignore_ascii_case(allowed))
}

fn is_css_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("css"))
}

fn is_css_specifier(specifier: &str) -> bool {
    let base = specifier.split('?').next().unwrap_or(specifier);
    base.len() > 4 && base.as_bytes()[base.len() - 4..].eq_ignore_ascii_case(b".css")
}
