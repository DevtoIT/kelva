use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use kelvac_ir::IrRouteParam;

use crate::diag::FrontendDiagnostic;

#[derive(Debug, Clone)]
pub(crate) struct DiscoveredLayout {
    pub(crate) rel_file: String,
    pub(crate) abs_file: PathBuf,
    pub(crate) params: Vec<IrRouteParam>,
}

#[derive(Debug, Clone)]
pub(crate) struct DiscoveredRoute {
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) abs_file: PathBuf,
    pub(crate) not_found: bool,
    pub(crate) layouts: Vec<DiscoveredLayout>,
    pub(crate) params: Vec<IrRouteParam>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DiscoveredRoutes {
    pub(crate) routes: Vec<DiscoveredRoute>,
    pub(crate) layouts: Vec<DiscoveredLayout>,
}

#[derive(Debug, Clone)]
struct ScannedDir {
    catch_all_error: Option<String>,
    layout: Option<DiscoveredLayout>,
    layout_reset: Option<DiscoveredLayout>,
    named_layouts: HashMap<String, DiscoveredLayout>,
}

#[derive(Debug, Clone)]
struct DiscoveredPage {
    rel_dir: String,
    rel_file: String,
    abs_file: PathBuf,
    url_path: String,
    collision_key: String,
    layout_name: Option<String>,
    not_found: bool,
    params: Vec<IrRouteParam>,
}

pub(crate) fn discover_routes(
    routes_dir: &Path,
) -> Result<DiscoveredRoutes, Vec<FrontendDiagnostic>> {
    if !routes_dir.is_dir() {
        return Err(vec![FrontendDiagnostic::file_error(
            to_posix_path(routes_dir),
            "E0101",
            format!("routes directory not found: {}", routes_dir.display()),
        )]);
    }

    let mut dirs: HashMap<String, ScannedDir> = HashMap::new();
    let mut pages: Vec<DiscoveredPage> = Vec::new();
    let mut diagnostics: Vec<FrontendDiagnostic> = Vec::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();

    walk_dir(
        routes_dir,
        "",
        &mut visited_dirs,
        &mut dirs,
        &mut pages,
        &mut diagnostics,
    );

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    let mut page_collisions: HashMap<String, String> = HashMap::new();
    let mut not_found_collisions: HashMap<String, String> = HashMap::new();
    let mut resolved: Vec<DiscoveredRoute> = Vec::new();

    for page in &pages {
        if let Some(dir) = dirs.get(&page.rel_dir)
            && let Some(err) = &dir.catch_all_error
        {
            diagnostics.push(FrontendDiagnostic::file_error(
                to_posix_path(&page.abs_file),
                "E0101",
                format!("invalid route \"{}\": {err}", page.rel_file),
            ));
            continue;
        }

        let collision_map = if page.not_found {
            &mut not_found_collisions
        } else {
            &mut page_collisions
        };

        if let Some(existing) = collision_map.get(&page.collision_key) {
            let kind = if page.not_found { "404 route" } else { "route" };
            diagnostics.push(FrontendDiagnostic::file_error(
                to_posix_path(&page.abs_file),
                "E0101",
                format!(
                    "duplicate {kind} for path \"{}\": \"{existing}\" collides with \"{}\"",
                    page.url_path, page.rel_file
                ),
            ));
            continue;
        }
        collision_map.insert(page.collision_key.clone(), page.rel_file.clone());

        let layouts = match &page.layout_name {
            Some(name) => {
                if let Some(layout) = resolve_named_layout(&dirs, &page.rel_dir, name) {
                    vec![layout]
                } else {
                    let dir_label = if page.rel_dir.is_empty() {
                        "."
                    } else {
                        &page.rel_dir
                    };
                    diagnostics.push(FrontendDiagnostic::file_error(
                        to_posix_path(&page.abs_file),
                        "E0101",
                        format!(
                            "route \"{}\" references named layout \"@{name}\", but no \"layout-{name}.tsx\" was found in \"{dir_label}\" or any ancestor directory",
                            page.rel_file
                        ),
                    ));
                    continue;
                }
            }
            None => resolve_default_layout_chain(&dirs, &page.rel_dir),
        };

        let id = if page.not_found {
            format!("404:{}", page.rel_file)
        } else {
            format!("page:{}", page.rel_file)
        };

        resolved.push(DiscoveredRoute {
            id,
            path: page.url_path.clone(),
            abs_file: page.abs_file.clone(),
            not_found: page.not_found,
            layouts,
            params: page.params.clone(),
        });
    }

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    resolved.sort_by(|a, b| a.not_found.cmp(&b.not_found).then_with(|| a.id.cmp(&b.id)));

    let mut unique_layouts: BTreeMap<String, DiscoveredLayout> = BTreeMap::new();
    for route in &resolved {
        for layout in &route.layouts {
            unique_layouts
                .entry(layout.rel_file.clone())
                .or_insert_with(|| layout.clone());
        }
    }

    Ok(DiscoveredRoutes {
        routes: resolved,
        layouts: unique_layouts.into_values().collect(),
    })
}

