use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use kelvac_ir::{ClientChunkEntry, ClientChunkKind, ClientRouteEntry, ClientSplitManifest};
use serde::Deserialize;

use crate::config::KelvaConfig;
use crate::inspect::record::{KelvaAttribution, ManifestInfo};

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetManifestFile {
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
    entries: HashMap<String, String>,
    #[serde(default)]
    chunks: HashMap<String, String>,
}

#[derive(Debug, Default)]
pub struct ProjectMapper {
    pub info: ManifestInfo,
    chunk_base: String,
    chunks_by_id: HashMap<String, ClientChunkEntry>,
    file_to_chunk_id: HashMap<String, String>,
    runtime_roles: HashMap<String, &'static str>,
    routes: Vec<ClientRouteEntry>,
    mount_attrs_by_chunk: HashMap<String, String>,
}

impl ProjectMapper {
    pub fn load_optional(config_path: &Path) -> Self {
        let mut mapper = Self {
            chunk_base: "/_kv/".to_owned(),
            ..Self::default()
        };

        let (base_dir, manifest_path) = if config_path.is_file() {
            match KelvaConfig::load(config_path) {
                Ok(cfg) => {
                    mapper.chunk_base = cfg.chunk_base;
                    (cfg.config_dir, Some(cfg.manifest_out))
                }
                Err(_) => (PathBuf::from("."), None),
            }
        } else {
            (PathBuf::from("."), None)
        };

        let kelva_manifest_path = manifest_path.filter(|p| p.is_file()).or_else(|| {
            let fallback = base_dir.join("gen/kelva-manifest.json");
            fallback.is_file().then_some(fallback)
        });

        if let Some(path) = kelva_manifest_path
            && let Ok(text) = fs::read_to_string(&path)
            && let Ok(manifest) = serde_json::from_str::<ClientSplitManifest>(&text)
        {
            mapper.info.kelva_manifest = Some(path.display().to_string());
            mapper.info.build_hash = Some(manifest.build_hash);
            mapper.chunk_base = manifest.chunk_base;
            for entry in manifest.entries {
                mapper.chunks_by_id.insert(entry.chunk_id.clone(), entry);
            }
            mapper.routes = manifest.routes;
        }

        let asset_manifest_path = ["web/dist/asset-manifest.json", "dist/asset-manifest.json"]
            .iter()
            .map(|rel| base_dir.join(rel))
            .find(|p| p.is_file());

        if let Some(path) = asset_manifest_path
            && let Ok(text) = fs::read_to_string(&path)
            && let Ok(asset) = serde_json::from_str::<AssetManifestFile>(&text)
        {
            mapper.info.asset_manifest = Some(path.display().to_string());
            if mapper.info.build_hash.is_none() {
                mapper.info.build_hash = asset.build_hash;
            }
            for (chunk_id, file) in asset.entries {
                mapper
                    .file_to_chunk_id
                    .insert(basename(&file).to_owned(), chunk_id);
            }
            for (chunk_id, file) in asset.chunks {
                mapper
                    .file_to_chunk_id
                    .insert(basename(&file).to_owned(), chunk_id);
            }
            if let Some(f) = asset.loader {
                mapper
                    .runtime_roles
                    .insert(basename(&f).to_owned(), "loader");
            }
            if let Some(f) = asset.nav {
                mapper.runtime_roles.insert(basename(&f).to_owned(), "nav");
            }
            if let Some(f) = asset.prefetch {
                mapper
                    .runtime_roles
                    .insert(basename(&f).to_owned(), "prefetch");
            }
            if let Some(f) = asset.prefetch_worker {
                mapper
                    .runtime_roles
                    .insert(basename(&f).to_owned(), "prefetch-worker");
            }
            if let Some(f) = asset.prefetch_sw {
                mapper
                    .runtime_roles
                    .insert(basename(&f).to_owned(), "prefetch-sw");
            }
            if let Some(f) = asset.style {
                mapper
                    .runtime_roles
                    .insert(basename(&f).to_owned(), "stylesheet");
            }
        }

        mapper
    }

    pub fn register_mount_attrs(&mut self, attrs: &[String]) {
        for raw in attrs {
            // Format: "<node_id>:<sym1,sym2>:<scope_id>[:<trigger>]"
            let trimmed = raw.trim();
            let mut parts = trimmed.splitn(4, ':');
            let _node_id = parts.next();
            let Some(syms_part) = parts.next() else {
                continue;
            };
            for sym in syms_part.split(',') {
                let sym = sym.trim();
                let chunk_id = sym.split('#').next().unwrap_or(sym);
                if !chunk_id.is_empty() {
                    self.mount_attrs_by_chunk
                        .insert(chunk_id.to_owned(), trimmed.to_owned());
                }
            }
        }
    }

