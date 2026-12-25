use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
#[cfg(debug_assertions)]
use std::time::SystemTime;

use serde::Deserialize;

use crate::assets::AssetConfig;
use crate::head::write_script_body_safe;
use crate::ssr::{SsrContext, write_escaped};
use crate::transport::dispatch::DocumentAssets;

const MANIFEST_FILE: &str = "asset-manifest.json";

#[derive(Debug)]
struct CachedHeadEntry {
    asset_base: String,
    stylesheet: Option<String>,
    extra_stylesheets: Vec<String>,
    loader: String,
    nav: Option<String>,
    prefetch: Option<String>,
    build_hash: u32,
    events: String,
    preloads: Vec<String>,
    html: Vec<u8>,
}

impl CachedHeadEntry {
    fn matches(&self, assets: &DocumentAssets<'_>) -> bool {
        self.build_hash == assets.build_hash
            && self.asset_base == assets.config.asset_base()
            && self.loader == assets.loader
            && self.events == assets.events
            && self.stylesheet.as_deref() == assets.stylesheet
            && self.nav.as_deref() == assets.nav
            && self.prefetch.as_deref() == assets.prefetch
            && self.extra_stylesheets.len() == assets.extra_stylesheets.len()
            && self.preloads.len() == assets.preloads.len()
            && self
                .extra_stylesheets
                .iter()
                .zip(assets.extra_stylesheets)
                .all(|(a, b)| a == b)
            && self
                .preloads
                .iter()
                .zip(assets.preloads)
                .all(|(a, b)| a == b)
    }
}

#[derive(Debug, Default)]
struct HeadCache {
    no_route: Vec<CachedHeadEntry>,
    by_route: HashMap<String, Vec<CachedHeadEntry>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedManifest {
    #[serde(default)]
    protocol_version: Option<u16>,
    #[serde(default)]
    build_hash: Option<u32>,
    #[serde(default)]
    loader: Option<String>,
    #[serde(default)]
    nav: Option<String>,
    #[serde(default)]
    prefetch: Option<String>,
    #[serde(default)]
    prefetch_worker: Option<String>,
    #[serde(default)]
    prefetch_sw: Option<String>,
    #[serde(default)]
    style: Option<String>,
    #[serde(default)]
    stylesheets: Vec<String>,
    #[serde(default)]
    entries: HashMap<String, String>,
    #[serde(default)]
    chunks: HashMap<String, String>,
    #[serde(default)]
    deps: HashMap<String, Vec<String>>,
    #[serde(default)]
    route_mounts: HashMap<String, Vec<String>>,
    #[serde(default)]
    route_stylesheets: HashMap<String, Vec<String>>,
    #[serde(default)]
    inline_css: HashMap<String, String>,
    #[serde(default)]
    inline_loader: Option<String>,
    #[serde(default)]
    assets: HashMap<String, String>,
    #[serde(skip)]
    head_cache: RwLock<HeadCache>,
}

impl ParsedManifest {
    pub(crate) fn resolve_entry(&self, spec: &str) -> Option<&str> {
        let trimmed = spec.trim_start_matches('/');
        if let Some(mapped) = self.entries.get(trimmed) {
            return Some(mapped.as_str());
        }
        let logical = match trimmed {
            "loader.js" | "loader" => Some("loader"),
            "nav.js" | "nav" => Some("nav"),
            "prefetch.js" | "prefetch" => Some("prefetch"),
            "prefetch-worker.js" | "prefetchWorker" => Some("prefetchWorker"),
            "prefetch-sw.js" | "prefetchSw" => Some("prefetchSw"),
            "style.css" | "style" => Some("style"),
            _ => None,
        };
        if let Some(key) = logical {
            if let Some(mapped) = self.entries.get(key) {
                return Some(mapped.as_str());
            }
            match key {
                "loader" => return self.loader.as_deref(),
                "nav" => return self.nav.as_deref(),
                "prefetch" => return self.prefetch.as_deref(),
                "prefetchWorker" => return self.prefetch_worker.as_deref(),
                "prefetchSw" => return self.prefetch_sw.as_deref(),
                "style" => return self.style.as_deref(),
                _ => {}
            }
        }
        if let Some(mapped) = self.assets.get(trimmed) {
            return Some(mapped.as_str());
        }
        let chunk_key = trimmed.strip_suffix(".js").unwrap_or(trimmed);
        self.chunks.get(chunk_key).map(String::as_str)
    }

