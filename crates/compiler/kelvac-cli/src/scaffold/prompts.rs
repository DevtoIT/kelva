use std::io;
use std::path::PathBuf;

use crate::scaffold::types::{
    AssetMode, BackendId, LinterChoice, PackageManager, ScaffoldLayer, ScaffoldOptions,
    StylingChoice, TaskRunner, detect_package_manager, versions,
};
use crate::scaffold::{NewArgs, assert_safe_target_dir, resolve_path};

pub(crate) fn run_interactive_wizard(partial: &NewArgs) -> io::Result<ScaffoldOptions> {
    cliclack::intro("kelvac new")?;

    let target_dir = if let Some(dir) = &partial.project_name {
        PathBuf::from(dir)
    } else {
        let input: String = cliclack::input("Project directory")
            .default_input("my-kelva-app")
            .interact()?;
        let trimmed = input.trim();
        PathBuf::from(if trimmed.is_empty() {
            "my-kelva-app"
        } else {
            trimmed
        })
    };

    let resolved_dir = resolve_path(&target_dir).map_err(io::Error::other)?;
    assert_safe_target_dir(&resolved_dir, partial.force).map_err(io::Error::other)?;

    let layer = match partial.layer {
        Some(layer) => layer,
        None => cliclack::select("Select Kelva layer")
            .initial_value(ScaffoldLayer::Layer0)
            .item(
                ScaffoldLayer::Layer0,
                "Layer 0 (MPA)",
                "File-based multi-page apps with @kelva/core and @kelva/vite",
            )
            .item(
                ScaffoldLayer::Layer1,
                "Layer 1 (SPA)",
                "Client-side directory routing with @kelva/router and @kelva/vite",
            )
            .item(
                ScaffoldLayer::Layer2,
                "Layer 2 (SSR)",
                "Resumable polyglot SSR with kelvac, @kelva/vite, and native backend",
            )
            .interact()?,
    };

    let (backend, assets) = if layer == ScaffoldLayer::Layer2 {
        let backend = match partial.backend {
            Some(backend) => backend,
            None => cliclack::select("Select Layer 2 backend")
                .initial_value(BackendId::RustHyper)
                .item(
                    BackendId::RustHyper,
                    "Rust + Hyper",
                    "Native Rust SSR backend using kelva and kelva-hyper",
                )
                .item(
                    BackendId::Custom,
                    "Custom external plugins",
                    "Configure external kelvac-view-* and kelvac-transport-* plugin commands",
                )
                .interact()?,
        };

        let assets = match partial.assets {
            Some(assets) => assets,
            None => cliclack::select("Select Layer 2 static asset strategy")
                .initial_value(AssetMode::SelfHosted)
                .item(
                    AssetMode::SelfHosted,
                    "Self-hosted (/_kv/)",
                    "Serve built client assets from disk under /_kv/",
                )
                .item(
                    AssetMode::Embedded,
                    "Embedded (single binary in release)",
                    "Serve web/dist from disk in dev and embed into the release binary",
                )
                .item(
                    AssetMode::Cdn,
                    "External CDN (KELVA_ASSET_BASE)",
                    "Configure KELVA_ASSET_BASE and disable backend static file serving by default",
                )
                .interact()?,
        };

        (Some(backend), Some(assets))
    } else {
        (partial.backend, partial.assets)
    };

    let pm = if let Some(pm) = partial.pm {
        pm
    } else {
        let detected = detect_package_manager();
        cliclack::select("Select package manager")
            .initial_value(detected)
            .item(PackageManager::Pnpm, "pnpm", "")
            .item(PackageManager::Npm, "npm", "")
            .item(PackageManager::Yarn, "yarn", "")
            .item(PackageManager::Bun, "bun", "")
            .interact()?
    };

    let tasks = match partial.tasks {
        Some(tasks) => tasks,
        None => cliclack::select("Select task runner")
            .initial_value(TaskRunner::Mise)
            .item(
                TaskRunner::Mise,
                "mise",
                "mise.toml for tool versions and tasks",
            )
            .item(TaskRunner::Makefile, "Makefile", "Makefile task runner")
            .item(
                TaskRunner::PackageJson,
                "package.json",
                "package.json scripts via your package manager",
            )
            .interact()?,
    };

    let linter = match partial.linter {
        Some(linter) => linter,
        None => cliclack::select("Select linter and formatter")
            .initial_value(LinterChoice::Biome)
            .item(
                LinterChoice::Biome,
                "Biome",
                format!("Kelva Biome {} rules and formatting", versions::BIOME),
            )
            .item(LinterChoice::None, "None", "Skip linter configuration")
            .interact()?,
    };

    let styling = match partial.styling {
        Some(styling) => styling,
        None => cliclack::select("Select styling")
            .initial_value(StylingChoice::Css)
            .item(
                StylingChoice::Css,
                "Plain CSS",
                "Semantic CSS stylesheet with zero extra dependencies",
            )
            .item(
                StylingChoice::Tailwind,
                "Tailwind CSS v4",
                "Utility-first styling with @tailwindcss/vite",
            )
            .interact()?,
    };

    cliclack::outro("Scaffolding project...")?;

    Ok(ScaffoldOptions {
        target_dir,
        layer: Some(layer),
        pm: Some(pm),
        tasks: Some(tasks),
        backend,
        assets,
        linter: Some(linter),
        styling: Some(styling),
        git: partial.git,
        force: partial.force,
    })
}
