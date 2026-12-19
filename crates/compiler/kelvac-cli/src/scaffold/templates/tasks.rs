use serde_json::{Map, Value, json};

use crate::scaffold::types::{
    AssetMode, GeneratedFile, KELVA_VERSION, LinterChoice, PackageManager, ScaffoldLayer,
    StylingChoice, TemplateContext, format_json, versions,
};

fn pm_dir_run(pm: PackageManager, dir: &str, script: &str) -> String {
    match pm {
        PackageManager::Pnpm => format!("pnpm --dir {dir} run {script}"),
        PackageManager::Npm => format!("npm --prefix {dir} run {script}"),
        PackageManager::Yarn => format!("yarn --cwd {dir} {script}"),
        PackageManager::Bun => format!("bun --cwd {dir} run {script}"),
    }
}

fn render_package_json(ctx: &TemplateContext<'_>) -> String {
    let opts = ctx.options;
    let name = if opts.layer == ScaffoldLayer::Layer2 {
        format!("{}-web", opts.package_name)
    } else {
        opts.package_name.clone()
    };
    let kelva_range = format!("^{KELVA_VERSION}");

    let mut dependencies = Map::new();
    dependencies.insert("@kelva/core".to_owned(), json!(kelva_range));
    match opts.layer {
        ScaffoldLayer::Layer0 => {}
        ScaffoldLayer::Layer1 | ScaffoldLayer::Layer2 => {
            dependencies.insert("@kelva/router".to_owned(), json!(kelva_range));
        }
    }

    let mut dev_dependencies = Map::new();
    if !opts.mise && opts.linter == LinterChoice::Biome {
        dev_dependencies.insert("@biomejs/biome".to_owned(), json!(versions::BIOME));
    }
    dev_dependencies.insert("@kelva/vite".to_owned(), json!(kelva_range));
    if opts.styling == StylingChoice::Tailwind {
        dev_dependencies.insert("@tailwindcss/vite".to_owned(), json!(versions::TAILWIND));
    }
    dev_dependencies.insert("@types/node".to_owned(), json!(versions::TYPES_NODE));
    if opts.styling == StylingChoice::Tailwind {
        dev_dependencies.insert("tailwindcss".to_owned(), json!(versions::TAILWIND));
    }
    dev_dependencies.insert("typescript".to_owned(), json!(versions::TYPESCRIPT));
    dev_dependencies.insert("vite".to_owned(), json!(versions::VITE));

    let mut pkg = Map::new();
    pkg.insert("name".to_owned(), json!(name));
    pkg.insert("private".to_owned(), json!(true));
    pkg.insert("type".to_owned(), json!("module"));

    if !opts.mise {
        let mut scripts = Map::new();
        if opts.layer == ScaffoldLayer::Layer2 {
            scripts.insert("dev".to_owned(), json!("vite build --watch"));
            scripts.insert("build".to_owned(), json!("vite build"));
            scripts.insert("typecheck".to_owned(), json!("tsc --noEmit"));
        } else {
            scripts.insert("dev".to_owned(), json!("vite"));
            scripts.insert("build".to_owned(), json!("vite build"));
            scripts.insert("preview".to_owned(), json!("vite preview"));
            scripts.insert("typecheck".to_owned(), json!("tsc --noEmit"));
        }
        if opts.linter == LinterChoice::Biome {
            scripts.insert("lint".to_owned(), json!("biome check ."));
            scripts.insert("lint:fix".to_owned(), json!("biome check --write ."));
        }
        pkg.insert("scripts".to_owned(), Value::Object(scripts));
    }

    pkg.insert("dependencies".to_owned(), Value::Object(dependencies));
    pkg.insert(
        "devDependencies".to_owned(),
        Value::Object(dev_dependencies),
    );

    format_json(&Value::Object(pkg))
}

fn render_tools_block(ctx: &TemplateContext<'_>) -> String {
    let mut lines = Vec::new();
    if ctx.options.linter == LinterChoice::Biome {
        lines.push(format!("biome = \"{}\"", versions::BIOME));
    }
    lines.push(format!("node = \"{}\"", versions::NODE));
    match ctx.options.pm {
        PackageManager::Pnpm => lines.push(format!("pnpm = \"{}\"", versions::PNPM)),
        PackageManager::Yarn => lines.push("yarn = \"latest\"".to_owned()),
        PackageManager::Bun => lines.push("bun = \"latest\"".to_owned()),
        PackageManager::Npm => {}
    }
    format!("[tools]\n{}", lines.join("\n"))
}

