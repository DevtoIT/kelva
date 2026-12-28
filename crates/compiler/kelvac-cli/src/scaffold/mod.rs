mod prompts;
mod templates;
pub(crate) mod types;

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode};

use clap::Args;
use serde::Serialize;

use crate::RunOptions;

use self::prompts::run_interactive_wizard;
use self::templates::{
    generate_backend_files, generate_base_files, generate_frontend_files, generate_task_files,
    get_primary_command,
};
use self::types::{
    AssetMode, BackendId, GeneratedFile, LinterChoice, PackageManager, ResolvedScaffoldOptions,
    ScaffoldLayer, ScaffoldOptions, ScaffoldResult, StylingChoice, TaskRunner, TemplateContext,
    detect_package_manager, format_project_title, to_package_name, to_rust_crate_name,
};

#[derive(Debug, Args)]
#[allow(clippy::struct_excessive_bools)]
pub struct NewArgs {
    /// Target directory for the new project
    pub project_name: Option<String>,

    /// Kelva layer (aliases: mpa, spa, ssr)
    #[arg(long, value_enum)]
    pub layer: Option<ScaffoldLayer>,

    /// Package manager (default: detected or pnpm)
    #[arg(long, value_enum)]
    pub pm: Option<PackageManager>,

    /// Task runner (default: mise)
    #[arg(long, value_enum)]
    pub tasks: Option<TaskRunner>,

    /// Layer 2 backend target (default: rust-hyper)
    #[arg(long, value_enum)]
    pub backend: Option<BackendId>,

    /// Layer 2 static asset serving strategy (default: self-hosted)
    #[arg(long, value_enum)]
    pub assets: Option<AssetMode>,

    /// Linter and formatter setup (default: biome)
    #[arg(long, value_enum)]
    pub linter: Option<LinterChoice>,

    /// Styling setup (default: css)
    #[arg(long, value_enum)]
    pub styling: Option<StylingChoice>,

    /// Initialize a git repository in the new project
    #[arg(long, default_value_t = false, overrides_with = "no_git")]
    pub git: bool,

    /// Skip git repository initialization
    #[arg(long, hide = true, overrides_with = "git")]
    pub no_git: bool,

    /// Allow scaffolding into a non-empty directory
    #[arg(long)]
    pub force: bool,

    /// Skip interactive prompts and use defaults
    #[arg(short = 'y', long)]
    pub yes: bool,
}

impl NewArgs {
    const fn has_explicit_flags(&self) -> bool {
        self.layer.is_some()
            || self.pm.is_some()
            || self.tasks.is_some()
            || self.backend.is_some()
            || self.assets.is_some()
            || self.linter.is_some()
            || self.styling.is_some()
    }
}

#[derive(Debug, Serialize)]
struct ScaffoldReport<'a> {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_dir: Option<&'a Path>,
    #[serde(skip_serializing_if = "Option::is_none")]
    layer: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pm: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tasks: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    backend: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    assets: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    linter: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    styling: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn emit_json_error(err: String) {
    let report = ScaffoldReport {
        ok: false,
        target_dir: None,
        layer: None,
        pm: None,
        tasks: None,
        backend: None,
        assets: None,
        linter: None,
        styling: None,
        git: None,
        files: None,
        error: Some(err),
    };
    if let Ok(json) = serde_json::to_string_pretty(&report) {
        println!("{json}");
    }
}

fn validate_layer_flags(
    layer: Option<ScaffoldLayer>,
    backend: Option<BackendId>,
    assets: Option<AssetMode>,
) -> Result<(), String> {
    if layer != Some(ScaffoldLayer::Layer2) {
        if backend.is_some() && assets.is_some() {
            return Err("--backend and --assets are only valid with --layer layer2".to_owned());
        }
        if backend.is_some() {
            return Err("--backend is only valid with --layer layer2".to_owned());
        }
        if assets.is_some() {
            return Err("--assets is only valid with --layer layer2".to_owned());
        }
    }
    Ok(())
}

