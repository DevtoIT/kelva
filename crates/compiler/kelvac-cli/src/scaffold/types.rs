use std::env;
use std::path::PathBuf;

use clap::ValueEnum;
use serde::Serialize;

pub(crate) const KELVA_VERSION: &str = env!("CARGO_PKG_VERSION");

pub(crate) mod versions {
    pub(crate) const BIOME: &str = "2.6.12";
    pub(crate) const MISE_MIN: &str = "2026.12.0";
    pub(crate) const NODE: &str = "26.15.1";
    pub(crate) const PNPM: &str = "12.31.0";
    pub(crate) const RUST: &str = "1.101.0";
    pub(crate) const TAILWIND: &str = "^4.3.5";
    pub(crate) const TOKIO: &str = "1";
    pub(crate) const TYPES_NODE: &str = "^26.6.12";
    pub(crate) const TYPESCRIPT: &str = "^7.1.2";
    pub(crate) const VITE: &str = "^8.4.6";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScaffoldLayer {
    #[value(name = "layer0", alias = "mpa", alias = "0")]
    Layer0,
    #[value(name = "layer1", alias = "spa", alias = "1")]
    Layer1,
    #[value(name = "layer2", alias = "ssr", alias = "2")]
    Layer2,
}

impl ScaffoldLayer {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Layer0 => "layer0",
            Self::Layer1 => "layer1",
            Self::Layer2 => "layer2",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PackageManager {
    #[value(name = "pnpm")]
    Pnpm,
    #[value(name = "npm")]
    Npm,
    #[value(name = "yarn")]
    Yarn,
    #[value(name = "bun")]
    Bun,
}

impl PackageManager {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Pnpm => "pnpm",
            Self::Npm => "npm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
        }
    }

    pub(crate) fn exec_cmd(self, cmd: &str) -> String {
        match self {
            Self::Pnpm => format!("pnpm exec {cmd}"),
            Self::Npm => format!("npx {cmd}"),
            Self::Yarn => format!("yarn {cmd}"),
            Self::Bun => format!("bunx {cmd}"),
        }
    }

    pub(crate) fn dir_exec_cmd(self, dir: &str, cmd: &str) -> String {
        match self {
            Self::Pnpm => format!("pnpm --dir {dir} exec {cmd}"),
            Self::Npm => format!("npm --prefix {dir} exec -- {cmd}"),
            Self::Yarn => format!("yarn --cwd {dir} {cmd}"),
            Self::Bun => format!("bun --cwd {dir} x {cmd}"),
        }
    }

    pub(crate) fn run_cmd(self, script: &str) -> String {
        match self {
            Self::Pnpm => format!("pnpm run {script}"),
            Self::Npm => format!("npm run {script}"),
            Self::Yarn => format!("yarn {script}"),
            Self::Bun => format!("bun run {script}"),
        }
    }