fn render_static_mise_toml(ctx: &TemplateContext<'_>) -> String {
    let pm = ctx.options.pm;
    let mut sections = vec![
        format!(
            "#:schema https://mise.jdx.dev/schema/mise.json\nmin_version = \"{}\"",
            versions::MISE_MIN
        ),
        render_tools_block(ctx),
    ];

    if ctx.options.linter == LinterChoice::Biome {
        sections.push("[tasks.lint]\nrun = [\"biome check .\"]".to_owned());
        sections.push("[tasks.\"lint:fix\"]\nrun = [\"biome check --write .\"]".to_owned());
    }

    sections.push(format!(
        "[tasks.typecheck]\nrun = \"{}\"",
        pm.exec_cmd("tsc --noEmit")
    ));
    sections.push(format!(
        "[tasks.build]\nrun = \"{}\"",
        pm.exec_cmd("vite build")
    ));
    sections.push(format!(
        "[tasks.preview]\nrun = \"{}\"",
        pm.exec_cmd("vite preview")
    ));
    sections.push(format!("[tasks.dev]\nrun = \"{}\"", pm.exec_cmd("vite")));

    format!("{}\n", sections.join("\n\n"))
}

fn render_layer2_mise_toml(ctx: &TemplateContext<'_>, uses_rust: bool) -> String {
    let pm = ctx.options.pm;
    let embedded = ctx.options.assets == Some(AssetMode::Embedded);
    let mut sections = vec![format!(
        "#:schema https://mise.jdx.dev/schema/mise.json\nmin_version = \"{}\"",
        versions::MISE_MIN
    )];

    if uses_rust {
        sections.push(
            "[settings]\nexperimental = true\nidiomatic_version_file_enable_tools = [\"rust\"]"
                .to_owned(),
        );
    }

    sections.push(render_tools_block(ctx));
    sections.push("[tasks.\"kelvac:build\"]\nrun = \"kelvac build\"".to_owned());
    sections.push("[tasks.\"kelvac:check\"]\nrun = \"kelvac check\"".to_owned());

    let mut lint_deps = Vec::new();
    let mut lint_fix_deps = Vec::new();

    if ctx.options.linter == LinterChoice::Biome {
        lint_deps.push("\"client:lint\"");
        lint_fix_deps.push("\"client:lint:fix\"");
        sections
            .push("[tasks.\"client:lint\"]\ndir = \"web\"\nrun = [\"biome check .\"]".to_owned());
        sections.push(
            "[tasks.\"client:lint:fix\"]\ndir = \"web\"\nrun = [\"biome check --write .\"]"
                .to_owned(),
        );
    }

    sections.push(format!(
        "[tasks.\"client:typecheck\"]\ndir = \"web\"\ndepends = [\"kelvac:build\"]\nrun = \"{}\"",
        pm.exec_cmd("tsc --noEmit")
    ));
    sections.push(format!(
        "[tasks.\"client:build\"]\ndir = \"web\"\ndepends = [\"kelvac:build\"]\nrun = \"{}\"",
        pm.exec_cmd("vite build")
    ));

    let mut build_deps = vec!["\"client:build\""];
    if uses_rust {
        let server_deps = if embedded {
            "[\"kelvac:build\", \"client:build\"]"
        } else {
            "[\"kelvac:build\"]"
        };
        lint_deps.push("\"server:lint\"");
        lint_fix_deps.push("\"server:lint:fix\"");
        build_deps.push("\"server:build\"");
        sections.push(format!(
            "[tasks.\"server:lint\"]\ndir = \"server\"\ndepends = {server_deps}\nrun = [\"cargo fmt --check\", \"cargo clippy --all-targets -- -D warnings\"]"
        ));
        sections.push(format!(
            "[tasks.\"server:lint:fix\"]\ndir = \"server\"\ndepends = {server_deps}\nrun = [\"cargo fmt\", \"cargo clippy --fix --allow-dirty\"]"
        ));
        sections.push(format!(
            "[tasks.\"server:check\"]\ndir = \"server\"\ndepends = {server_deps}\nrun = \"cargo check\""
        ));
        sections.push(format!(
            "[tasks.\"server:build\"]\ndir = \"server\"\ndepends = {server_deps}\nrun = \"cargo build --release\""
        ));
    }

    if !lint_deps.is_empty() {
        sections.push(format!(
            "[tasks.lint]\ndepends = [{}]",
            lint_deps.join(", ")
        ));
        sections.push(format!(
            "[tasks.\"lint:fix\"]\ndepends = [{}]",
            lint_fix_deps.join(", ")
        ));
    }

    sections.push("[tasks.typecheck]\ndepends = [\"client:typecheck\"]".to_owned());
    sections.push(format!(
        "[tasks.build]\ndepends = [{}]",
        build_deps.join(", ")
    ));
    sections.push("[tasks.dev]\nrun = \"kelvac dev\"".to_owned());

    format!("{}\n", sections.join("\n\n"))
}