fn walk_dir(
    abs_dir: &Path,
    rel_dir: &str,
    visited_dirs: &mut HashSet<PathBuf>,
    dirs: &mut HashMap<String, ScannedDir>,
    pages: &mut Vec<DiscoveredPage>,
    diagnostics: &mut Vec<FrontendDiagnostic>,
) {
    let canon_dir = fs::canonicalize(abs_dir).unwrap_or_else(|_| abs_dir.to_path_buf());
    if !visited_dirs.insert(canon_dir.clone()) {
        diagnostics.push(FrontendDiagnostic::file_error(
            to_posix_path(abs_dir),
            "E0101",
            format!(
                "symlink cycle detected in routes directory: {}",
                abs_dir.display()
            ),
        ));
        return;
    }

    let (url_path, collision_key, params, catch_all_error) = analyze_dir_segments(rel_dir);
    let mut scanned = ScannedDir {
        catch_all_error,
        layout: None,
        layout_reset: None,
        named_layouts: HashMap::new(),
    };

    let read_dir = match fs::read_dir(abs_dir) {
        Ok(rd) => rd,
        Err(err) => {
            diagnostics.push(FrontendDiagnostic::file_error(
                to_posix_path(abs_dir),
                "E0101",
                format!("failed to read directory {}: {err}", abs_dir.display()),
            ));
            return;
        }
    };

    let mut entries: Vec<(String, PathBuf, bool)> = Vec::new();
    for entry in read_dir {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let is_dir = path.is_dir();
        entries.push((name, path, is_dir));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, abs_entry, is_dir) in entries {
        let rel_entry = if rel_dir.is_empty() {
            name.clone()
        } else {
            format!("{rel_dir}/{name}")
        };

        if is_dir {
            walk_dir(
                &abs_entry,
                &rel_entry,
                visited_dirs,
                dirs,
                pages,
                diagnostics,
            );
            continue;
        }

        if !Path::new(&name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tsx") || ext.eq_ignore_ascii_case("mdx"))
        {
            continue;
        }

        if name == "layout.tsx" {
            scanned.layout = Some(DiscoveredLayout {
                rel_file: rel_entry,
                abs_file: abs_entry,
                params: params.clone(),
            });
            continue;
        }

        if name == "layout!.tsx" {
            scanned.layout_reset = Some(DiscoveredLayout {
                rel_file: rel_entry,
                abs_file: abs_entry,
                params: params.clone(),
            });
            continue;
        }

        if let Some(layout_name) = parse_named_layout(&name) {
            scanned.named_layouts.insert(
                layout_name.to_owned(),
                DiscoveredLayout {
                    rel_file: rel_entry,
                    abs_file: abs_entry,
                    params: params.clone(),
                },
            );
            continue;
        }

        let page_kind = if name == "index.tsx" || name == "index.mdx" {
            Some((None, false))
        } else if let Some(layout_name) = parse_named_index(&name) {
            Some((Some(layout_name.to_owned()), false))
        } else if name == "404.tsx" || name == "404.mdx" {
            Some((None, true))
        } else {
            None
        };

        if let Some((layout_name, not_found)) = page_kind {
            pages.push(DiscoveredPage {
                rel_dir: rel_dir.to_owned(),
                rel_file: rel_entry,
                abs_file: abs_entry,
                url_path: url_path.clone(),
                collision_key: collision_key.clone(),
                layout_name,
                not_found,
                params: params.clone(),
            });
        }
    }

    if scanned.layout.is_some() && scanned.layout_reset.is_some() {
        let dir_label = if rel_dir.is_empty() { "." } else { rel_dir };
        diagnostics.push(FrontendDiagnostic::file_error(
            to_posix_path(abs_dir),
            "E0101",
            format!(
                "ambiguous layout files in \"{dir_label}\": cannot define both \"layout.tsx\" and \"layout!.tsx\""
            ),
        ));
    }

    dirs.insert(rel_dir.to_owned(), scanned);
    visited_dirs.remove(&canon_dir);
}

fn parse_named_layout(filename: &str) -> Option<&str> {
    let rest = filename.strip_prefix("layout-")?.strip_suffix(".tsx")?;
    if rest.is_empty() || rest.contains(['/', '@', '!']) {
        return None;
    }
    Some(rest)
}

fn parse_named_index(filename: &str) -> Option<&str> {
    let after_prefix = filename.strip_prefix("index@")?;
    let rest = after_prefix
        .strip_suffix(".tsx")
        .or_else(|| after_prefix.strip_suffix(".mdx"))?;
    if rest.is_empty() || rest.contains(['/', '@', '!']) {
        return None;
    }
    Some(rest)
}

fn analyze_dir_segments(rel_dir: &str) -> (String, String, Vec<IrRouteParam>, Option<String>) {
    if rel_dir.is_empty() {
        return ("/".to_owned(), "/".to_owned(), Vec::new(), None);
    }

    let mut url_segments: Vec<String> = Vec::new();
    let mut collision_segments: Vec<String> = Vec::new();
    let mut params: Vec<IrRouteParam> = Vec::new();
    let mut seen_params: HashSet<&str> = HashSet::new();
    let mut seen_catch_all: Option<&str> = None;
    let mut route_error: Option<String> = None;

    for segment in rel_dir.split('/') {
        if segment.starts_with('(') && segment.ends_with(')') && segment.len() > 2 {
            continue;
        }
        if let Some(prev) = seen_catch_all {
            route_error = Some(format!(
                "catch-all segment \"{prev}\" must be the final URL segment (found \"{segment}\" after it)"
            ));
        }
        if let Some(inner) = segment
            .strip_prefix("[...")
            .and_then(|s| s.strip_suffix(']'))
            && !inner.is_empty()
            && !inner.contains(['/', '[', ']'])
        {
            if !seen_params.insert(inner) {
                route_error = Some(format!("duplicate route parameter \"{inner}\""));
            }
            seen_catch_all = Some(segment);
            url_segments.push(format!("*{inner}"));
            collision_segments.push("*".to_owned());
            params.push(IrRouteParam {
                name: inner.to_owned(),
                catch_all: true,
            });
            continue;
        }
        if let Some(inner) = segment.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            && !inner.is_empty()
            && !inner.starts_with("...")
            && !inner.contains(['/', '[', ']'])
        {
            if !seen_params.insert(inner) {
                route_error = Some(format!("duplicate route parameter \"{inner}\""));
            }
            url_segments.push(format!(":{inner}"));
            collision_segments.push(":".to_owned());
            params.push(IrRouteParam {
                name: inner.to_owned(),
                catch_all: false,
            });
            continue;
        }
        url_segments.push(segment.to_owned());
        collision_segments.push(segment.to_owned());
    }

    let url_path = if url_segments.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", url_segments.join("/"))
    };
    let collision_key = if collision_segments.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", collision_segments.join("/"))
    };
    (url_path, collision_key, params, route_error)
}

