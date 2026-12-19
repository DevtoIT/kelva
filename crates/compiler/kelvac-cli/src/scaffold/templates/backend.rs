use crate::config::{DEFAULT_BACKEND_PORT, DEFAULT_CHUNK_BASE, DEFAULT_DEV_PORT, DEFAULT_OUT_DIR};
use crate::scaffold::types::{
    AssetMode, BackendId, GeneratedFile, KELVA_VERSION, ScaffoldLayer, TemplateContext,
    escape_toml_string, versions,
};

fn render_toml_string_array(values: &[String]) -> String {
    let quoted: Vec<String> = values
        .iter()
        .map(|value| format!("\"{}\"", escape_toml_string(value)))
        .collect();
    format!("[{}]", quoted.join(", "))
}

fn render_kelva_toml(
    ctx: &TemplateContext<'_>,
    view_section: &str,
    transport_section: &str,
    backend_cmd_line: &str,
) -> String {
    let frontend_cmd = render_toml_string_array(&ctx.options.pm.frontend_watch_cmd("web"));
    format!(
        r#"[build]
entry = "web/src/routes"
out_dir = "{DEFAULT_OUT_DIR}"
tsconfig = "web/tsconfig.json"
chunk_base = "{DEFAULT_CHUNK_BASE}"

[view]
{view_section}

[transport]
{transport_section}

[dev]
port = {DEFAULT_DEV_PORT}
backend_port = {DEFAULT_BACKEND_PORT}
{backend_cmd_line}frontend_cmd = {frontend_cmd}
css_watch = ["web/src"]
"#
    )
}

fn render_rust_hyper_kelva_toml(ctx: &TemplateContext<'_>) -> String {
    let view_section = "plugin = \"rs\"\n\
         actions = [\"server/src/main.rs\"]\n\
         actions_client_out = \"web/src/rpc.gen.ts\"";
    let transport_section = "plugin = \"rs-hyper\"\n\
         # Set to true in production behind HTTPS\n\
         secure_cookie = false";
    render_kelva_toml(
        ctx,
        view_section,
        transport_section,
        "backend_cmd = [\"cargo\", \"run\", \"--manifest-path\", \"server/Cargo.toml\"]\n",
    )
}

fn render_rust_hyper_cargo_toml(ctx: &TemplateContext<'_>) -> String {
    let crate_name = escape_toml_string(&format!("{}_server", ctx.options.crate_name));
    let rust_version = versions::RUST;
    let tokio_version = versions::TOKIO;
    format!(
        r#"[package]
name = "{crate_name}"
version = "0.1.0"
edition = "2024"
rust-version = "{rust_version}"
publish = false

[dependencies]
kelva = "{KELVA_VERSION}"
kelva-hyper = "{KELVA_VERSION}"
tokio = {{ version = "{tokio_version}", features = ["macros", "rt-multi-thread"] }}

[profile.release]
lto = "thin"
codegen-units = 1
strip = "symbols"
panic = "abort"

[lints.rust]
unsafe_code = "forbid"
missing_debug_implementations = "warn"
unreachable_pub = "warn"
unused_qualifications = "warn"

[lints.clippy]
all = {{ level = "warn", priority = -1 }}
pedantic = {{ level = "warn", priority = -1 }}
cast_possible_truncation = "allow"
cast_possible_wrap = "allow"
cast_precision_loss = "allow"
cast_sign_loss = "allow"
missing_errors_doc = "allow"
missing_panics_doc = "allow"
module_name_repetitions = "allow"
must_use_candidate = "allow"
similar_names = "allow"
too_many_lines = "allow"
unused_async = "allow"
unused_async_trait_impl = "allow"
"#
    )
}