    pub fn attribute_url(&self, url: &str) -> Option<KelvaAttribution> {
        let path_only = url_path_only(url);
        if path_only.starts_with("/_kv/rpc") {
            let rpc_name = path_only
                .strip_prefix("/_kv/rpc/")
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            return Some(KelvaAttribution {
                kind: "rpc".to_owned(),
                chunk_id: None,
                symbol: rpc_name,
                source_file: None,
                trigger: None,
                route: None,
                mount_attr: None,
                slot_id: None,
            });
        }

        let file = basename(path_only);
        if let Some(role) = self.runtime_roles.get(file) {
            return Some(KelvaAttribution {
                kind: (*role).to_owned(),
                chunk_id: None,
                symbol: None,
                source_file: None,
                trigger: None,
                route: None,
                mount_attr: None,
                slot_id: None,
            });
        }

        let chunk_id = self.file_to_chunk_id.get(file).cloned().or_else(|| {
            let stem = file.strip_suffix(".js").unwrap_or(file);
            if self.chunks_by_id.contains_key(stem) {
                Some(stem.to_owned())
            } else {
                None
            }
        });

        if let Some(cid) = chunk_id
            && let Some(entry) = self.chunks_by_id.get(&cid)
        {
            let mount_attr = self.mount_attrs_by_chunk.get(&cid).cloned();
            let trigger = mount_attr
                .as_deref()
                .and_then(parse_mount_trigger)
                .map(str::to_owned);
            return Some(KelvaAttribution {
                kind: chunk_kind_label(entry.kind).to_owned(),
                chunk_id: Some(entry.chunk_id.clone()),
                symbol: Some(entry.symbol.clone()),
                source_file: Some(entry.source_file.clone()),
                trigger,
                route: None,
                mount_attr,
                slot_id: None,
            });
        }

        // Fallback when no manifest is loaded: infer from public chunk naming or mount attrs.
        let stem = file.strip_suffix(".js").unwrap_or(file);
        if let Some(mount_attr) = self.mount_attrs_by_chunk.get(stem) {
            return Some(KelvaAttribution {
                kind: "mount_hook".to_owned(),
                chunk_id: Some(stem.to_owned()),
                symbol: None,
                source_file: None,
                trigger: parse_mount_trigger(mount_attr).map(str::to_owned),
                route: None,
                mount_attr: Some(mount_attr.clone()),
                slot_id: None,
            });
        }

        if path_only.starts_with(&self.chunk_base) {
            let role = if file.starts_with("loader") {
                "loader"
            } else if file.starts_with("nav") {
                "nav"
            } else if file.starts_with("prefetch-worker") {
                "prefetch-worker"
            } else if file.starts_with("prefetch-sw") {
                "prefetch-sw"
            } else if file == "prefetch-manifest.json" {
                "prefetch-manifest"
            } else if file.starts_with("prefetch") {
                "prefetch"
            } else {
                return None;
            };
            return Some(KelvaAttribution {
                kind: role.to_owned(),
                chunk_id: None,
                symbol: None,
                source_file: None,
                trigger: None,
                route: None,
                mount_attr: None,
                slot_id: None,
            });
        }

        None
    }

    pub fn attribute_slot(&self, route_path: &str, slot_id: &str) -> KelvaAttribution {
        let route = self.match_route(route_path);
        KelvaAttribution {
            kind: "async_slot".to_owned(),
            chunk_id: None,
            symbol: None,
            source_file: route.map(|r| r.source_file.clone()),
            trigger: None,
            route: route.map(|r| r.path.clone()),
            mount_attr: None,
            slot_id: Some(slot_id.to_owned()),
        }
    }

    fn match_route(&self, path: &str) -> Option<&ClientRouteEntry> {
        let clean = path.split(['?', '#']).next().unwrap_or(path);
        let segs: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();

        self.routes
            .iter()
            .filter_map(|route| {
                route_match_score(&route.path, route.not_found, clean, &segs)
                    .map(|score| (score, route))
            })
            .max_by_key(|(score, _)| *score)
            .map(|(_, route)| route)
    }
}

fn is_catch_all_segment(pat: &str) -> bool {
    pat.starts_with('*') || (pat.starts_with("[...") && pat.ends_with(']'))
}

fn is_dynamic_segment(pat: &str) -> bool {
    !is_catch_all_segment(pat)
        && (pat.starts_with(':') || (pat.starts_with('[') && pat.ends_with(']')))
}

/// Returns a comparable specificity tuple if `route_pattern` matches `segs` (`clean` path):
/// `(is_regular_route, exact_literal_path, not_catch_all, static_segment_count, dynamic_segment_count)`.
fn route_match_score(
    route_pattern: &str,
    not_found: bool,
    clean_path: &str,
    segs: &[&str],
) -> Option<(bool, bool, bool, usize, usize)> {
    let r_segs: Vec<&str> = route_pattern.split('/').filter(|s| !s.is_empty()).collect();
    let mut static_count = 0usize;
    let mut dynamic_count = 0usize;
    let mut idx = 0usize;

    for pat in &r_segs {
        if is_catch_all_segment(pat) {
            return Some((!not_found, false, false, static_count, dynamic_count));
        }
        let actual = *segs.get(idx)?;
        idx += 1;
        if is_dynamic_segment(pat) {
            dynamic_count += 1;
        } else if *pat == actual {
            static_count += 1;
        } else {
            return None;
        }
    }

    if idx != segs.len() {
        return None;
    }

    let exact_literal = dynamic_count == 0 && route_pattern == clean_path;
    Some((!not_found, exact_literal, true, static_count, dynamic_count))
}