    pub(crate) fn route_stylesheets(&self, route_path: &str) -> Option<&[String]> {
        self.route_stylesheets.get(route_path).map(Vec::as_slice)
    }

    pub(crate) fn inline_loader(&self) -> Option<&str> {
        self.inline_loader.as_deref().filter(|s| !s.is_empty())
    }

    pub(crate) fn external_stylesheet_urls(
        &self,
        config: &AssetConfig,
        route_path: Option<&str>,
    ) -> Vec<String> {
        let mut urls = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |spec: &str| {
            let resolved_name = self
                .resolve_entry(spec)
                .unwrap_or(spec)
                .trim_start_matches('/');
            if self.inline_css.contains_key(resolved_name) || self.inline_css.contains_key(spec) {
                return;
            }
            let href = resolve_asset_url_with_snapshot(config, Some(self), spec);
            if seen.insert(href.clone()) {
                urls.push(href);
            }
        };

        if let Some(style) = self.style.as_deref() {
            push(style);
        }
        for style in &self.stylesheets {
            push(style);
        }
        if let Some(path) = route_path
            && let Some(route_styles) = self.route_stylesheets.get(path)
        {
            for style in route_styles {
                push(style);
            }
        }
        urls
    }

    fn is_loaded(&self) -> bool {
        self.protocol_version.is_some()
            || self.build_hash.is_some()
            || self.loader.is_some()
            || !self.entries.is_empty()
    }

    pub(crate) fn route_preloads(&self, route_path: Option<&str>) -> Vec<String> {
        self.route_preloads_with_hash(route_path, 0)
    }

    pub(crate) fn route_preloads_with_hash(
        &self,
        route_path: Option<&str>,
        build_hash: u32,
    ) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut push_unique = |file: &str| {
            let trimmed = file.trim_start_matches('/');
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                out.push(trimmed.to_owned());
            }
        };

        if let Some(loader_deps) = self.deps.get("loader") {
            for dep in loader_deps {
                push_unique(dep);
            }
        }

        if let Some(path) = route_path
            && let Some(mounts) = self.route_mounts.get(path)
        {
            for chunk_id in mounts {
                let file = self
                    .chunks
                    .get(chunk_id)
                    .map_or(chunk_id.as_str(), String::as_str);
                let mut rel = if Path::new(file)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("js"))
                {
                    file.to_owned()
                } else {
                    format!("{file}.js")
                };
                if build_hash != 0 && !rel.contains('?') {
                    let _ = write!(rel, "?v={build_hash}");
                }
                push_unique(&rel);
                if let Some(chunk_deps) = self.deps.get(chunk_id) {
                    for dep in chunk_deps {
                        push_unique(dep);
                    }
                }
            }
        }

        out
    }

    pub(crate) fn write_document_head_assets(
        &self,
        ctx: &mut SsrContext,
        assets: &DocumentAssets<'_>,
    ) {
        let effective_route = assets.route_path.filter(|path| {
            self.route_mounts.contains_key(*path) || self.route_stylesheets.contains_key(*path)
        });

        if let Ok(cache) = self.head_cache.read() {
            let bucket = match effective_route {
                Some(route) => cache.by_route.get(route).map(Vec::as_slice),
                None => Some(cache.no_route.as_slice()),
            };
            if let Some(entries) = bucket
                && let Some(entry) = entries.iter().find(|entry| entry.matches(assets))
            {
                ctx.write_raw(&entry.html);
                return;
            }
        }

        let html = build_head_assets(Some(self), assets);
        ctx.write_raw(&html);

        if let Ok(mut cache) = self.head_cache.write() {
            let bucket = match effective_route {
                Some(route) => cache.by_route.entry(route.to_owned()).or_default(),
                None => &mut cache.no_route,
            };
            if !bucket.iter().any(|entry| entry.matches(assets)) {
                bucket.push(CachedHeadEntry {
                    asset_base: assets.config.asset_base().to_owned(),
                    stylesheet: assets.stylesheet.map(str::to_owned),
                    extra_stylesheets: assets
                        .extra_stylesheets
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect(),
                    loader: assets.loader.to_owned(),
                    nav: assets.nav.map(str::to_owned),
                    prefetch: assets.prefetch.map(str::to_owned),
                    build_hash: assets.build_hash,
                    events: assets.events.to_owned(),
                    preloads: assets.preloads.iter().map(|s| (*s).to_owned()).collect(),
                    html,
                });
            }
        }
    }
}

