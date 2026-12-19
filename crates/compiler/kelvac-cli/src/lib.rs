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

pub use config::{ConfigError, DevConfig, KelvaConfig, PluginConfig};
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
    opts: RunOptions,
) -> Result<CheckReport, CheckReport> {
    let (discovered, _, _, _) = match run_discovery_phase(config, registry, false, opts.json) {
        Ok(res) => res,
        Err(err) => {
            return Err(CheckReport {
                ok: false,
                build_hash: 0,
                components: 0,
                routes: 0,
                rpcs: 0,
                diagnostics: Vec::new(),
                error: Some(err),
            });
        }
    };

    match compile_project(&config.compile_options(discovered.as_ref())) {
        Ok(output) => Ok(CheckReport {
            ok: true,
            build_hash: output.ir.build_hash,
            components: output.ir.components.len(),
            routes: output.ir.routes.len(),
            rpcs: output.ir.rpcs.len(),
            diagnostics: output.diagnostics,
            error: None,
        }),
        Err(diagnostics) => Err(CheckReport {
            ok: false,
            build_hash: 0,
            components: 0,
            routes: 0,
            rpcs: 0,
            diagnostics,
            error: None,
        }),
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

    let (discovered, disc_written, disc_unchanged, disc_paths) =
        match run_discovery_phase(config, registry, true, opts.json) {
            Ok(res) => res,
            Err(err) => return Err(build_err(Vec::new(), Some(err))),
        };

    let compile_start = Instant::now();
    let output = match compile_project(&config.compile_options(discovered.as_ref())) {
        Ok(output) => output,
        Err(diagnostics) => return Err(build_err(diagnostics, None)),
    };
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
        Err(err) => return Err(build_err(output.diagnostics, Some(err))),
    };
    let (manifest_written, manifest_unchanged) = match manifest_outcome {
        WriteOutcome::Written => (1, 0),
        WriteOutcome::Unchanged => (0, 1),
    };

    let (sitemap_written, sitemap_unchanged, sitemap_path) = match write_sitemap(config, &output) {
        Ok(Some((WriteOutcome::Written, path))) => (1, 0, Some(path)),
        Ok(Some((WriteOutcome::Unchanged, path))) => (0, 1, Some(path)),
        Ok(None) => (0, 0, None),
        Err(err) => return Err(build_err(output.diagnostics, Some(err))),
    };

    let rpc_meta = discovered.as_ref().map_or_default(|d| d.rpc_meta.clone());

    let plugin_start = Instant::now();
    let (plugin_written, plugin_unchanged, plugin_paths) =
        match run_configured_plugins(config, registry, &output, rpc_meta, opts.json) {
            Ok(res) => res,
            Err(err) => return Err(build_err(output.diagnostics, Some(err))),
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
        diagnostics: output.diagnostics,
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

pub(crate) fn run_discovery_phase(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    write_client_files: bool,
    json_mode: bool,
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

    if !json_mode {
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

pub(crate) fn run_configured_plugins(
    config: &KelvaConfig,
    registry: &PluginRegistry,
    output: &CompileOutput,
    rpc_meta: BTreeMap<u32, serde_json::Value>,
    json_mode: bool,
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
            .as_ref()
            .map(|_| "style.css".to_owned()),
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
        if !json_mode {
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
        if !json_mode {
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
