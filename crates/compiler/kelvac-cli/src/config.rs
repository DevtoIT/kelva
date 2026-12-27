use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use kelvac_frontend::{CompileOptions, MdxHighlightConfig};
use kelvac_ir::wire::DEFAULT_CHUNK_BASE as WIRE_DEFAULT_CHUNK_BASE;
use kelvac_ir::{DiscoverOutput, PluginOptions};
use serde::{Deserialize, Serialize};

pub const DEFAULT_OUT_DIR: &str = "gen";
pub const DEFAULT_CHUNK_BASE: &str = WIRE_DEFAULT_CHUNK_BASE;
pub const DEFAULT_DEV_HOST: &str = "127.0.0.1";
pub const DEFAULT_DEV_PORT: u16 = 4173;
pub const DEFAULT_BACKEND_PORT: u16 = 4174;

#[derive(Debug)]
pub enum ConfigError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "failed to read config {}: {source}", path.display())
            }
            Self::Parse { path, source } => {
                write!(f, "failed to parse config {}: {source}", path.display())
            }
            Self::Invalid(msg) => f.write_str(msg),
        }
    }
}

impl Error for ConfigError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
            Self::Invalid(_) => None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKelvaConfig {
    build: RawBuildSection,
    #[serde(default)]
    view: Option<RawViewSection>,
    #[serde(default)]
    transport: Option<RawPluginSection>,
    #[serde(default)]
    dev: Option<RawDevSection>,
    #[serde(default)]
    mdx: Option<RawMdxSection>,
    #[serde(default)]
    sitemap: Option<RawSitemapSection>,
    #[serde(default)]
    inspect: Option<InspectConfig>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMdxSection {
    #[serde(default)]
    highlight: Option<MdxHighlightConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSitemapSection {
    base_url: String,
    #[serde(default)]
    out: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDevSection {
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    backend_port: Option<u16>,
    #[serde(default)]
    backend_cmd: Option<Vec<String>>,
    #[serde(default)]
    backend_watch: Vec<PathBuf>,
    #[serde(default)]
    frontend_cmd: Option<Vec<String>>,
    #[serde(default)]
    css_watch: Vec<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBuildSection {
    entry: PathBuf,
    #[serde(default)]
    out_dir: Option<PathBuf>,
    #[serde(default)]
    tsconfig: Option<PathBuf>,
    #[serde(default)]
    chunk_base: Option<String>,
    #[serde(default)]
    manifest_out: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct RawViewSection {
    #[serde(default)]
    plugin: Option<String>,
    #[serde(default)]
    cmd: Option<Vec<String>>,
    #[serde(default)]
    actions: Vec<PathBuf>,
    #[serde(default)]
    actions_client_out: Option<PathBuf>,
    #[serde(flatten)]
    extra: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Deserialize)]
struct RawPluginSection {
    #[serde(default)]
    plugin: Option<String>,
    #[serde(default)]
    cmd: Option<Vec<String>>,
    #[serde(flatten)]
    extra: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Clone)]
pub struct DevConfig {
    pub configured: bool,
    pub host: String,
    pub port: u16,
    pub backend_port: u16,
    pub backend_cmd: Option<Vec<String>>,
    pub backend_watch: Vec<PathBuf>,
    pub frontend_cmd: Option<Vec<String>>,
    pub css_watch: Vec<PathBuf>,
}

impl Default for DevConfig {
    fn default() -> Self {
        Self {
            configured: false,
            host: DEFAULT_DEV_HOST.to_owned(),
            port: DEFAULT_DEV_PORT,
            backend_port: DEFAULT_BACKEND_PORT,
            backend_cmd: None,
            backend_watch: Vec::new(),
            frontend_cmd: None,
            css_watch: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SitemapConfig {
    pub base_url: String,
    pub out: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectConfig {
    #[serde(default)]
    pub budgets: Option<InspectBudgetsConfig>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectBudgetsConfig {
    #[serde(default)]
    pub ttfb_ms: Option<f64>,
    #[serde(default)]
    pub fcp_ms: Option<f64>,
    #[serde(default)]
    pub lcp_ms: Option<f64>,
    #[serde(default)]
    pub cls: Option<f64>,
    #[serde(default)]
    pub tbt_ms: Option<f64>,
    #[serde(default)]
    pub inp_ms: Option<f64>,
    #[serde(default)]
    pub pre_fcp_external_js: Option<usize>,
    #[serde(default)]
    pub duplicate_origin_fetches: Option<usize>,
    #[serde(default)]
    pub max_wire_bytes: Option<u64>,
    #[serde(default)]
    pub console_errors: Option<usize>,
    #[serde(default)]
    pub csp_violations: Option<usize>,
}

impl InspectBudgetsConfig {
    pub const fn is_empty(&self) -> bool {
        self.ttfb_ms.is_none()
            && self.fcp_ms.is_none()
            && self.lcp_ms.is_none()
            && self.cls.is_none()
            && self.tbt_ms.is_none()
            && self.inp_ms.is_none()
            && self.pre_fcp_external_js.is_none()
            && self.duplicate_origin_fetches.is_none()
            && self.max_wire_bytes.is_none()
            && self.console_errors.is_none()
            && self.csp_violations.is_none()
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        for (name, val) in [
            ("ttfb_ms", self.ttfb_ms),
            ("fcp_ms", self.fcp_ms),
            ("lcp_ms", self.lcp_ms),
            ("cls", self.cls),
            ("tbt_ms", self.tbt_ms),
            ("inp_ms", self.inp_ms),
        ] {
            if let Some(v) = val
                && (!v.is_finite() || v < 0.0)
            {
                return Err(ConfigError::Invalid(format!(
                    "[inspect.budgets].{name} must be a non-negative finite number"
                )));
            }
        }
        Ok(())
    }

    pub fn apply_cli_override(&mut self, raw: &str) -> Result<(), String> {
        let (raw_key, raw_val) = raw.split_once('=').ok_or_else(|| {
            format!("invalid --budget {raw:?}: expected `<metric>=<limit>` (e.g. `lcp_ms=2500`)")
        })?;
        let key = raw_key.trim().replace('-', "_");
        let val_str = raw_val.trim();
        if key.is_empty() || val_str.is_empty() {
            return Err(format!(
                "invalid --budget {raw:?}: metric name and limit must be non-empty"
            ));
        }

        let parse_f64 = |field: &str| -> Result<f64, String> {
            let v = val_str
                .parse::<f64>()
                .map_err(|_| format!("invalid numeric limit for --budget {field}: {val_str:?}"))?;
            if !v.is_finite() || v < 0.0 {
                return Err(format!(
                    "invalid limit for --budget {field}: {val_str:?} (must be non-negative and finite)"
                ));
            }
            Ok(v)
        };
        let parse_usize = |field: &str| -> Result<usize, String> {
            val_str
                .parse::<usize>()
                .map_err(|_| format!("invalid integer limit for --budget {field}: {val_str:?}"))
        };
        let parse_u64 = |field: &str| -> Result<u64, String> {
            val_str
                .parse::<u64>()
                .map_err(|_| format!("invalid byte limit for --budget {field}: {val_str:?}"))
        };

        match key.as_str() {
            "ttfb_ms" => self.ttfb_ms = Some(parse_f64("ttfb_ms")?),
            "fcp_ms" => self.fcp_ms = Some(parse_f64("fcp_ms")?),
            "lcp_ms" => self.lcp_ms = Some(parse_f64("lcp_ms")?),
            "cls" => self.cls = Some(parse_f64("cls")?),
            "tbt_ms" => self.tbt_ms = Some(parse_f64("tbt_ms")?),
            "inp_ms" => self.inp_ms = Some(parse_f64("inp_ms")?),
            "pre_fcp_external_js" => {
                self.pre_fcp_external_js = Some(parse_usize("pre_fcp_external_js")?);
            }
            "duplicate_origin_fetches" => {
                self.duplicate_origin_fetches = Some(parse_usize("duplicate_origin_fetches")?);
            }
            "max_wire_bytes" => self.max_wire_bytes = Some(parse_u64("max_wire_bytes")?),
            "console_errors" => self.console_errors = Some(parse_usize("console_errors")?),
            "csp_violations" => self.csp_violations = Some(parse_usize("csp_violations")?),
            _ => {
                return Err(format!(
                    "unknown --budget metric {:?} (supported: ttfb_ms, fcp_ms, lcp_ms, cls, tbt_ms, inp_ms, pre_fcp_external_js, duplicate_origin_fetches, max_wire_bytes, console_errors, csp_violations)",
                    raw_key.trim()
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct KelvaConfig {
    pub config_dir: PathBuf,
    pub entry: PathBuf,
    pub out_dir: PathBuf,
    pub tsconfig: Option<PathBuf>,
    pub chunk_base: String,
    pub manifest_out: PathBuf,
    pub actions: Vec<PathBuf>,
    pub actions_client_out: Option<PathBuf>,
    pub view: Option<PluginConfig>,
    pub transport: Option<PluginConfig>,
    pub dev: DevConfig,
    pub mdx_highlight: MdxHighlightConfig,
    pub sitemap: Option<SitemapConfig>,
    pub inspect: InspectConfig,
}

impl KelvaConfig {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let raw_text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let raw: RawKelvaConfig =
            toml::from_str(&raw_text).map_err(|source| ConfigError::Parse {
                path: path.to_path_buf(),
                source,
            })?;

        let base_dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        let entry = resolve_path(base_dir, &raw.build.entry);
        let out_dir = resolve_path(
            base_dir,
            raw.build
                .out_dir
                .as_deref()
                .unwrap_or_else(|| Path::new(DEFAULT_OUT_DIR)),
        );
        let tsconfig = raw
            .build
            .tsconfig
            .as_deref()
            .map(|p| resolve_path(base_dir, p));
        let chunk_base = raw
            .build
            .chunk_base
            .unwrap_or_else(|| DEFAULT_CHUNK_BASE.to_owned());
        validate_chunk_base(&chunk_base)?;
        let manifest_out = raw.build.manifest_out.as_deref().map_or_else(
            || out_dir.join("kelva-manifest.json"),
            |p| resolve_path(base_dir, p),
        );

        let (view, actions, actions_client_out) = if let Some(raw_view) = raw.view {
            let mut sources = Vec::with_capacity(raw_view.actions.len());
            for action_path in &raw_view.actions {
                let resolved = normalize_lexical_dots(&resolve_path(base_dir, action_path));
                if resolved.is_dir() {
                    let mut dir_rs_files = Vec::new();
                    collect_action_rs_files(&resolved, &mut dir_rs_files)?;
                    dir_rs_files.sort();
                    for rs_file in dir_rs_files {
                        if !sources.contains(&rs_file) {
                            sources.push(rs_file);
                        }
                    }
                } else if !sources.contains(&resolved) {
                    sources.push(resolved);
                }
            }
            let client_out = raw_view
                .actions_client_out
                .as_deref()
                .map(|p| resolve_path(base_dir, p));
            let plugin_cfg = parse_plugin_section(
                "view",
                RawPluginSection {
                    plugin: raw_view.plugin,
                    cmd: raw_view.cmd,
                    extra: raw_view.extra,
                },
            )?;
            (Some(plugin_cfg), sources, client_out)
        } else {
            (None, Vec::new(), None)
        };

        let transport = raw
            .transport
            .map(|s| parse_plugin_section("transport", s))
            .transpose()?;

        let dev = parse_dev_section(base_dir, raw.dev)?;
        let mdx_highlight = raw.mdx.and_then(|m| m.highlight).unwrap_or_default();
        let sitemap = raw
            .sitemap
            .as_ref()
            .map(|s| parse_sitemap_section(base_dir, &out_dir, s))
            .transpose()?;
        let inspect = raw.inspect.unwrap_or_default();
        if let Some(ref budgets) = inspect.budgets {
            budgets.validate()?;
        }

        Ok(Self {
            config_dir: base_dir.to_path_buf(),
            entry,
            out_dir,
            tsconfig,
            chunk_base,
            manifest_out,
            actions,
            actions_client_out,
            view,
            transport,
            dev,
            mdx_highlight,
            sitemap,
            inspect,
        })
    }

    pub fn compile_options(&self, discovered: Option<&DiscoverOutput>) -> CompileOptions {
        let base = CompileOptions {
            entry: self.entry.clone(),
            tsconfig: self.tsconfig.clone(),
            chunk_base: self.chunk_base.clone(),
            mdx_highlight: self.mdx_highlight.clone(),
            ..CompileOptions::default()
        };
        if let Some(disc) = discovered {
            base.with_discovered(disc)
        } else {
            base
        }
    }
}

#[derive(Debug, Clone)]
pub struct PluginConfig {
    pub plugin: Option<String>,
    pub cmd: Option<Vec<String>>,
    pub options: PluginOptions,
}

fn parse_dev_section(
    base_dir: &Path,
    raw: Option<RawDevSection>,
) -> Result<DevConfig, ConfigError> {
    let Some(raw) = raw else {
        return Ok(DevConfig::default());
    };
    if let Some(cmd) = &raw.backend_cmd
        && cmd.is_empty()
    {
        return Err(ConfigError::Invalid(
            "[dev].backend_cmd must contain at least one executable".to_owned(),
        ));
    }
    if let Some(cmd) = &raw.frontend_cmd
        && cmd.is_empty()
    {
        return Err(ConfigError::Invalid(
            "[dev].frontend_cmd must contain at least one executable".to_owned(),
        ));
    }
    let host = raw
        .host
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| DEFAULT_DEV_HOST.to_owned());
    let port = raw.port.unwrap_or(DEFAULT_DEV_PORT);
    let backend_port = raw.backend_port.unwrap_or(DEFAULT_BACKEND_PORT);
    if port == 0 || backend_port == 0 {
        return Err(ConfigError::Invalid(
            "[dev].port and [dev].backend_port must be non-zero".to_owned(),
        ));
    }
    if port == backend_port {
        return Err(ConfigError::Invalid(format!(
            "[dev].port and [dev].backend_port must differ (both are {port})"
        )));
    }
    let backend_watch = raw
        .backend_watch
        .iter()
        .map(|p| resolve_path(base_dir, p))
        .collect();
    let css_watch = raw
        .css_watch
        .iter()
        .map(|p| resolve_path(base_dir, p))
        .collect();
    Ok(DevConfig {
        configured: true,
        host,
        port,
        backend_port,
        backend_cmd: raw.backend_cmd,
        backend_watch,
        frontend_cmd: raw.frontend_cmd,
        css_watch,
    })
}

fn validate_chunk_base(chunk_base: &str) -> Result<(), ConfigError> {
    if chunk_base.is_empty() {
        return Err(ConfigError::Invalid(
            "[build].chunk_base must not be empty".to_owned(),
        ));
    }
    if chunk_base.chars().any(char::is_whitespace) || chunk_base.contains("..") {
        return Err(ConfigError::Invalid(format!(
            "[build].chunk_base {chunk_base:?} must not contain whitespace or `..`"
        )));
    }
    let valid_prefix = chunk_base.starts_with('/')
        || chunk_base.starts_with("https://")
        || chunk_base.starts_with("http://");
    if !valid_prefix || !chunk_base.ends_with('/') {
        return Err(ConfigError::Invalid(format!(
            "[build].chunk_base {chunk_base:?} must start with `/`, `http://`, or `https://` and end with `/`"
        )));
    }
    Ok(())
}

fn parse_plugin_section(section: &str, raw: RawPluginSection) -> Result<PluginConfig, ConfigError> {
    if let Some(cmd) = &raw.cmd
        && cmd.is_empty()
    {
        return Err(ConfigError::Invalid(format!(
            "[{section}].cmd must contain at least one executable path"
        )));
    }
    if raw.plugin.is_some() && raw.cmd.is_some() {
        return Err(ConfigError::Invalid(format!(
            "[{section}] cannot specify both `plugin` and `cmd`"
        )));
    }
    if raw.plugin.is_none() && raw.cmd.is_none() {
        return Err(ConfigError::Invalid(format!(
            "[{section}] must specify either `plugin` or `cmd`"
        )));
    }

    let mut options = PluginOptions::new();
    for (k, v) in raw.extra {
        options.insert(k, toml_to_json(v));
    }

    Ok(PluginConfig {
        plugin: raw.plugin,
        cmd: raw.cmd,
        options,
    })
}

fn parse_sitemap_section(
    base_dir: &Path,
    out_dir: &Path,
    raw: &RawSitemapSection,
) -> Result<SitemapConfig, ConfigError> {
    let base_url = raw.base_url.trim().trim_end_matches('/').to_owned();
    if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
        return Err(ConfigError::Invalid(
            "[sitemap].base_url must start with http:// or https://".to_owned(),
        ));
    }
    let out = raw.out.as_deref().map_or_else(
        || out_dir.join("sitemap.xml"),
        |p| resolve_path(base_dir, p),
    );
    Ok(SitemapConfig { base_url, out })
}

fn resolve_path(base_dir: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    }
}

fn normalize_lexical_dots(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir if !out.as_os_str().is_empty() => {}
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        out
    }
}

fn collect_action_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), ConfigError> {
    let entries = fs::read_dir(dir).map_err(|source| ConfigError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry_res in entries {
        let entry = entry_res.map_err(|source| ConfigError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let ft = entry.file_type().map_err(|source| ConfigError::Io {
            path: entry.path(),
            source,
        })?;
        let path = entry.path();
        if ft.is_dir() {
            if name_str == "target" {
                continue;
            }
            collect_action_rs_files(&path, out)?;
        } else if (ft.is_file() || (ft.is_symlink() && path.is_file()))
            && path.extension().is_some_and(|ext| ext == "rs")
        {
            out.push(normalize_lexical_dots(&path));
        }
    }
    Ok(())
}

fn toml_to_json(value: toml::Value) -> serde_json::Value {
    match value {
        toml::Value::String(s) => serde_json::Value::String(s),
        toml::Value::Integer(i) => serde_json::Value::Number(i.into()),
        toml::Value::Float(f) => serde_json::Number::from_f64(f)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        toml::Value::Boolean(b) => serde_json::Value::Bool(b),
        toml::Value::Datetime(dt) => serde_json::Value::String(dt.to_string()),
        toml::Value::Array(arr) => {
            serde_json::Value::Array(arr.into_iter().map(toml_to_json).collect())
        }
        toml::Value::Table(table) => {
            let mut map = serde_json::Map::with_capacity(table.len());
            for (k, v) in table {
                map.insert(k, toml_to_json(v));
            }
            serde_json::Value::Object(map)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "kelvac-config-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn actions_directory_scanning_sorts_dedups_and_skips_hidden_and_target() {
        let dir = make_temp_dir("actions-dir");
        fs::create_dir_all(dir.join("server/src/nested")).unwrap();
        fs::create_dir_all(dir.join("server/src/.hidden")).unwrap();
        fs::create_dir_all(dir.join("server/src/target/debug")).unwrap();

        fs::write(dir.join("server/src/zeta.rs"), "// zeta").unwrap();
        fs::write(dir.join("server/src/alpha.rs"), "// alpha").unwrap();
        fs::write(dir.join("server/src/nested/beta.rs"), "// beta").unwrap();
        fs::write(dir.join("server/src/notes.txt"), "ignore non-rs").unwrap();
        fs::write(dir.join("server/src/.dotfile.rs"), "// skip dotfile").unwrap();
        fs::write(
            dir.join("server/src/.hidden/secret.rs"),
            "// skip hidden dir",
        )
        .unwrap();
        fs::write(
            dir.join("server/src/target/debug/generated.rs"),
            "// skip target",
        )
        .unwrap();

        let toml_path = dir.join("kelva.toml");
        fs::write(
            &toml_path,
            r#"
[build]
entry = "web/src/routes"

[view]
plugin = "rs"
actions = ["server/src", "server/src/nested/beta.rs", "server/src/missing.rs"]
"#,
        )
        .unwrap();

        let cfg = KelvaConfig::load(&toml_path).expect("load config");
        assert_eq!(
            cfg.actions,
            vec![
                dir.join("server/src/alpha.rs"),
                dir.join("server/src/nested/beta.rs"),
                dir.join("server/src/zeta.rs"),
                dir.join("server/src/missing.rs"),
            ]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_inspect_budgets_and_rejects_unknown_or_negative_fields() {
        let dir = make_temp_dir("inspect-budgets");
        let toml_path = dir.join("kelva.toml");
        fs::write(
            &toml_path,
            r#"
[build]
entry = "web/src/routes"

[inspect.budgets]
ttfb_ms = 200.0
fcp_ms = 800.0
lcp_ms = 1500.0
cls = 0.05
tbt_ms = 100.0
inp_ms = 200.0
pre_fcp_external_js = 0
duplicate_origin_fetches = 0
max_wire_bytes = 65536
console_errors = 0
csp_violations = 0
"#,
        )
        .unwrap();

        let cfg = KelvaConfig::load(&toml_path).expect("load config with budgets");
        let budgets = cfg.inspect.budgets.expect("budgets present");
        assert_eq!(budgets.ttfb_ms, Some(200.0));
        assert_eq!(budgets.fcp_ms, Some(800.0));
        assert_eq!(budgets.lcp_ms, Some(1500.0));
        assert_eq!(budgets.cls, Some(0.05));
        assert_eq!(budgets.tbt_ms, Some(100.0));
        assert_eq!(budgets.inp_ms, Some(200.0));
        assert_eq!(budgets.pre_fcp_external_js, Some(0));
        assert_eq!(budgets.duplicate_origin_fetches, Some(0));
        assert_eq!(budgets.max_wire_bytes, Some(65536));
        assert_eq!(budgets.console_errors, Some(0));
        assert_eq!(budgets.csp_violations, Some(0));

        // Unknown field in [inspect.budgets] is rejected by deny_unknown_fields.
        fs::write(
            &toml_path,
            r#"
[build]
entry = "web/src/routes"

[inspect.budgets]
unknown_metric = 123
"#,
        )
        .unwrap();
        assert!(matches!(
            KelvaConfig::load(&toml_path),
            Err(ConfigError::Parse { .. })
        ));

        // Negative float threshold is rejected.
        fs::write(
            &toml_path,
            r#"
[build]
entry = "web/src/routes"

[inspect.budgets]
lcp_ms = -10.0
"#,
        )
        .unwrap();
        assert!(matches!(
            KelvaConfig::load(&toml_path),
            Err(ConfigError::Invalid(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_budget_override_merges_and_validates() {
        let mut budgets = InspectBudgetsConfig {
            lcp_ms: Some(2500.0),
            console_errors: Some(2),
            ..InspectBudgetsConfig::default()
        };
        budgets.apply_cli_override("lcp_ms=1200.5").unwrap();
        budgets.apply_cli_override("console_errors=0").unwrap();
        budgets.apply_cli_override("max-wire-bytes=32768").unwrap();

        assert_eq!(budgets.lcp_ms, Some(1200.5));
        assert_eq!(budgets.console_errors, Some(0));
        assert_eq!(budgets.max_wire_bytes, Some(32768));

        assert!(budgets.apply_cli_override("not_a_metric=10").is_err());
        assert!(budgets.apply_cli_override("lcp_ms=-1").is_err());
        assert!(budgets.apply_cli_override("missing_equals").is_err());
    }
}
