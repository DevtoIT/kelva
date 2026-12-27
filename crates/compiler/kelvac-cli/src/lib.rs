pub mod config;
#[cfg(feature = "dev-server")]
pub mod dev;
#[cfg(feature = "dev-server")]
mod dev_output;
#[cfg(feature = "dev-server")]
mod dev_server;
#[cfg(feature = "inspect")]
pub mod inspect;
#[cfg(feature = "dev-server")]
pub mod interp;
pub mod plugin_runner;
pub mod scaffold;
pub mod writer;

use std::collections::BTreeMap;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use kelvac_frontend::{CompileOutput, FrontendDiagnostic, compile_project, emit_ts_rpc_client};
use kelvac_ir::{
    AssetManifestSummary, DiagnosticLevel, DiscoverContext, DiscoverOutput, GeneratedFile,
    PluginDiagnostic, PluginKind, TransportEmitContext, ViewEmitContext, validate_output_path,
};
use serde::Serialize;

pub use config::{
    ConfigError, DevConfig, InspectBudgetsConfig, InspectConfig, KelvaConfig, PluginConfig,
};
pub use plugin_runner::PluginRegistry;
use writer::{WriteOutcome, sync_generated_files, write_if_changed};

#[derive(Debug, Clone, Copy, Default)]
pub struct RunOptions {
    pub quiet: bool,
    pub verbose: bool,
    pub json: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckReport {
    pub ok: bool,
    pub build_hash: u32,
    pub components: usize,
    pub routes: usize,
    pub rpcs: usize,
    pub diagnostics: Vec<FrontendDiagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildReport {
    pub ok: bool,
    pub build_hash: u32,
    pub components: usize,
    pub routes: usize,
    pub rpcs: usize,
    pub written: usize,
    pub unchanged: usize,
    pub generated_files: Vec<PathBuf>,
    pub diagnostics: Vec<FrontendDiagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn check_project(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    _opts: RunOptions,
) -> Result<CheckReport, CheckReport> {
    let mut diagnostics = Vec::new();
    let (discovered, _, _, _) =
        match run_discovery_phase_with_diagnostics(config, registry, false, &mut diagnostics) {
            Ok(res) => res,
            Err(err) => {
                return Err(CheckReport {
                    ok: false,
                    build_hash: 0,
                    components: 0,
                    routes: 0,
                    rpcs: 0,
                    diagnostics,
                    error: Some(err),
                });
            }
        };

    match compile_project(&config.compile_options(discovered.as_ref())) {
        Ok(output) => {
            diagnostics.extend(output.diagnostics);
            Ok(CheckReport {
                ok: true,
                build_hash: output.ir.build_hash,
                components: output.ir.components.len(),
                routes: output.ir.routes.len(),
                rpcs: output.ir.rpcs.len(),
                diagnostics,
                error: None,
            })
        }
        Err(fe_diagnostics) => {
            diagnostics.extend(fe_diagnostics);
            Err(CheckReport {
                ok: false,
                build_hash: 0,
                components: 0,
                routes: 0,
                rpcs: 0,
                diagnostics,
                error: None,
            })
        }
    }
}

pub fn build_project(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    opts: RunOptions,
) -> Result<BuildReport, BuildReport> {
    let build_err = |diagnostics: Vec<FrontendDiagnostic>, error: Option<String>| BuildReport {
        ok: false,
        build_hash: 0,
        components: 0,
        routes: 0,
        rpcs: 0,
        written: 0,
        unchanged: 0,
        generated_files: Vec::new(),
        diagnostics,
        error,
    };

    let mut diagnostics = Vec::new();
    let (discovered, disc_written, disc_unchanged, disc_paths) =
        match run_discovery_phase_with_diagnostics(config, registry, true, &mut diagnostics) {
            Ok(res) => res,
            Err(err) => return Err(build_err(diagnostics, Some(err))),
        };

    let compile_start = Instant::now();
    let output = match compile_project(&config.compile_options(discovered.as_ref())) {
        Ok(output) => output,
        Err(fe_diagnostics) => {
            diagnostics.extend(fe_diagnostics);
            return Err(build_err(diagnostics, None));
        }
    };
    diagnostics.extend(output.diagnostics.iter().cloned());
    if opts.verbose && !opts.json && !opts.quiet {
        eprintln!(
            "frontend compiled in {}ms (components={}, routes={}, rpcs={})",
            compile_start.elapsed().as_millis(),
            output.ir.components.len(),
            output.ir.routes.len(),
            output.ir.rpcs.len()
        );
    }

    let manifest_outcome = match write_manifest(config, &output) {
        Ok(outcome) => outcome,
        Err(err) => return Err(build_err(diagnostics, Some(err))),
    };
    let (manifest_written, manifest_unchanged) = match manifest_outcome {
        WriteOutcome::Written => (1, 0),
        WriteOutcome::Unchanged => (0, 1),
    };

    let (sitemap_written, sitemap_unchanged, sitemap_path) = match write_sitemap(config, &output) {
        Ok(Some((WriteOutcome::Written, path))) => (1, 0, Some(path)),
        Ok(Some((WriteOutcome::Unchanged, path))) => (0, 1, Some(path)),
        Ok(None) => (0, 0, None),
        Err(err) => return Err(build_err(diagnostics, Some(err))),
    };

    let rpc_meta = discovered.as_ref().map_or_default(|d| d.rpc_meta.clone());

    let plugin_start = Instant::now();
    let (plugin_written, plugin_unchanged, plugin_paths) =
        match run_configured_plugins_with_diagnostics(
            config,
            registry,
            &output,
            rpc_meta,
            &mut diagnostics,
        ) {
            Ok(res) => res,
            Err(err) => return Err(build_err(diagnostics, Some(err))),
        };
    if opts.verbose && !opts.json && !opts.quiet {
        eprintln!("plugins ran in {}ms", plugin_start.elapsed().as_millis());
    }

    let mut generated_files = Vec::with_capacity(2 + disc_paths.len() + plugin_paths.len());
    generated_files.push(config.manifest_out.clone());
    if let Some(path) = sitemap_path {
        generated_files.push(path);
    }
    generated_files.extend(disc_paths);
    generated_files.extend(plugin_paths);

    if let Err(err) = sync_generated_files(&config.out_dir, &generated_files)
        && !opts.json
        && !opts.quiet
    {
        eprintln!(
            "warning: failed to clean stale files in {}: {err}",
            config.out_dir.display()
        );
    }

    Ok(BuildReport {
        ok: true,
        build_hash: output.ir.build_hash,
        components: output.ir.components.len(),
        routes: output.ir.routes.len(),
        rpcs: output.ir.rpcs.len(),
        written: disc_written + manifest_written + sitemap_written + plugin_written,
        unchanged: disc_unchanged + manifest_unchanged + sitemap_unchanged + plugin_unchanged,
        generated_files,
        diagnostics,
        error: None,
    })
}

pub fn run_check(config_path: &Path, opts: RunOptions) -> ExitCode {
    let config = match KelvaConfig::load(config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            if opts.json {
                let report = CheckReport {
                    ok: false,
                    build_hash: 0,
                    components: 0,
                    routes: 0,
                    rpcs: 0,
                    diagnostics: Vec::new(),
                    error: Some(err.to_string()),
                };
                print_json_report(&report);
            } else {
                eprintln!("error: {err}");
            }
            return ExitCode::FAILURE;
        }
    };

    let registry = PluginRegistry::with_builtins();
    match check_project(&config, &registry, opts) {
        Ok(report) => {
            if opts.json {
                print_json_report(&report);
            } else if !opts.quiet {
                print_frontend_diagnostics(&report.diagnostics);
                println!(
                    "check ok (build_hash=0x{:08X}, components={}, routes={}, rpcs={})",
                    report.build_hash, report.components, report.routes, report.rpcs
                );
            }
            ExitCode::SUCCESS
        }
        Err(report) => {
            if opts.json {
                print_json_report(&report);
            } else {
                if let Some(err) = &report.error {
                    eprintln!("error: {err}");
                }
                print_frontend_diagnostics(&report.diagnostics);
            }
            ExitCode::FAILURE
        }
    }
}

pub fn run_build(config_path: &Path, opts: RunOptions) -> ExitCode {
    let config = match KelvaConfig::load(config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            if opts.json {
                let report = BuildReport {
                    ok: false,
                    build_hash: 0,
                    components: 0,
                    routes: 0,
                    rpcs: 0,
                    written: 0,
                    unchanged: 0,
                    generated_files: Vec::new(),
                    diagnostics: Vec::new(),
                    error: Some(err.to_string()),
                };
                print_json_report(&report);
            } else {
                eprintln!("error: {err}");
            }
            return ExitCode::FAILURE;
        }
    };

    let registry = PluginRegistry::with_builtins();
    match build_project(&config, &registry, opts) {
        Ok(report) => {
            if opts.json {
                print_json_report(&report);
            } else if !opts.quiet {
                print_frontend_diagnostics(&report.diagnostics);
                if opts.verbose {
                    for path in &report.generated_files {
                        eprintln!("  generated {}", path.display());
                    }
                }
                println!(
                    "build ok (build_hash=0x{:08X}, written={}, unchanged={})",
                    report.build_hash, report.written, report.unchanged
                );
            }
            ExitCode::SUCCESS
        }
        Err(report) => {
            if opts.json {
                print_json_report(&report);
            } else {
                if let Some(err) = &report.error {
                    eprintln!("error: {err}");
                }
                print_frontend_diagnostics(&report.diagnostics);
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(feature = "dev-server")]
pub(crate) fn run_discovery_phase(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    write_client_files: bool,
    json_mode: bool,
) -> Result<(Option<DiscoverOutput>, usize, usize, Vec<PathBuf>), String> {
    let mut collected = Vec::new();
    run_discovery_phase_inner(
        config,
        registry,
        write_client_files,
        !json_mode,
        &mut collected,
    )
}

fn run_discovery_phase_with_diagnostics(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    write_client_files: bool,
    diagnostics_out: &mut Vec<FrontendDiagnostic>,
) -> Result<(Option<DiscoverOutput>, usize, usize, Vec<PathBuf>), String> {
    run_discovery_phase_inner(config, registry, write_client_files, false, diagnostics_out)
}

fn run_discovery_phase_inner(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    write_client_files: bool,
    print_diags: bool,
    diagnostics_out: &mut Vec<FrontendDiagnostic>,
) -> Result<(Option<DiscoverOutput>, usize, usize, Vec<PathBuf>), String> {
    if config.actions.is_empty() {
        return Ok((None, 0, 0, Vec::new()));
    }

    let Some(view_cfg) = &config.view else {
        return Err("[view].actions requires a configured [view] plugin".to_owned());
    };

    let source_files: Vec<String> = config
        .actions
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();

    let ctx = DiscoverContext {
        project_root: config.config_dir.to_string_lossy().into_owned(),
        source_files,
        options: view_cfg.options.clone(),
    };

    let output = registry
        .run_discover(view_cfg, &ctx)
        .map_err(|err| format!("discover plugin failed: {err}"))?;

    diagnostics_out.extend(
        output
            .diagnostics
            .iter()
            .map(|d| plugin_diagnostic_to_frontend(&config.config_dir, PluginKind::Discover, d)),
    );
    if print_diags {
        print_plugin_diagnostics(PluginKind::Discover, &output.diagnostics);
    }
    if output
        .diagnostics
        .iter()
        .any(|d| d.level == DiagnosticLevel::Error)
    {
        return Err(format_plugin_errors(
            PluginKind::Discover,
            &output.diagnostics,
        ));
    }

    if !write_client_files {
        return Ok((Some(output), 0, 0, Vec::new()));
    }

    let file_count = output.files.len();
    let has_explicit_ts_client = output.files.iter().any(|f| f.path == "rpc.gen.ts");

    let (mut written, mut unchanged, mut output_paths) =
        write_plugin_files(&output.files, |file, rel_path| {
            match &config.actions_client_out {
                Some(out_path) if file_count == 1 || file.path == "rpc.gen.ts" => out_path.clone(),
                Some(out_path) => out_path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(&config.out_dir)
                    .join(rel_path),
                None => config.out_dir.join(rel_path),
            }
        })?;

    if !has_explicit_ts_client {
        let client_dest = config
            .actions_client_out
            .clone()
            .or_else(|| (!output.rpcs.is_empty()).then(|| config.out_dir.join("rpc.gen.ts")));
        if let Some(dest) = client_dest {
            let ts_source = emit_ts_rpc_client(&output);
            match write_if_changed(&dest, ts_source.as_bytes()) {
                Ok(WriteOutcome::Written) => written += 1,
                Ok(WriteOutcome::Unchanged) => unchanged += 1,
                Err(err) => {
                    return Err(format!("failed to write {}: {err}", dest.display()));
                }
            }
            output_paths.push(dest);
        }
    }

    Ok((Some(output), written, unchanged, output_paths))
}

pub(crate) fn write_manifest(
    config: &KelvaConfig,
    output: &CompileOutput,
) -> Result<WriteOutcome, String> {
    let json = serde_json::to_vec_pretty(&output.manifest)
        .map_err(|err| format!("failed to serialize client split manifest: {err}"))?;
    write_if_changed(&config.manifest_out, &json).map_err(|err| {
        format!(
            "failed to write manifest {}: {err}",
            config.manifest_out.display()
        )
    })
}

fn write_sitemap(
    config: &KelvaConfig,
    output: &CompileOutput,
) -> Result<Option<(WriteOutcome, PathBuf)>, String> {
    let Some(sitemap) = &config.sitemap else {
        return Ok(None);
    };

    let mut paths: Vec<&str> = output
        .ir
        .routes
        .iter()
        .filter(|r| !r.not_found && r.params.is_empty())
        .map(|r| r.path.as_str())
        .collect();
    paths.sort_unstable();
    paths.dedup();

    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    let base = sitemap.base_url.trim_end_matches('/');
    for path in paths {
        xml.push_str("  <url><loc>");
        push_xml_escaped(&mut xml, base);
        if !path.starts_with('/') {
            xml.push('/');
        }
        push_xml_escaped(&mut xml, path);
        xml.push_str("</loc></url>\n");
    }
    xml.push_str("</urlset>\n");

    let outcome = write_if_changed(&sitemap.out, xml.as_bytes())
        .map_err(|err| format!("failed to write sitemap {}: {err}", sitemap.out.display()))?;
    Ok(Some((outcome, sitemap.out.clone())))
}

fn push_xml_escaped(out: &mut String, input: &str) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}

#[cfg(feature = "dev-server")]
pub(crate) fn run_configured_plugins(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    output: &CompileOutput,
    rpc_meta: BTreeMap<u32, serde_json::Value>,
    json_mode: bool,
) -> Result<(usize, usize, Vec<PathBuf>), String> {
    let mut collected = Vec::new();
    run_configured_plugins_inner(
        config,
        registry,
        output,
        rpc_meta,
        !json_mode,
        &mut collected,
    )
}

fn run_configured_plugins_with_diagnostics(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    output: &CompileOutput,
    rpc_meta: BTreeMap<u32, serde_json::Value>,
    diagnostics_out: &mut Vec<FrontendDiagnostic>,
) -> Result<(usize, usize, Vec<PathBuf>), String> {
    run_configured_plugins_inner(config, registry, output, rpc_meta, false, diagnostics_out)
}

fn run_configured_plugins_inner(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    output: &CompileOutput,
    rpc_meta: BTreeMap<u32, serde_json::Value>,
    print_diags: bool,
    diagnostics_out: &mut Vec<FrontendDiagnostic>,
) -> Result<(usize, usize, Vec<PathBuf>), String> {
    let mut written = 0usize;
    let mut unchanged = 0usize;
    let mut output_paths = Vec::new();

    let project_root = config.config_dir.to_string_lossy().into_owned();
    let assets = AssetManifestSummary {
        chunk_base: output.manifest.chunk_base.clone(),
        has_nav: output.manifest.has_nav,
        stylesheet: output
            .manifest
            .stylesheet
            .as_deref()
            .map(|s| normalize_manifest_stylesheet(&config.config_dir, s)),
    };

    let mut view_abi: Option<serde_json::Value> = None;
    let shared_ir =
        (config.view.is_some() || config.transport.is_some()).then(|| Arc::new(output.ir.clone()));

    if let Some(view_cfg) = &config.view {
        let ir = shared_ir
            .as_ref()
            .expect("shared_ir initialized when view plugin is configured");
        let ctx = ViewEmitContext {
            project_root: project_root.clone(),
            ir: Arc::clone(ir),
            assets: assets.clone(),
            rpc_meta,
            options: view_cfg.options.clone(),
        };
        let view_out = registry
            .run_view(view_cfg, &ctx)
            .map_err(|err| format!("view plugin failed: {err}"))?;
        diagnostics_out.extend(
            view_out
                .diagnostics
                .iter()
                .map(|d| plugin_diagnostic_to_frontend(&config.config_dir, PluginKind::View, d)),
        );
        if print_diags {
            print_plugin_diagnostics(PluginKind::View, &view_out.diagnostics);
        }
        if view_out
            .diagnostics
            .iter()
            .any(|d| d.level == DiagnosticLevel::Error)
        {
            return Err(format_plugin_errors(
                PluginKind::View,
                &view_out.diagnostics,
            ));
        }
        let (w, u, paths) =
            write_plugin_files(&view_out.files, |_, rel_path| config.out_dir.join(rel_path))?;
        written += w;
        unchanged += u;
        output_paths.extend(paths);
        view_abi = view_out.view_abi;
    }

    if let Some(transport_cfg) = &config.transport {
        let ir = shared_ir.expect("shared_ir initialized when transport plugin is configured");
        let ctx = TransportEmitContext {
            project_root,
            ir,
            assets,
            view_abi,
            options: transport_cfg.options.clone(),
        };
        let response = registry
            .run_transport(transport_cfg, &ctx)
            .map_err(|err| format!("transport plugin failed: {err}"))?;
        diagnostics_out.extend(
            response.diagnostics.iter().map(|d| {
                plugin_diagnostic_to_frontend(&config.config_dir, PluginKind::Transport, d)
            }),
        );
        if print_diags {
            print_plugin_diagnostics(PluginKind::Transport, &response.diagnostics);
        }
        if response
            .diagnostics
            .iter()
            .any(|d| d.level == DiagnosticLevel::Error)
        {
            return Err(format_plugin_errors(
                PluginKind::Transport,
                &response.diagnostics,
            ));
        }
        let (w, u, paths) =
            write_plugin_files(&response.files, |_, rel_path| config.out_dir.join(rel_path))?;
        written += w;
        unchanged += u;
        output_paths.extend(paths);
    }

    Ok((written, unchanged, output_paths))
}

fn normalize_manifest_stylesheet(config_dir: &Path, raw: &str) -> String {
    if raw.starts_with("http://") || raw.starts_with("https://") || raw.starts_with("//") {
        return raw.to_owned();
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        let canon_cfg =
            std::fs::canonicalize(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
        if let Ok(rel) = path
            .strip_prefix(&canon_cfg)
            .or_else(|_| path.strip_prefix(config_dir))
        {
            let posix = rel.to_string_lossy().replace('\\', "/");
            if !posix.is_empty() && !posix.contains("..") {
                return posix;
            }
        }
        if let Some(name) = path.file_name() {
            return name.to_string_lossy().into_owned();
        }
    }
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized
        .strip_prefix("./")
        .unwrap_or(&normalized)
        .trim_start_matches('/');
    if trimmed.split('/').any(|seg| seg == "..") {
        trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn plugin_diagnostic_to_frontend(
    config_dir: &Path,
    kind: PluginKind,
    diag: &PluginDiagnostic,
) -> FrontendDiagnostic {
    let file = diag
        .source_file
        .clone()
        .unwrap_or_else(|| format!("<{kind}-plugin>"));
    let (line, column, source_line) = diag
        .source_file
        .as_deref()
        .and_then(|src| resolve_plugin_diag_location(config_dir, src, diag.span_start))
        .unwrap_or((1, 1, None));

    FrontendDiagnostic {
        file,
        line,
        column,
        code: format!("{kind}-plugin"),
        message: diag.message.clone(),
        level: diag.level,
        span_start: diag.span_start,
        span_end: diag.span_end,
        source_line,
        help: None,
    }
}

fn resolve_plugin_diag_location(
    config_dir: &Path,
    source_file: &str,
    span_start: Option<u32>,
) -> Option<(u32, u32, Option<String>)> {
    let offset = span_start? as usize;
    let src_path = Path::new(source_file);
    let full_path = if src_path.is_absolute() {
        src_path.to_path_buf()
    } else {
        config_dir.join(src_path)
    };
    let text = std::fs::read_to_string(&full_path).ok()?;
    let clamped = offset.min(text.len());
    let mut line = 1u32;
    let mut line_start = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if idx >= clamped {
            break;
        }
        if b == b'\n' {
            line += 1;
            line_start = idx + 1;
        }
    }
    let mut col_end = clamped;
    while col_end > line_start && !text.is_char_boundary(col_end) {
        col_end -= 1;
    }
    let column = (text[line_start..col_end].chars().count() as u32) + 1;
    let line_end = text[line_start..]
        .find('\n')
        .map_or(text.len(), |rel| line_start + rel);
    let raw_line = &text[line_start..line_end];
    let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line).to_owned();
    Some((line, column, Some(clean_line)))
}

fn write_plugin_files(
    files: &[GeneratedFile],
    resolve_dest: impl Fn(&GeneratedFile, &Path) -> PathBuf,
) -> Result<(usize, usize, Vec<PathBuf>), String> {
    let mut written = 0usize;
    let mut unchanged = 0usize;
    let mut output_paths = Vec::with_capacity(files.len());
    for file in files {
        let rel_path = validate_output_path(&file.path)
            .map_err(|err| format!("invalid output path {:?}: {err}", file.path))?;
        let dest = resolve_dest(file, rel_path);
        match write_if_changed(&dest, file.content.as_bytes()) {
            Ok(WriteOutcome::Written) => written += 1,
            Ok(WriteOutcome::Unchanged) => unchanged += 1,
            Err(err) => {
                return Err(format!("failed to write {}: {err}", dest.display()));
            }
        }
        output_paths.push(dest);
    }
    Ok((written, unchanged, output_paths))
}

pub fn print_frontend_diagnostics(diags: &[FrontendDiagnostic]) {
    let use_color = io::stderr().is_terminal();
    for d in diags {
        eprintln!("{}", d.format_pretty(use_color));
    }
}

pub fn print_plugin_diagnostics(kind: PluginKind, diags: &[PluginDiagnostic]) {
    for d in diags {
        let level = level_label(d.level);
        if let Some(src) = &d.source_file {
            eprintln!("{level}[{kind}-plugin]: {} ({src})", d.message);
        } else {
            eprintln!("{level}[{kind}-plugin]: {}", d.message);
        }
    }
}

fn format_plugin_errors(kind: PluginKind, diags: &[PluginDiagnostic]) -> String {
    let messages: Vec<String> = diags
        .iter()
        .filter(|d| d.level == DiagnosticLevel::Error)
        .map(|d| match &d.source_file {
            Some(src) => format!("{} ({src})", d.message),
            None => d.message.clone(),
        })
        .collect();
    if messages.is_empty() {
        format!("{kind} plugin reported errors")
    } else {
        format!("{kind} plugin reported errors: {}", messages.join("; "))
    }
}

const fn level_label(level: DiagnosticLevel) -> &'static str {
    match level {
        DiagnosticLevel::Error => "error",
        DiagnosticLevel::Warning => "warning",
        DiagnosticLevel::Info => "info",
    }
}

fn print_json_report<T: Serialize>(report: &T) {
    match serde_json::to_string_pretty(report) {
        Ok(text) => println!("{text}"),
        Err(err) => eprintln!("error: failed to serialize JSON output: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kelvac_ir::{PluginError, PluginResponse, TransportPlugin, ViewEmitOutput, ViewPlugin};
    use std::fs;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_project(label: &str, css_rel_path: Option<&str>) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "kelvac-lib-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(dir.join("web/src/routes")).unwrap();
        fs::create_dir_all(dir.join("server/src")).unwrap();
        fs::write(dir.join("server/src/actions.rs"), "// actions\n").unwrap();

        if let Some(css) = css_rel_path {
            let css_full = dir.join("web/src").join(css);
            if let Some(parent) = css_full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&css_full, "body { margin: 0; }\n").unwrap();
            fs::write(
                dir.join("web/src/routes/layout.tsx"),
                format!(
                    "import {{ Slot }} from '@kelva/router';\nimport '../{css}';\nexport default function Layout() {{ return <div><Slot /></div>; }}\n"
                ),
            )
            .unwrap();
        }
        fs::write(
            dir.join("web/src/routes/index.tsx"),
            "export default function Home() { return <main><h1>Hello</h1></main>; }\n",
        )
        .unwrap();
        dir
    }

    struct MockViewPlugin {
        discover_diags: Vec<PluginDiagnostic>,
        view_diags: Vec<PluginDiagnostic>,
        seen_stylesheet: Arc<Mutex<Option<String>>>,
    }

    impl ViewPlugin for MockViewPlugin {
        fn name(&self) -> &'static str {
            "mock-view"
        }

        fn discover(&self, _ctx: &DiscoverContext) -> Result<DiscoverOutput, PluginError> {
            Ok(DiscoverOutput {
                diagnostics: self.discover_diags.clone(),
                ..DiscoverOutput::default()
            })
        }

        fn emit(&self, ctx: &ViewEmitContext) -> Result<ViewEmitOutput, PluginError> {
            self.seen_stylesheet
                .lock()
                .unwrap()
                .clone_from(&ctx.assets.stylesheet);
            Ok(ViewEmitOutput {
                files: vec![GeneratedFile {
                    path: "mock_views.rs".to_owned(),
                    content: "// mock views\n".to_owned(),
                }],
                diagnostics: self.view_diags.clone(),
                view_abi: None,
            })
        }
    }

    struct MockTransportPlugin {
        transport_diags: Vec<PluginDiagnostic>,
        seen_stylesheet: Arc<Mutex<Option<String>>>,
    }

    impl TransportPlugin for MockTransportPlugin {
        fn name(&self) -> &'static str {
            "mock-transport"
        }

        fn emit(&self, ctx: &TransportEmitContext) -> Result<PluginResponse, PluginError> {
            self.seen_stylesheet
                .lock()
                .unwrap()
                .clone_from(&ctx.assets.stylesheet);
            Ok(PluginResponse {
                files: vec![GeneratedFile {
                    path: "mock_transport.rs".to_owned(),
                    content: "// mock transport\n".to_owned(),
                }],
                diagnostics: self.transport_diags.clone(),
            })
        }
    }

    #[test]
    fn check_and_build_reports_include_plugin_warnings_infos_and_errors_and_actual_stylesheet() {
        let dir = make_temp_project("plugin-diags", Some("styles/theme.css"));
        let toml_path = dir.join("kelva.toml");
        fs::write(
            &toml_path,
            r#"
[build]
entry = "web/src/routes"
out_dir = "gen"

[view]
plugin = "mock-view"
actions = ["server/src"]

[transport]
plugin = "mock-transport"
"#,
        )
        .unwrap();

        let cfg = KelvaConfig::load(&toml_path).unwrap();
        let view_style = Arc::new(Mutex::new(None));
        let transport_style = Arc::new(Mutex::new(None));

        let mut registry = PluginRegistry::empty();
        registry.register_view(MockViewPlugin {
            discover_diags: vec![PluginDiagnostic {
                level: DiagnosticLevel::Warning,
                message: "discover warning msg".to_owned(),
                source_file: Some("server/src/actions.rs".to_owned()),
                span_start: Some(3),
                span_end: Some(10),
            }],
            view_diags: vec![PluginDiagnostic {
                level: DiagnosticLevel::Info,
                message: "view info msg".to_owned(),
                source_file: None,
                span_start: None,
                span_end: None,
            }],
            seen_stylesheet: Arc::clone(&view_style),
        });
        registry.register_transport(MockTransportPlugin {
            transport_diags: vec![PluginDiagnostic {
                level: DiagnosticLevel::Warning,
                message: "transport warning msg".to_owned(),
                source_file: None,
                span_start: None,
                span_end: None,
            }],
            seen_stylesheet: Arc::clone(&transport_style),
        });

        let opts = RunOptions {
            quiet: false,
            verbose: false,
            json: true,
        };

        let check_report = check_project(&cfg, &registry, opts).expect("check should succeed");
        assert!(check_report.ok);
        assert!(check_report.diagnostics.iter().any(|d| {
            d.code == "discover-plugin"
                && d.level == DiagnosticLevel::Warning
                && d.message == "discover warning msg"
                && d.file == "server/src/actions.rs"
                && d.line == 1
                && d.column == 4
        }));

        let build_report = build_project(&cfg, &registry, opts).expect("build should succeed");
        assert!(build_report.ok);
        assert_eq!(
            view_style.lock().unwrap().as_deref(),
            Some("styles/theme.css")
        );
        assert_eq!(
            transport_style.lock().unwrap().as_deref(),
            Some("styles/theme.css")
        );

        let codes_and_msgs: Vec<(&str, DiagnosticLevel, &str)> = build_report
            .diagnostics
            .iter()
            .map(|d| (d.code.as_str(), d.level, d.message.as_str()))
            .collect();
        assert!(codes_and_msgs.contains(&(
            "discover-plugin",
            DiagnosticLevel::Warning,
            "discover warning msg"
        )));
        assert!(codes_and_msgs.contains(&("view-plugin", DiagnosticLevel::Info, "view info msg")));
        assert!(codes_and_msgs.contains(&(
            "transport-plugin",
            DiagnosticLevel::Warning,
            "transport warning msg"
        )));

        // Verify plugin error diagnostics are also included in Err(BuildReport) alongside error summary.
        let mut err_registry = PluginRegistry::empty();
        err_registry.register_view(MockViewPlugin {
            discover_diags: Vec::new(),
            view_diags: vec![
                PluginDiagnostic {
                    level: DiagnosticLevel::Warning,
                    message: "view pre-error warning".to_owned(),
                    source_file: None,
                    span_start: None,
                    span_end: None,
                },
                PluginDiagnostic {
                    level: DiagnosticLevel::Error,
                    message: "fatal view problem".to_owned(),
                    source_file: Some("web/src/routes/index.tsx".to_owned()),
                    span_start: None,
                    span_end: None,
                },
            ],
            seen_stylesheet: Arc::new(Mutex::new(None)),
        });
        err_registry.register_transport(MockTransportPlugin {
            transport_diags: Vec::new(),
            seen_stylesheet: Arc::new(Mutex::new(None)),
        });

        let failed = build_project(&cfg, &err_registry, opts).expect_err("build should fail");
        assert!(!failed.ok);
        assert!(
            failed
                .error
                .as_deref()
                .is_some_and(|e| e.contains("reported errors"))
        );
        assert!(failed.diagnostics.iter().any(|d| {
            d.code == "view-plugin"
                && d.level == DiagnosticLevel::Error
                && d.message == "fatal view problem"
        }));
        assert!(failed.diagnostics.iter().any(|d| {
            d.code == "view-plugin"
                && d.level == DiagnosticLevel::Warning
                && d.message == "view pre-error warning"
        }));

        let _ = fs::remove_dir_all(&dir);
    }
}