    pub(crate) const fn install_cmd(self) -> &'static str {
        match self {
            Self::Pnpm => "pnpm install",
            Self::Npm => "npm install",
            Self::Yarn => "yarn install",
            Self::Bun => "bun install",
        }
    }

    pub(crate) fn frontend_watch_cmd(self, web_dir: &str) -> Vec<String> {
        let prefix: &[&str] = match self {
            Self::Pnpm => &["pnpm", "--dir", web_dir, "exec"],
            Self::Npm => &["npm", "--prefix", web_dir, "exec", "--"],
            Self::Yarn => &["yarn", "--cwd", web_dir],
            Self::Bun => &["bun", "--cwd", web_dir, "x"],
        };
        prefix
            .iter()
            .chain(&["vite", "build", "--watch"])
            .map(|s| (*s).to_owned())
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum BackendId {
    #[value(name = "rust-hyper")]
    RustHyper,
    #[value(name = "custom")]
    Custom,
}

impl BackendId {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::RustHyper => "rust-hyper",
            Self::Custom => "custom",
        }
    }

    pub(crate) const fn uses_rust(self) -> bool {
        matches!(self, Self::RustHyper)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AssetMode {
    #[value(name = "self-hosted")]
    SelfHosted,
    #[value(name = "embedded", alias = "embed", alias = "single-binary")]
    Embedded,
    #[value(name = "cdn")]
    Cdn,
}

impl AssetMode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::SelfHosted => "self-hosted",
            Self::Embedded => "embedded",
            Self::Cdn => "cdn",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LinterChoice {
    #[value(name = "biome")]
    Biome,
    #[value(name = "none")]
    None,
}

impl LinterChoice {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Biome => "biome",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum StylingChoice {
    #[value(name = "css")]
    Css,
    #[value(name = "tailwind", alias = "tw")]
    Tailwind,
}

impl StylingChoice {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Css => "css",
            Self::Tailwind => "tailwind",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TaskRunner {
    #[value(name = "mise")]
    Mise,
    #[value(name = "makefile", alias = "make")]
    Makefile,
    #[value(name = "package-json", alias = "pkg")]
    PackageJson,
}

impl TaskRunner {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Mise => "mise",
            Self::Makefile => "makefile",
            Self::PackageJson => "package-json",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct GeneratedFile {
    pub(crate) path: String,
    pub(crate) content: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ScaffoldOptions {
    pub(crate) target_dir: PathBuf,
    pub(crate) layer: Option<ScaffoldLayer>,
    pub(crate) pm: Option<PackageManager>,
    pub(crate) tasks: Option<TaskRunner>,
    pub(crate) backend: Option<BackendId>,
    pub(crate) assets: Option<AssetMode>,
    pub(crate) linter: Option<LinterChoice>,
    pub(crate) styling: Option<StylingChoice>,
    pub(crate) git: bool,
    pub(crate) force: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedScaffoldOptions {
    pub(crate) target_dir: PathBuf,
    pub(crate) package_name: String,
    pub(crate) crate_name: String,
    pub(crate) title: String,
    pub(crate) layer: ScaffoldLayer,
    pub(crate) pm: PackageManager,
    pub(crate) tasks: TaskRunner,
    pub(crate) backend: Option<BackendId>,
    pub(crate) assets: Option<AssetMode>,
    pub(crate) linter: LinterChoice,
    pub(crate) styling: StylingChoice,
    pub(crate) git: bool,
    pub(crate) force: bool,
}

impl ResolvedScaffoldOptions {
    pub(crate) const fn uses_root_package_json(&self) -> bool {
        matches!(self.layer, ScaffoldLayer::Layer2) && !matches!(self.tasks, TaskRunner::Mise)
    }
}

#[derive(Debug)]
pub(crate) struct TemplateContext<'a> {
    pub(crate) options: &'a ResolvedScaffoldOptions,
    pub(crate) web_prefix: &'static str,
}

impl<'a> TemplateContext<'a> {
    pub(crate) const fn new(options: &'a ResolvedScaffoldOptions) -> Self {
        Self {
            options,
            web_prefix: if matches!(options.layer, ScaffoldLayer::Layer2) {
                "web/"
            } else {
                ""
            },
        }
    }
}

#[derive(Debug)]
pub(crate) struct ScaffoldResult {
    pub(crate) target_dir: PathBuf,
    pub(crate) options: ResolvedScaffoldOptions,
    pub(crate) files: Vec<String>,
}

pub(crate) fn detect_package_manager() -> PackageManager {
    let Ok(user_agent) = env::var("npm_config_user_agent") else {
        return PackageManager::Pnpm;
    };
    let token = user_agent
        .split(' ')
        .next()
        .and_then(|part| part.split('/').next())
        .map(str::to_ascii_lowercase);
    match token.as_deref() {
        Some("npm") => PackageManager::Npm,
        Some("yarn") => PackageManager::Yarn,
        Some("bun") => PackageManager::Bun,
        _ => PackageManager::Pnpm,
    }
}

pub(crate) fn to_package_name(name: &str) -> String {
    let mut out = String::new();
    let trimmed = name
        .trim()
        .to_ascii_lowercase()
        .trim_start_matches(['.', '_'])
        .to_owned();
    let mut prev_dash = false;
    for ch in trimmed.chars() {
        let valid =
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '~' | '.' | '_');
        if valid {
            if ch == '-' {
                if !prev_dash && !out.is_empty() {
                    out.push('-');
                    prev_dash = true;
                }
            } else {
                out.push(ch);
                prev_dash = false;
            }
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "kelva-app".to_owned()
    } else {
        out
    }
}

pub(crate) fn to_rust_crate_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in name.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        return "kelva_app".to_owned();
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        format!("app_{out}")
    } else {
        out
    }
}

pub(crate) fn format_project_title(name: &str) -> String {
    let words: Vec<String> = name
        .trim()
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => {
                    let mut s = first.to_uppercase().to_string();
                    s.push_str(chars.as_str());
                    s
                }
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        "Kelva App".to_owned()
    } else {
        words.join(" ")
    }
}

pub(crate) fn escape_toml_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(crate) fn format_json<T: Serialize>(value: &T) -> String {
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    if value.serialize(&mut ser).is_err() {
        return "{}\n".to_owned();
    }
    buf.push(b'\n');
    String::from_utf8(buf).unwrap_or_else(|_| "{}\n".to_owned())
}