fn render_rust_hyper_main(ctx: &TemplateContext<'_>) -> String {
    let assets = ctx.options.assets.unwrap_or(AssetMode::SelfHosted);
    let greeting = format!(
        "Rendered on Rust + Hyper for {}.",
        escape_toml_string(&ctx.options.title)
    );

    let imports = if assets == AssetMode::SelfHosted {
        "use std::env;\nuse std::path::PathBuf;\n\nuse kelva_hyper::prelude::*;"
    } else {
        "use kelva_hyper::prelude::*;"
    };

    let main_body = match assets {
        AssetMode::Cdn => {
            r#"    let head = DocumentHead::default().with_lang("en");

    #[cfg(debug_assertions)]
    let server = {
        let server = Server::new(App).default_head(head);
        if std::env::var("KELVA_ASSET_BASE").is_ok_and(|v| !v.is_empty()) {
            server.assets(AssetConfig::from_env_or("https://cdn.example.com/_kv/"))
        } else {
            server.static_dir(
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../web/dist"),
            )
        }
    };

    #[cfg(not(debug_assertions))]
    let server = Server::new(App)
        .default_head(head)
        .assets(AssetConfig::from_env_or("https://cdn.example.com/_kv/"));

    server.serve().await"#
        }
        AssetMode::Embedded => {
            r#"    let head = DocumentHead::default().with_lang("en");

    Server::new(App)
        .static_assets(static_assets!("../web/dist"))
        .default_head(head)
        .serve()
        .await"#
        }
        AssetMode::SelfHosted => {
            r#"    let head = DocumentHead::default().with_lang("en");
    let static_dir = env::var_os("KELVA_STATIC_DIR")
        .filter(|val| !val.is_empty())
        .map_or_else(
            || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../web/dist"),
            PathBuf::from,
        );

    Server::new(App)
        .static_dir(static_dir)
        .default_head(head)
        .serve()
        .await"#
        }
    };

    format!(
        r#"{imports}

kelva::app!(App);

#[derive(Debug, Default)]
struct App;

impl App {{
    #[kelva::action]
    fn increment_counter(current: i32, step: i32) -> i32 {{
        current.saturating_add(step)
    }}
}}

impl Routes for App {{
    async fn index(&self, _ctx: &mut PageContext<'_>) -> Result<HomeProps> {{
        Ok(HomeProps {{
            initial_count: 0,
            greeting: "{greeting}".to_owned(),
        }})
    }}

    async fn about(&self, _ctx: &mut PageContext<'_>) -> Result<AboutProps> {{
        Ok(AboutProps {{
            summary: "Soft navigations stream HTML and KBP frames over application/x-kelva-stream."
                .to_owned(),
        }})
    }}
}}

#[tokio::main]
async fn main() -> Result<()> {{
{main_body}
}}
"#
    )
}

const CDN_ENV_EXAMPLE: &str = "KELVA_ASSET_BASE=https://cdn.example.com/_kv/\nPORT=4173\n";

fn generate_rust_hyper_backend(ctx: &TemplateContext<'_>) -> Vec<GeneratedFile> {
    vec![
        GeneratedFile {
            path: "kelva.toml".to_owned(),
            content: render_rust_hyper_kelva_toml(ctx),
        },
        GeneratedFile {
            path: "server/Cargo.toml".to_owned(),
            content: render_rust_hyper_cargo_toml(ctx),
        },
        GeneratedFile {
            path: "server/src/main.rs".to_owned(),
            content: render_rust_hyper_main(ctx),
        },
    ]
}

pub(crate) fn generate_backend_files(ctx: &TemplateContext<'_>) -> Vec<GeneratedFile> {
    if ctx.options.layer != ScaffoldLayer::Layer2 {
        return Vec::new();
    }
    let mut files = match ctx.options.backend {
        Some(BackendId::RustHyper) => generate_rust_hyper_backend(ctx),
        Some(BackendId::Custom) => vec![GeneratedFile {
            path: "kelva.toml".to_owned(),
            content: render_kelva_toml(
                ctx,
                "cmd = [\"kelvac-view-custom\"]",
                "cmd = [\"kelvac-transport-custom\"]",
                "",
            ),
        }],
        None => return Vec::new(),
    };
    if ctx.options.assets == Some(AssetMode::Cdn) {
        files.push(GeneratedFile {
            path: ".env.example".to_owned(),
            content: CDN_ENV_EXAMPLE.to_owned(),
        });
    }
    files
}