pub(crate) fn build_head_assets(
    snap: Option<&ParsedManifest>,
    assets: &DocumentAssets<'_>,
) -> Vec<u8> {
    let mut html = Vec::with_capacity(512);
    let mut emitted_styles = HashSet::new();

    if let Some(origin) = assets.config.external_origin() {
        html.extend_from_slice(b"<link rel=\"preconnect\" href=\"");
        write_escaped(&mut html, origin);
        html.extend_from_slice(b"\" crossorigin>");
    }

    let resolve_url = |spec: &str| resolve_asset_url_with_snapshot(assets.config, snap, spec);
    let mut emit_stylesheet = |spec: &str| {
        let resolved_name = snap
            .and_then(|m| m.resolve_entry(spec))
            .unwrap_or(spec)
            .trim_start_matches('/');
        let inline_css = snap.and_then(|m| {
            m.inline_css
                .get(resolved_name)
                .or_else(|| m.inline_css.get(spec))
        });
        if let Some(css) = inline_css {
            let key = format!("inline:{resolved_name}");
            if emitted_styles.insert(key) {
                html.extend_from_slice(b"<style>");
                html.extend_from_slice(css.as_bytes());
                html.extend_from_slice(b"</style>");
            }
            return;
        }
        let href = resolve_url(spec);
        if emitted_styles.insert(href.clone()) {
            html.extend_from_slice(b"<link rel=\"stylesheet\" href=\"");
            write_escaped(&mut html, &href);
            html.extend_from_slice(b"\" fetchpriority=\"high\">");
        }
    };

    if let Some(style) = assets.stylesheet {
        emit_stylesheet(style);
    }
    if let Some(manifest) = snap {
        for style in &manifest.stylesheets {
            emit_stylesheet(style);
        }
    }
    for style in assets.extra_stylesheets {
        emit_stylesheet(style);
    }
    if let Some(manifest) = snap
        && let Some(route_path) = assets.route_path
        && let Some(route_styles) = manifest.route_stylesheets.get(route_path)
    {
        for style in route_styles {
            emit_stylesheet(style);
        }
    }

    let crossorigin = assets.config.crossorigin_attr();
    let inline_loader = snap
        .and_then(|m| m.inline_loader.as_deref())
        .filter(|s| !s.is_empty());
    let mut preloaded_urls = HashSet::new();

    let loader_url = if inline_loader.is_none() {
        let url = resolve_url(assets.loader);
        preloaded_urls.insert(url.clone());

        html.extend_from_slice(b"<link rel=\"modulepreload\" href=\"");
        write_escaped(&mut html, &url);
        html.extend_from_slice(b"\"");
        html.extend_from_slice(crossorigin.as_bytes());
        html.extend_from_slice(b">");
        Some(url)
    } else {
        None
    };

    if let Some(manifest) = snap {
        for rel in manifest.route_preloads_with_hash(assets.route_path, assets.build_hash) {
            let href = assets.config.url_for(&rel);
            if preloaded_urls.insert(href.clone()) {
                html.extend_from_slice(b"<link rel=\"modulepreload\" href=\"");
                write_escaped(&mut html, &href);
                html.extend_from_slice(b"\"");
                html.extend_from_slice(crossorigin.as_bytes());
                html.extend_from_slice(b">");
            }
        }
    }
    for spec in assets.preloads {
        let href = resolve_url(spec);
        if preloaded_urls.insert(href.clone()) {
            html.extend_from_slice(b"<link rel=\"modulepreload\" href=\"");
            write_escaped(&mut html, &href);
            html.extend_from_slice(b"\"");
            html.extend_from_slice(crossorigin.as_bytes());
            html.extend_from_slice(b">");
        }
    }

    let nav_url = assets.nav.and_then(|spec| {
        if let Some(manifest) = snap
            && manifest.is_loaded()
            && !spec.starts_with("http://")
            && !spec.starts_with("https://")
            && !spec.starts_with("//")
            && manifest.resolve_entry(spec).is_none()
        {
            return None;
        }
        Some(resolve_url(spec))
    });

    if let Some(code) = inline_loader {
        html.extend_from_slice(b"<script type=\"module\" data-kv-base=\"");
        write_escaped(&mut html, assets.config.asset_base());
        html.extend_from_slice(b"\" data-kv-hash=\"");
        kelva_kbp::format::write_u32(&mut html, assets.build_hash);
        html.extend_from_slice(b"\"");
        if !assets.events.is_empty() {
            html.extend_from_slice(b" data-kv-ev=\"");
            write_escaped(&mut html, assets.events);
            html.extend_from_slice(b"\"");
        }
        if let Some(ref url) = nav_url {
            html.extend_from_slice(b" data-kv-nav=\"");
            write_escaped(&mut html, url);
            html.extend_from_slice(b"\"");
        }
        html.extend_from_slice(b">");
        write_script_body_safe(&mut html, code);
        html.extend_from_slice(b"</script>");
    } else if let Some(ref loader_url) = loader_url {
        html.extend_from_slice(b"<script type=\"module\" src=\"");
        write_escaped(&mut html, loader_url);
        html.extend_from_slice(b"\" data-kv-base=\"");
        write_escaped(&mut html, assets.config.asset_base());
        html.extend_from_slice(b"\" data-kv-hash=\"");
        kelva_kbp::format::write_u32(&mut html, assets.build_hash);
        html.extend_from_slice(b"\"");
        if !assets.events.is_empty() {
            html.extend_from_slice(b" data-kv-ev=\"");
            write_escaped(&mut html, assets.events);
            html.extend_from_slice(b"\"");
        }
        if let Some(ref url) = nav_url {
            html.extend_from_slice(b" data-kv-nav=\"");
            write_escaped(&mut html, url);
            html.extend_from_slice(b"\"");
        }
        html.extend_from_slice(crossorigin.as_bytes());
        html.extend_from_slice(b" async></script>");
    }

    if let Some(prefetch) = assets.prefetch {
        let prefetch_url = resolve_url(prefetch);
        html.extend_from_slice(b"<script type=\"module\" src=\"");
        write_escaped(&mut html, &prefetch_url);
        html.extend_from_slice(b"\"");
        html.extend_from_slice(crossorigin.as_bytes());
        html.extend_from_slice(b" defer fetchpriority=\"low\"></script>");
    }

    html
}