fn parent_rel_dir(rel_dir: &str) -> Option<&str> {
    if rel_dir.is_empty() {
        return None;
    }
    match rel_dir.rfind('/') {
        Some(idx) => Some(&rel_dir[..idx]),
        None => Some(""),
    }
}

fn resolve_default_layout_chain(
    dirs: &HashMap<String, ScannedDir>,
    rel_dir: &str,
) -> Vec<DiscoveredLayout> {
    let mut chain = Vec::new();
    let mut cursor = Some(rel_dir);
    while let Some(cur) = cursor {
        if let Some(dir) = dirs.get(cur) {
            if let Some(reset) = &dir.layout_reset {
                chain.push(reset.clone());
                break;
            }
            if let Some(layout) = &dir.layout {
                chain.push(layout.clone());
            }
        }
        cursor = parent_rel_dir(cur);
    }
    chain.reverse();
    chain
}

fn resolve_named_layout(
    dirs: &HashMap<String, ScannedDir>,
    rel_dir: &str,
    layout_name: &str,
) -> Option<DiscoveredLayout> {
    let mut cursor = Some(rel_dir);
    while let Some(cur) = cursor {
        if let Some(dir) = dirs.get(cur)
            && let Some(found) = dir.named_layouts.get(layout_name)
        {
            return Some(found.clone());
        }
        cursor = parent_rel_dir(cur);
    }
    None
}

pub(crate) fn to_posix_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