pub fn run_new(args: &NewArgs, opts: RunOptions) -> ExitCode {
    if let Err(err) = validate_layer_flags(args.layer, args.backend, args.assets) {
        if opts.json {
            emit_json_error(err);
        } else {
            eprintln!("error: {err}");
        }
        return ExitCode::FAILURE;
    }

    let is_tty = io::stdin().is_terminal() && io::stdout().is_terminal();
    let has_direct_args = args.project_name.is_some() && args.has_explicit_flags();
    let should_prompt = is_tty && !args.yes && !opts.json && !has_direct_args;

    let options = if should_prompt {
        match run_interactive_wizard(args) {
            Ok(opts) => opts,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                eprintln!("\nCancelled.");
                return ExitCode::from(130);
            }
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        ScaffoldOptions {
            target_dir: PathBuf::from(args.project_name.as_deref().unwrap_or("my-kelva-app")),
            layer: args.layer,
            pm: args.pm,
            tasks: args.tasks,
            backend: args.backend,
            assets: args.assets,
            linter: args.linter,
            styling: args.styling,
            git: args.git,
            force: args.force,
        }
    };

    match scaffold_project(&options) {
        Ok(result) => {
            if opts.json {
                let report = ScaffoldReport {
                    ok: true,
                    target_dir: Some(&result.target_dir),
                    layer: Some(result.options.layer.as_str()),
                    pm: Some(result.options.pm.as_str()),
                    tasks: Some(result.options.tasks.as_str()),
                    backend: result.options.backend.map(BackendId::as_str),
                    assets: result.options.assets.map(AssetMode::as_str),
                    linter: Some(result.options.linter.as_str()),
                    styling: Some(result.options.styling.as_str()),
                    git: Some(result.options.git),
                    files: Some(&result.files),
                    error: None,
                };
                if let Ok(json) = serde_json::to_string_pretty(&report) {
                    println!("{json}");
                }
            } else if !opts.quiet {
                let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                let display_dir = format_display_dir(&result.target_dir, &cwd);
                let mut summary_parts = vec![
                    format!("layer={}", result.options.layer.as_str()),
                    format!("pm={}", result.options.pm.as_str()),
                    format!("tasks={}", result.options.tasks.as_str()),
                ];
                if let Some(backend) = result.options.backend {
                    summary_parts.push(format!("backend={}", backend.as_str()));
                }
                if let Some(assets) = result.options.assets {
                    summary_parts.push(format!("assets={}", assets.as_str()));
                }
                summary_parts.push(format!("linter={}", result.options.linter.as_str()));
                summary_parts.push(format!("styling={}", result.options.styling.as_str()));

                println!(
                    "\nCreated Kelva project in {display_dir} ({})",
                    summary_parts.join(", ")
                );
                if opts.verbose {
                    println!("Generated {} files:", result.files.len());
                    for path in &result.files {
                        println!("  {path}");
                    }
                    println!();
                } else {
                    println!("Generated {} files.\n", result.files.len());
                }
                println!("Next steps:");
                for step in format_next_steps(&result, &cwd) {
                    println!("  {step}");
                }
                println!();
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            if opts.json {
                emit_json_error(err);
            } else {
                eprintln!("error: {err}");
            }
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn resolve_path(target: &Path) -> Result<PathBuf, String> {
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|err| format!("failed to get current directory: {err}"))?
            .join(target)
    };

    let mut normalized = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other),
        }
    }
    Ok(normalized)
}

fn resolve_scaffold_options(options: &ScaffoldOptions) -> Result<ResolvedScaffoldOptions, String> {
    validate_layer_flags(options.layer, options.backend, options.assets)?;
    let target_dir = resolve_path(&options.target_dir)?;
    let raw_name = target_dir
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("kelva-app");

    let layer = options.layer.unwrap_or(ScaffoldLayer::Layer0);
    let pm = options.pm.unwrap_or_else(detect_package_manager);
    let tasks = options.tasks.unwrap_or(TaskRunner::Mise);
    let linter = options.linter.unwrap_or(LinterChoice::Biome);
    let styling = options.styling.unwrap_or(StylingChoice::Css);

    let package_name = to_package_name(raw_name);
    let crate_name = to_rust_crate_name(raw_name);
    let title = format_project_title(raw_name);

    Ok(ResolvedScaffoldOptions {
        target_dir,
        package_name,
        crate_name,
        title,
        layer,
        pm,
        tasks,
        backend: (layer == ScaffoldLayer::Layer2)
            .then_some(options.backend.unwrap_or(BackendId::RustHyper)),
        assets: (layer == ScaffoldLayer::Layer2)
            .then_some(options.assets.unwrap_or(AssetMode::SelfHosted)),
        linter,
        styling,
        git: options.git,
        force: options.force,
    })
}

fn plan_project(
    options: &ScaffoldOptions,
) -> Result<(ResolvedScaffoldOptions, Vec<GeneratedFile>), String> {
    let resolved = resolve_scaffold_options(options)?;
    let ctx = TemplateContext::new(&resolved);

    let mut files = Vec::new();
    files.extend(generate_base_files(&ctx));
    files.extend(generate_frontend_files(&ctx));
    files.extend(generate_backend_files(&ctx));
    files.extend(generate_task_files(&ctx));

    let mut seen = HashSet::new();
    for file in &files {
        if !seen.insert(file.path.clone()) {
            return Err(format!("duplicate generated file path: {}", file.path));
        }
    }

    Ok((resolved, files))
}