pub(crate) fn resolve_asset_url_with_snapshot(
    config: &AssetConfig,
    snap: Option<&ParsedManifest>,
    spec: &str,
) -> String {
    if spec.starts_with("http://") || spec.starts_with("https://") || spec.starts_with("//") {
        return spec.to_owned();
    }
    if let Some(manifest) = snap
        && let Some(resolved) = manifest.resolve_entry(spec)
    {
        return config.url_for(resolved);
    }
    config.url_for(spec)
}

#[cfg(debug_assertions)]
#[derive(Debug, Default)]
struct CachedFileManifest {
    mtime: Option<SystemTime>,
    manifest: Arc<ParsedManifest>,
}

#[derive(Debug)]
enum ManifestSource {
    Static(Arc<ParsedManifest>),
    #[cfg(debug_assertions)]
    File {
        path: PathBuf,
        cache: RwLock<CachedFileManifest>,
    },
}

#[derive(Debug, Clone)]
pub struct AssetManifest {
    source: Arc<ManifestSource>,
}

impl Default for AssetManifest {
    fn default() -> Self {
        Self::empty()
    }
}

impl AssetManifest {
    pub fn empty() -> Self {
        Self {
            source: Arc::new(ManifestSource::Static(Arc::new(ParsedManifest::default()))),
        }
    }