const fn chunk_kind_label(kind: ClientChunkKind) -> &'static str {
    match kind {
        ClientChunkKind::LazyHandler => "lazy_handler",
        ClientChunkKind::MountHook => "mount_hook",
        ClientChunkKind::EffectHook => "effect_hook",
        ClientChunkKind::ComputedFn => "computed_fn",
        ClientChunkKind::StructuralBlock => "structural_block",
    }
}

fn parse_mount_trigger(mount_attr: &str) -> Option<&str> {
    let mut parts = mount_attr.splitn(4, ':');
    let _node_id = parts.next()?;
    let _syms = parts.next()?;
    let _scope_id = parts.next()?;
    let trig = parts.next()?.trim();
    match trig {
        "" => None,
        "0" | "visible" => Some("visible"),
        "1" | "load" | "eager" => Some("eager"),
        "2" | "idle" => Some("idle"),
        other => Some(other),
    }
}

fn url_path_only(url: &str) -> &str {
    let without_query = url.split('?').next().unwrap_or(url);
    if let Some(rest) = without_query
        .strip_prefix("http://")
        .or_else(|| without_query.strip_prefix("https://"))
    {
        match rest.find('/') {
            Some(idx) => &rest[idx..],
            None => "/",
        }
    } else {
        without_query
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route_entry(path: &str, source_file: &str) -> ClientRouteEntry {
        ClientRouteEntry {
            path: path.to_owned(),
            component: "Page".to_owned(),
            source_file: source_file.to_owned(),
            layouts: Vec::new(),
            layout_files: Vec::new(),
            component_files: Vec::new(),
            mount_chunks: Vec::new(),
            layout_chunks: Vec::new(),
            page_chunks: Vec::new(),
            stylesheets: Vec::new(),
            not_found: false,
        }
    }

    #[test]
    fn match_route_supports_catch_all_zero_one_and_multi_segments_with_specificity() {
        let mapper = ProjectMapper {
            routes: vec![
                route_entry("/docs/*slug", "routes/docs/[...slug].tsx"),
                route_entry("/docs/getting-started", "routes/docs/getting-started.tsx"),
                route_entry("/docs/:section", "routes/docs/[section].tsx"),
                route_entry("/files/[...path]", "routes/files/[...path].tsx"),
            ],
            ..ProjectMapper::default()
        };

        // Exact static route wins over dynamic and catch-all.
        assert_eq!(
            mapper
                .match_route("/docs/getting-started")
                .map(|r| r.source_file.as_str()),
            Some("routes/docs/getting-started.tsx")
        );

        // Single dynamic segment wins over catch-all for 1 trailing segment.
        assert_eq!(
            mapper
                .match_route("/docs/overview")
                .map(|r| r.source_file.as_str()),
            Some("routes/docs/[section].tsx")
        );

        // Catch-all `*slug` matches 0 trailing segments (`/docs`) and multiple trailing segments.
        assert_eq!(
            mapper.match_route("/docs").map(|r| r.source_file.as_str()),
            Some("routes/docs/[...slug].tsx")
        );
        assert_eq!(
            mapper
                .match_route("/docs/guides/ssr/streaming?tab=1#top")
                .map(|r| r.source_file.as_str()),
            Some("routes/docs/[...slug].tsx")
        );

        // Bracket catch-all `[...path]` matches 0, 1, and multiple trailing segments.
        assert_eq!(
            mapper.match_route("/files").map(|r| r.source_file.as_str()),
            Some("routes/files/[...path].tsx")
        );
        assert_eq!(
            mapper
                .match_route("/files/readme.md")
                .map(|r| r.source_file.as_str()),
            Some("routes/files/[...path].tsx")
        );
        assert_eq!(
            mapper
                .match_route("/files/a/b/c.txt")
                .map(|r| r.source_file.as_str()),
            Some("routes/files/[...path].tsx")
        );

        // attribute_slot resolves catch-all route attribution cleanly.
        let slot_attr = mapper.attribute_slot("/docs/guides/plugins", "2");
        assert_eq!(slot_attr.route.as_deref(), Some("/docs/*slug"));
        assert_eq!(
            slot_attr.source_file.as_deref(),
            Some("routes/docs/[...slug].tsx")
        );
        assert_eq!(slot_attr.slot_id.as_deref(), Some("2"));
    }
}