pub(crate) fn assert_safe_target_dir(target_dir: &Path, force: bool) -> Result<(), String> {
    if !target_dir.exists() {
        return Ok(());
    }
    if !target_dir.is_dir() {
        return Err(format!(
            "target path exists and is not a directory: {}",
            target_dir.display()
        ));
    }
    if force {
        return Ok(());
    }
    let entries = fs::read_dir(target_dir)
        .map_err(|err| format!("failed to read directory {}: {err}", target_dir.display()))?;
    for entry in entries {
        let entry = entry
            .map_err(|err| format!("failed to read entry in {}: {err}", target_dir.display()))?;
        if entry.file_name() != ".git" {
            return Err(format!(
                "target directory is not empty: {} (pass --force to overwrite)",
                target_dir.display()
            ));
        }
    }
    Ok(())
}

fn scaffold_project(options: &ScaffoldOptions) -> Result<ScaffoldResult, String> {
    let (resolved, files) = plan_project(options)?;
    assert_safe_target_dir(&resolved.target_dir, resolved.force)?;

    fs::create_dir_all(&resolved.target_dir).map_err(|err| {
        format!(
            "failed to create directory {}: {err}",
            resolved.target_dir.display()
        )
    })?;

    let mut written_paths = Vec::with_capacity(files.len());
    for file in files {
        let abs_path = resolved.target_dir.join(&file.path);
        if let Some(parent) = abs_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create directory {}: {err}", parent.display()))?;
        }
        fs::write(&abs_path, file.content)
            .map_err(|err| format!("failed to write {}: {err}", abs_path.display()))?;
        written_paths.push(file.path);
    }

    written_paths.sort();

    if resolved.git && !resolved.target_dir.join(".git").exists() {
        let output = Command::new("git")
            .arg("init")
            .current_dir(&resolved.target_dir)
            .output()
            .map_err(|err| format!("failed to run git init: {err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("git init failed: {}", stderr.trim()));
        }
    }

    Ok(ScaffoldResult {
        target_dir: resolved.target_dir.clone(),
        options: resolved,
        files: written_paths,
    })
}

fn format_display_dir(target_dir: &Path, cwd: &Path) -> String {
    if target_dir == cwd {
        return ".".to_owned();
    }
    if let Ok(rel) = target_dir.strip_prefix(cwd) {
        let s = rel.display().to_string();
        if s.is_empty() { ".".to_owned() } else { s }
    } else {
        target_dir.display().to_string()
    }
}

fn format_next_steps(result: &ScaffoldResult, cwd: &Path) -> Vec<String> {
    let options = &result.options;
    let ctx = TemplateContext::new(options);
    let display_dir = format_display_dir(&result.target_dir, cwd);
    let mut steps = Vec::new();

    if display_dir != "." {
        if display_dir.contains(char::is_whitespace) {
            let escaped = display_dir.replace('"', "\\\"");
            steps.push(format!("cd \"{escaped}\""));
        } else {
            steps.push(format!("cd {display_dir}"));
        }
    }

    if options.tasks == TaskRunner::Mise {
        steps.push("mise install".to_owned());
    }

    if options.layer == ScaffoldLayer::Layer2 {
        if options.uses_root_package_json() {
            steps.push(options.pm.install_cmd().to_owned());
        } else {
            steps.push(format!("(cd web && {})", options.pm.install_cmd()));
        }
        if options.backend == Some(BackendId::Custom) {
            steps.push(
                "# Ensure kelvac-view-custom and kelvac-transport-custom are on PATH (see kelva.toml)"
                    .to_owned(),
            );
        }
        match options.assets {
            Some(AssetMode::Cdn) => {
                steps.push(
                    "# Upload web/dist/ to your CDN and set KELVA_ASSET_BASE (see .env.example)"
                        .to_owned(),
                );
            }
            Some(AssetMode::Embedded) => {
                steps.push(
                    "# Run cargo build --release after building web/dist/ for a single binary with embedded assets"
                        .to_owned(),
                );
            }
            _ => {}
        }
    } else {
        steps.push(options.pm.install_cmd().to_owned());
    }

    steps.push(get_primary_command(&ctx, "dev"));
    steps.push(format!(
        "# Production build: {}",
        get_primary_command(&ctx, "build")
    ));

    steps
}