fn render_rust_toolchain_toml() -> String {
    format!(
        r#"[toolchain]
channel = "{}"
components = ["rust-analyzer", "rustfmt", "clippy"]
"#,
        versions::RUST
    )
}

fn render_layer2_makefile(ctx: &TemplateContext<'_>, uses_rust: bool) -> String {
    let pm = ctx.options.pm;
    let embedded = ctx.options.assets == Some(AssetMode::Embedded);
    let mut phony = vec![
        "dev",
        "build",
        "typecheck",
        "kelvac-build",
        "kelvac-check",
        "client-build",
    ];
    let mut rules = vec![
        "kelvac-build:\n\tkelvac build".to_owned(),
        "kelvac-check:\n\tkelvac check".to_owned(),
        format!(
            "client-build: kelvac-build\n\t{}",
            pm_dir_run(pm, "web", "build")
        ),
        format!(
            "typecheck: kelvac-build\n\t{}",
            pm_dir_run(pm, "web", "typecheck")
        ),
    ];

    let mut lint_deps = Vec::new();
    let mut lint_fix_deps = Vec::new();
    if ctx.options.linter == LinterChoice::Biome {
        phony.extend(["client-lint", "client-lint-fix"]);
        lint_deps.push("client-lint");
        lint_fix_deps.push("client-lint-fix");
        rules.push(format!("client-lint:\n\t{}", pm_dir_run(pm, "web", "lint")));
        rules.push(format!(
            "client-lint-fix:\n\t{}",
            pm_dir_run(pm, "web", "lint:fix")
        ));
    }

    let mut build_deps = vec!["client-build"];
    if uses_rust {
        let server_prereqs = if embedded {
            "kelvac-build client-build"
        } else {
            "kelvac-build"
        };
        phony.extend([
            "server-check",
            "server-build",
            "server-lint",
            "server-lint-fix",
        ]);
        lint_deps.push("server-lint");
        lint_fix_deps.push("server-lint-fix");
        build_deps.push("server-build");
        rules.push(format!(
            "server-check: {server_prereqs}\n\tcargo check --manifest-path server/Cargo.toml"
        ));
        rules.push(format!(
            "server-build: {server_prereqs}\n\tcargo build --release --manifest-path server/Cargo.toml"
        ));
        rules.push(format!(
            "server-lint: {server_prereqs}\n\tcargo fmt --manifest-path server/Cargo.toml --check\n\tcargo clippy --manifest-path server/Cargo.toml --all-targets -- -D warnings"
        ));
        rules.push(format!(
            "server-lint-fix: {server_prereqs}\n\tcargo fmt --manifest-path server/Cargo.toml\n\tcargo clippy --manifest-path server/Cargo.toml --fix --allow-dirty"
        ));
    }

    if !lint_deps.is_empty() {
        phony.extend(["lint", "lint-fix"]);
        rules.push(format!("lint: {}", lint_deps.join(" ")));
        rules.push(format!("lint-fix: {}", lint_fix_deps.join(" ")));
    }

    rules.push(format!("build: {}", build_deps.join(" ")));
    rules.push("dev:\n\tkelvac dev".to_owned());

    format!(
        ".DEFAULT_GOAL := build\n.PHONY: {}\n\n{}\n",
        phony.join(" "),
        rules.join("\n\n")
    )
}

pub(crate) fn generate_task_files(ctx: &TemplateContext<'_>) -> Vec<GeneratedFile> {
    let mut files = vec![GeneratedFile {
        path: format!("{}package.json", ctx.web_prefix),
        content: render_package_json(ctx),
    }];

    let uses_rust = ctx.options.layer == ScaffoldLayer::Layer2
        && ctx
            .options
            .backend
            .is_some_and(super::super::types::BackendId::uses_rust);

    if ctx.options.mise {
        let mise_toml = if ctx.options.layer == ScaffoldLayer::Layer2 {
            render_layer2_mise_toml(ctx, uses_rust)
        } else {
            render_static_mise_toml(ctx)
        };
        files.push(GeneratedFile {
            path: "mise.toml".to_owned(),
            content: mise_toml,
        });
    } else if ctx.options.layer == ScaffoldLayer::Layer2 {
        files.push(GeneratedFile {
            path: "Makefile".to_owned(),
            content: render_layer2_makefile(ctx, uses_rust),
        });
    }

    if uses_rust {
        files.push(GeneratedFile {
            path: "rust-toolchain.toml".to_owned(),
            content: render_rust_toolchain_toml(),
        });
    }

    files
}

pub(crate) fn get_primary_command(ctx: &TemplateContext<'_>, task: &str) -> String {
    if ctx.options.mise {
        return format!("mise run {task}");
    }
    if ctx.options.layer == ScaffoldLayer::Layer2 {
        return format!("make {task}");
    }
    ctx.options.pm.run_cmd(task)
}