    pub fn from_json_bytes(bytes: &[u8]) -> Option<Self> {
        let parsed = parse_manifest_bytes(bytes)?;
        Some(Self {
            source: Arc::new(ManifestSource::Static(Arc::new(parsed))),
        })
    }

    pub fn from_embedded(files: &'static [(&'static str, &'static [u8])]) -> Self {
        files
            .binary_search_by_key(&MANIFEST_FILE, |(path, _)| *path)
            .ok()
            .and_then(|idx| Self::from_json_bytes(files[idx].1))
            .unwrap_or_else(Self::empty)
    }

    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        let path = dir.into().join(MANIFEST_FILE);
        #[cfg(debug_assertions)]
        {
            let initial = load_file_manifest(&path);
            Self {
                source: Arc::new(ManifestSource::File {
                    path,
                    cache: RwLock::new(initial),
                }),
            }
        }
        #[cfg(not(debug_assertions))]
        {
            let parsed = load_parsed_manifest(&path);
            Self {
                source: Arc::new(ManifestSource::Static(Arc::new(parsed))),
            }
        }
    }

    pub(crate) fn snapshot(&self) -> Arc<ParsedManifest> {
        match self.source.as_ref() {
            ManifestSource::Static(parsed) => Arc::clone(parsed),
            #[cfg(debug_assertions)]
            ManifestSource::File { path, cache } => {
                let current_mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
                if let Ok(guard) = cache.read()
                    && guard.mtime == current_mtime
                {
                    return Arc::clone(&guard.manifest);
                }
                let updated = load_file_manifest_with_mtime(path, current_mtime);
                let result = Arc::clone(&updated.manifest);
                if let Ok(mut guard) = cache.write() {
                    *guard = updated;
                }
                result
            }
        }
    }

    pub fn protocol_version(&self) -> Option<u16> {
        self.snapshot().protocol_version
    }

    pub fn build_hash(&self) -> Option<u32> {
        self.snapshot().build_hash
    }

    pub fn resolve_entry(&self, spec: &str) -> Option<String> {
        let snap = self.snapshot();
        snap.resolve_entry(spec).map(str::to_owned)
    }

    pub fn route_preloads(&self, route_path: Option<&str>) -> Vec<String> {
        let snap = self.snapshot();
        snap.route_preloads(route_path)
    }
}

fn parse_manifest_bytes(bytes: &[u8]) -> Option<ParsedManifest> {
    let parsed: ParsedManifest = serde_json::from_slice(bytes).ok()?;
    if let Some(version) = parsed.protocol_version
        && version != kelva_kbp::WIRE_VERSION
    {
        eprintln!(
            "kelva: asset-manifest.json protocolVersion {version} does not match expected {}",
            kelva_kbp::WIRE_VERSION
        );
        return None;
    }
    Some(parsed)
}

fn load_parsed_manifest(path: &Path) -> ParsedManifest {
    fs::read(path)
        .ok()
        .and_then(|bytes| parse_manifest_bytes(&bytes))
        .unwrap_or_default()
}

#[cfg(debug_assertions)]
fn load_file_manifest(path: &Path) -> CachedFileManifest {
    let mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
    load_file_manifest_with_mtime(path, mtime)
}

#[cfg(debug_assertions)]
fn load_file_manifest_with_mtime(path: &Path, mtime: Option<SystemTime>) -> CachedFileManifest {
    CachedFileManifest {
        mtime,
        manifest: Arc::new(load_parsed_manifest(path)),
    }
}
