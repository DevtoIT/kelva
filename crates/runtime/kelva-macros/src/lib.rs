use std::collections::HashSet;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use proc_macro::{Delimiter, TokenStream, TokenTree};

#[proc_macro_attribute]
pub fn action(attr: TokenStream, item: TokenStream) -> TokenStream {
    if attr.into_iter().next().is_some() {
        return compile_error("#[action] does not accept arguments");
    }
    if !is_fn_item(&item) {
        return compile_error("#[action] can only be applied to a function");
    }
    item
}

#[proc_macro]
pub fn embed_dir(input: TokenStream) -> TokenStream {
    match expand_embed_dir(input) {
        Ok(tokens) => tokens,
        Err(msg) => compile_error(&msg),
    }
}

fn compile_error(msg: &str) -> TokenStream {
    format!("::core::compile_error!({msg:?})")
        .parse()
        .expect("valid compile_error! token stream")
}

fn is_fn_item(item: &TokenStream) -> bool {
    let mut iter = item.clone().into_iter().peekable();

    loop {
        match iter.peek() {
            Some(TokenTree::Punct(p)) if p.as_char() == '#' => {
                iter.next();
                if matches!(iter.peek(), Some(TokenTree::Punct(b)) if b.as_char() == '!') {
                    iter.next();
                }
                if !matches!(iter.next(), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Bracket)
                {
                    return false;
                }
            }
            Some(TokenTree::Ident(id)) => {
                let s = id.to_string();
                match s.as_str() {
                    "fn" => return true,
                    "pub" => {
                        iter.next();
                        if matches!(iter.peek(), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
                        {
                            iter.next();
                        }
                    }
                    "default" | "const" | "async" | "unsafe" => {
                        iter.next();
                    }
                    "extern" => {
                        iter.next();
                        if matches!(iter.peek(), Some(TokenTree::Literal(_))) {
                            iter.next();
                        }
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
    }
}

fn expand_embed_dir(input: TokenStream) -> Result<TokenStream, String> {
    let rel_dir = unwrap_single_literal(input)?;
    let manifest_dir = env::var("CARGO_MANIFEST_DIR")
        .map_err(|_| "CARGO_MANIFEST_DIR is not set during embed_dir! expansion".to_owned())?;
    let raw_root = Path::new(&manifest_dir).join(&rel_dir);
    let root = fs::canonicalize(&raw_root).map_err(|err| {
        format!(
            "embed_dir! could not access directory '{}': {err}",
            raw_root.display()
        )
    })?;
    if !root.is_dir() {
        return Err(format!(
            "embed_dir! path '{}' is not a directory",
            root.display()
        ));
    }

    let mut entries = Vec::new();
    let mut visited_dirs = HashSet::new();
    visited_dirs.insert(root.clone());
    collect_files(&root, &root, "", &mut visited_dirs, &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = String::from("{ const __KELVA_EMBEDDED: &[(&str, &[u8])] = &[");
    for (rel, abs) in &entries {
        let _ = write!(out, "({rel:?}, ::core::include_bytes!({abs:?}) as &[u8]),");
    }
    out.push_str("]; __KELVA_EMBEDDED }");

    out.parse::<TokenStream>()
        .map_err(|err| format!("embed_dir! generated invalid token stream: {err}"))
}

fn collect_files(
    root: &Path,
    dir: &Path,
    prefix: &str,
    visited_dirs: &mut HashSet<PathBuf>,
    out: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let read_dir = fs::read_dir(dir).map_err(|err| {
        format!(
            "embed_dir! failed to read directory '{}': {err}",
            dir.display()
        )
    })?;

    for entry in read_dir {
        let entry = entry.map_err(|err| {
            format!(
                "embed_dir! failed to read entry in '{}': {err}",
                dir.display()
            )
        })?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            return Err(format!(
                "embed_dir! encountered non-UTF-8 file name in '{}'",
                dir.display()
            ));
        };
        if name.starts_with('.') && name != ".well-known" {
            continue;
        }

        let path = entry.path();
        let canon_path = fs::canonicalize(&path)
            .map_err(|err| format!("embed_dir! failed to resolve '{}': {err}", path.display()))?;
        if !canon_path.starts_with(root) {
            return Err(format!(
                "embed_dir! path '{}' resolves outside root '{}'",
                path.display(),
                root.display()
            ));
        }

        let meta = fs::metadata(&canon_path).map_err(|err| {
            format!(
                "embed_dir! failed to inspect '{}': {err}",
                canon_path.display()
            )
        })?;
        let rel = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };

        if meta.is_dir() {
            if !visited_dirs.insert(canon_path.clone()) {
                return Err(format!(
                    "embed_dir! encountered directory symlink cycle at '{}'",
                    path.display()
                ));
            }
            collect_files(root, &canon_path, &rel, visited_dirs, out)?;
        } else if meta.is_file() {
            let Some(abs_str) = canon_path.to_str() else {
                return Err(format!(
                    "embed_dir! encountered non-UTF-8 path '{}'",
                    canon_path.display()
                ));
            };
            out.push((rel, abs_str.to_owned()));
        }
    }

    Ok(())
}

fn unwrap_single_literal(input: TokenStream) -> Result<String, String> {
    let mut iter = input.into_iter();
    let Some(first) = iter.next() else {
        return Err("embed_dir! expects a string literal path".to_owned());
    };
    if iter.next().is_some() {
        return Err("embed_dir! expects a single string literal path".to_owned());
    }
    match first {
        TokenTree::Group(group) if group.delimiter() == Delimiter::None => {
            unwrap_single_literal(group.stream())
        }
        TokenTree::Literal(lit) => parse_string_literal(&lit.to_string()),
        _ => Err("embed_dir! expects a string literal path".to_owned()),
    }
}

fn parse_string_literal(raw: &str) -> Result<String, String> {
    if let Some(rest) = raw.strip_prefix('r') {
        let hashes = rest.bytes().take_while(|&b| b == b'#').count();
        let prefix_hashes = &rest[..hashes];
        let Some(content) = rest[hashes..]
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix(prefix_hashes))
            .and_then(|s| s.strip_suffix('"'))
        else {
            return Err("embed_dir! expects a string literal path".to_owned());
        };
        return Ok(content.to_owned());
    }

    let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return Err("embed_dir! expects a string literal path".to_owned());
    };

    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let Some(esc) = chars.next() else {
            return Err("invalid escape sequence in embed_dir! path".to_owned());
        };
        match esc {
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            '\'' => out.push('\''),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            '\n' | '\r' if esc == '\n' || chars.next_if_eq(&'\n').is_some() => {
                while chars
                    .next_if(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
                    .is_some()
                {}
            }
            _ => return Err("unsupported escape sequence in embed_dir! path".to_owned()),
        }
    }
    Ok(out)
}
