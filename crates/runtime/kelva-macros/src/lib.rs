use std::collections::HashSet;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use proc_macro::{Delimiter, Spacing, TokenStream, TokenTree};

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
    unwrap_result(expand_embed_dir(input))
}

#[proc_macro_derive(VaultPayload, attributes(kelva))]
pub fn derive_vault_payload(input: TokenStream) -> TokenStream {
    unwrap_result(expand_derive_vault_payload(input))
}

#[proc_macro_derive(HandlePayload, attributes(kelva))]
pub fn derive_handle_payload(input: TokenStream) -> TokenStream {
    unwrap_result(expand_derive_handle_payload(input))
}

fn unwrap_result(res: Result<TokenStream, String>) -> TokenStream {
    res.unwrap_or_else(|msg| compile_error(&msg))
}

fn compile_error(msg: &str) -> TokenStream {
    format!("::core::compile_error!({msg:?})")
        .parse()
        .expect("valid compile_error! token stream")
}

fn is_punct(tt: Option<&TokenTree>, ch: char) -> bool {
    matches!(tt, Some(TokenTree::Punct(p)) if p.as_char() == ch)
}

fn is_ident(tt: Option<&TokenTree>, s: &str) -> bool {
    matches!(tt, Some(TokenTree::Ident(id)) if id.to_string() == s)
}

fn group_of(tt: Option<&TokenTree>, delim: Delimiter) -> Option<&proc_macro::Group> {
    match tt {
        Some(TokenTree::Group(g)) if g.delimiter() == delim => Some(g),
        _ => None,
    }
}

fn is_fn_item(item: &TokenStream) -> bool {
    let mut iter = item.clone().into_iter().peekable();
    loop {
        match iter.peek() {
            Some(TokenTree::Punct(p)) if p.as_char() == '#' => {
                iter.next();
                if is_punct(iter.peek(), '!') {
                    iter.next();
                }
                if group_of(iter.next().as_ref(), Delimiter::Bracket).is_none() {
                    return false;
                }
            }
            Some(TokenTree::Ident(id)) => match id.to_string().as_str() {
                "fn" => return true,
                "pub" => {
                    iter.next();
                    if group_of(iter.peek(), Delimiter::Parenthesis).is_some() {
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
            },
            _ => return false,
        }
    }
}

fn expand_embed_dir(input: TokenStream) -> Result<TokenStream, String> {
    let rel_dir = unwrap_single_literal(input)?;
    let manifest_dir = env::var("CARGO_MANIFEST_DIR")
        .map_err(|_| "CARGO_MANIFEST_DIR is not set during embed_dir! expansion".to_owned())?;
    let raw_root = Path::new(&manifest_dir).join(&rel_dir);
    let root = fs::canonicalize(&raw_root).map_err(|e| {
        format!(
            "embed_dir! could not access directory '{}': {e}",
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
    let mut visited = HashSet::from([root.clone()]);
    collect_files(&root, &root, "", &mut visited, &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = String::from("{ const __KELVA_EMBEDDED: &[(&str, &[u8])] = &[");
    for (rel, abs) in &entries {
        let _ = write!(out, "({rel:?}, ::core::include_bytes!({abs:?}) as &[u8]),");
    }
    out.push_str("]; __KELVA_EMBEDDED }");
    out.parse::<TokenStream>()
        .map_err(|e| format!("embed_dir! generated invalid token stream: {e}"))
}

fn collect_files(
    root: &Path,
    dir: &Path,
    prefix: &str,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let read_dir = fs::read_dir(dir).map_err(|e| {
        format!(
            "embed_dir! failed to read directory '{}': {e}",
            dir.display()
        )
    })?;
    for entry in read_dir {
        let entry = entry.map_err(|e| {
            format!(
                "embed_dir! failed to read entry in '{}': {e}",
                dir.display()
            )
        })?;
        let file_name = entry.file_name();
        let name = file_name.to_str().ok_or_else(|| {
            format!(
                "embed_dir! encountered non-UTF-8 file name in '{}'",
                dir.display()
            )
        })?;
        if name.starts_with('.') && name != ".well-known" {
            continue;
        }
        let path = entry.path();
        let canon = fs::canonicalize(&path)
            .map_err(|e| format!("embed_dir! failed to resolve '{}': {e}", path.display()))?;
        if !canon.starts_with(root) {
            return Err(format!(
                "embed_dir! path '{}' resolves outside root '{}'",
                path.display(),
                root.display()
            ));
        }
        let meta = fs::metadata(&canon)
            .map_err(|e| format!("embed_dir! failed to inspect '{}': {e}", canon.display()))?;
        let rel = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        if meta.is_dir() {
            if !visited.insert(canon.clone()) {
                return Err(format!(
                    "embed_dir! encountered directory symlink cycle at '{}'",
                    path.display()
                ));
            }
            collect_files(root, &canon, &rel, visited, out)?;
        } else if meta.is_file() {
            let abs = canon.to_str().ok_or_else(|| {
                format!(
                    "embed_dir! encountered non-UTF-8 path '{}'",
                    canon.display()
                )
            })?;
            out.push((rel, abs.to_owned()));
        }
    }
    Ok(())
}

fn unwrap_single_literal(input: TokenStream) -> Result<String, String> {
    let mut iter = input.into_iter();
    let first = iter
        .next()
        .ok_or("embed_dir! expects a string literal path")?;
    if iter.next().is_some() {
        return Err("embed_dir! expects a single string literal path".to_owned());
    }
    match first {
        TokenTree::Group(g) if g.delimiter() == Delimiter::None => {
            unwrap_single_literal(g.stream())
        }
        TokenTree::Literal(lit) => parse_string_literal(&lit.to_string()),
        _ => Err("embed_dir! expects a string literal path".to_owned()),
    }
}

fn parse_string_literal(raw: &str) -> Result<String, String> {
    if let Some(rest) = raw.strip_prefix('r') {
        let hashes = rest.bytes().take_while(|&b| b == b'#').count();
        return rest[hashes..]
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix(&rest[..hashes]))
            .and_then(|s| s.strip_suffix('"'))
            .map(str::to_owned)
            .ok_or_else(|| "embed_dir! expects a string literal path".to_owned());
    }
    let inner = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or("embed_dir! expects a string literal path")?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let esc = chars
            .next()
            .ok_or("invalid escape sequence in embed_dir! path")?;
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
            _ => return Err("unsupported escape sequence in string literal".to_owned()),
        }
    }
    Ok(out)
}

enum DeriveData {
    Struct(FieldsKind),
    Enum(Vec<(String, FieldsKind)>),
}

enum FieldsKind {
    Unit,
    Tuple(usize),
    Named(Vec<String>),
}

#[derive(Default)]
struct GenericsInfo {
    impl_params: Vec<String>,
    type_args: Vec<String>,
    type_param_idents: Vec<String>,
    const_param_idents: Vec<String>,
    lifetime_params: Vec<String>,
    where_predicates: String,
}

struct ParsedDeriveInput {
    ident: String,
    schema_name: String,
    crate_path: String,
    generics: GenericsInfo,
    data: DeriveData,
}

fn emit_schema_id_const(parsed: &ParsedDeriveInput, mix_type_params: bool) -> String {
    let cp = &parsed.crate_path;
    let schema = &parsed.schema_name;
    let tps = if mix_type_params {
        &parsed.generics.type_param_idents[..]
    } else {
        &[]
    };
    let cps = &parsed.generics.const_param_idents;
    if tps.is_empty() && cps.is_empty() {
        return format!("const SCHEMA_ID: ::core::primitive::u16 = {cp}::schema_id({schema:?});");
    }
    let mut mix = String::new();
    for tp in tps {
        let _ = write!(
            mix,
            "let __tag: ::core::primitive::u32 = <{tp} as {cp}::HandleFieldCodec>::FIELD_SCHEMA_TAG; \
             let mut __ti: ::core::primitive::usize = 0; \
             while __ti < 4 {{ __hash ^= (__tag >> (__ti * 8)) & 0xFF; __hash = __hash.wrapping_mul(0x0100_0193); __ti += 1; }} "
        );
    }
    for c in cps {
        let _ = write!(
            mix,
            "let __cval: ::core::primitive::u64 = {c} as ::core::primitive::u64; \
             let mut __ci: ::core::primitive::usize = 0; \
             while __ci < 8 {{ __hash ^= ((__cval >> (__ci * 8)) & 0xFF) as ::core::primitive::u32; __hash = __hash.wrapping_mul(0x0100_0193); __ci += 1; }} "
        );
    }
    format!(
        "const SCHEMA_ID: ::core::primitive::u16 = {{ \
             let mut __hash: ::core::primitive::u32 = 0x811C_9DC5; \
             let __base = {schema:?}.as_bytes(); \
             let mut __i: ::core::primitive::usize = 0; \
             while __i < __base.len() {{ __hash ^= __base[__i] as ::core::primitive::u32; __hash = __hash.wrapping_mul(0x0100_0193); __i += 1; }} \
             {mix}\
             let __folded = ((__hash >> 16) ^ (__hash & 0xFFFF)) as ::core::primitive::u16; \
             if __folded == 0 {{ 1 }} else {{ __folded }} \
         }};"
    )
}

fn build_where_clause(g: &GenericsInfo, extra: impl IntoIterator<Item = String>) -> String {
    let mut parts = Vec::new();
    let trimmed = g.where_predicates.trim().trim_end_matches(',');
    if !trimmed.is_empty() {
        parts.push(trimmed.to_owned());
    }
    parts.extend(extra);
    if parts.is_empty() {
        String::new()
    } else {
        format!(" where {}", parts.join(", "))
    }
}

fn expand_derive_vault_payload(input: TokenStream) -> Result<TokenStream, String> {
    let parsed = parse_derive_input(input, "VaultPayload")?;
    let cp = &parsed.crate_path;
    let ig = format_angle_list(&parsed.generics.impl_params);
    let tg = format_angle_list(&parsed.generics.type_args);
    let extra =
        parsed
            .generics
            .lifetime_params
            .iter()
            .map(|lt| format!("{lt}: 'static"))
            .chain(
                parsed.generics.type_param_idents.iter().map(|tp| {
                    format!("{tp}: ::core::marker::Send + ::core::marker::Sync + 'static")
                }),
            );
    let wc = build_where_clause(&parsed.generics, extra);
    let sid = emit_schema_id_const(&parsed, false);
    format!(
        "#[automatically_derived] #[allow(unused_qualifications, clippy::all, clippy::pedantic)] \
         impl{ig} {cp}::VaultPayload for {ident}{tg}{wc} {{ {sid} }}",
        ident = parsed.ident
    )
    .parse()
    .map_err(|e| format!("VaultPayload generated invalid token stream: {e}"))
}

fn expand_derive_handle_payload(input: TokenStream) -> Result<TokenStream, String> {
    let parsed = parse_derive_input(input, "HandlePayload")?;
    let cp = &parsed.crate_path;
    let ig = format_angle_list(&parsed.generics.impl_params);
    let tg = format_angle_list(&parsed.generics.type_args);
    let wc = build_where_clause(
        &parsed.generics,
        parsed
            .generics
            .type_param_idents
            .iter()
            .map(|tp| format!("{tp}: {cp}::HandleFieldCodec")),
    );
    let (enc, dec) = match &parsed.data {
        DeriveData::Struct(fields) => emit_struct_codec(fields, cp),
        DeriveData::Enum(variants) => emit_enum_codec(variants, cp)?,
    };
    let sid = emit_schema_id_const(&parsed, true);
    let ident = &parsed.ident;
    format!(
        "#[automatically_derived] #[allow(unused_qualifications, clippy::all, clippy::pedantic)] \
         impl{ig} {cp}::HandleFieldCodec for {ident}{tg}{wc} {{ \
             const FIELD_SCHEMA_TAG: ::core::primitive::u32 = <Self as {cp}::HandlePayload>::SCHEMA_ID as ::core::primitive::u32; \
             fn encode_handle_field(&self, __out: &mut ::std::vec::Vec<::core::primitive::u8>) {{ {enc} }} \
             fn decode_handle_field(__reader: &mut {cp}::HandleReader<'_>) -> ::core::option::Option<Self> {{ {dec} }} \
         }} \
         #[automatically_derived] #[allow(unused_qualifications, clippy::all, clippy::pedantic)] \
         impl{ig} {cp}::HandlePayload for {ident}{tg}{wc} {{ \
             {sid} \
             fn encode_handle(&self) -> ::std::vec::Vec<::core::primitive::u8> {{ \
                 let mut __out = ::std::vec::Vec::new(); \
                 <Self as {cp}::HandleFieldCodec>::encode_handle_field(self, &mut __out); __out \
             }} \
             fn decode_handle(__bytes: &[::core::primitive::u8]) -> ::core::option::Option<Self> {{ \
                 let mut __reader = {cp}::HandleReader::new(__bytes); \
                 let __val = <Self as {cp}::HandleFieldCodec>::decode_handle_field(&mut __reader)?; \
                 if !__reader.is_empty() {{ return ::core::option::Option::None; }} \
                 ::core::option::Option::Some(__val) \
             }} \
         }}"
    )
    .parse()
    .map_err(|e| format!("HandlePayload generated invalid token stream: {e}"))
}

fn emit_fields_decode(ctor: &str, fields: &FieldsKind, cp: &str) -> String {
    match fields {
        FieldsKind::Unit => format!("::core::option::Option::Some({ctor})"),
        FieldsKind::Tuple(n) => {
            let mut s = format!("::core::option::Option::Some({ctor}(");
            for _ in 0..*n {
                let _ = write!(s, "{cp}::HandleFieldCodec::decode_handle_field(__reader)?,");
            }
            s.push_str("))");
            s
        }
        FieldsKind::Named(names) => {
            let mut s = format!("::core::option::Option::Some({ctor} {{");
            for name in names {
                let _ = write!(
                    s,
                    "{name}: {cp}::HandleFieldCodec::decode_handle_field(__reader)?,"
                );
            }
            s.push_str("})");
            s
        }
    }
}

fn emit_struct_codec(fields: &FieldsKind, cp: &str) -> (String, String) {
    let dec = emit_fields_decode("Self", fields, cp);
    match fields {
        FieldsKind::Unit => (
            "let _ = __out;".to_owned(),
            format!("let _ = __reader; {dec}"),
        ),
        FieldsKind::Tuple(0) | FieldsKind::Named(_)
            if matches!(fields, FieldsKind::Tuple(0))
                || matches!(fields, FieldsKind::Named(v) if v.is_empty()) =>
        {
            (
                "let _ = __out;".to_owned(),
                format!("let _ = __reader; {dec}"),
            )
        }
        FieldsKind::Tuple(n) => {
            let mut enc = String::new();
            for i in 0..*n {
                let _ = write!(
                    enc,
                    "{cp}::HandleFieldCodec::encode_handle_field(&self.{i}, __out);"
                );
            }
            (enc, dec)
        }
        FieldsKind::Named(names) => {
            let mut enc = String::new();
            for name in names {
                let _ = write!(
                    enc,
                    "{cp}::HandleFieldCodec::encode_handle_field(&self.{name}, __out);"
                );
            }
            (enc, dec)
        }
    }
}

fn emit_enum_codec(
    variants: &[(String, FieldsKind)],
    cp: &str,
) -> Result<(String, String), String> {
    if variants.is_empty() {
        return Ok((
            "let _ = __out; match *self {}".to_owned(),
            "let _ = __reader; ::core::option::Option::None".to_owned(),
        ));
    }
    if variants.len() > usize::from(u16::MAX) {
        return Err("HandlePayload enum exceeds u16::MAX variants".to_owned());
    }
    let mut enc = String::from("match self {");
    let mut dec = format!(
        "let __tag = <::core::primitive::u16 as {cp}::HandleFieldCodec>::decode_handle_field(__reader)?; match __tag {{"
    );
    for (idx, (vname, fields)) in variants.iter().enumerate() {
        let tag = idx as u16;
        let _ = write!(
            dec,
            "{tag}u16 => {},",
            emit_fields_decode(&format!("Self::{vname}"), fields, cp)
        );
        let (pat, count) = match fields {
            FieldsKind::Unit => (String::new(), 0),
            FieldsKind::Tuple(n) => {
                let binds: Vec<_> = (0..*n).map(|i| format!("__f{i}")).collect();
                (format!("({})", binds.join(", ")), *n)
            }
            FieldsKind::Named(names) => {
                let binds: Vec<_> = names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| format!("{n}: __f{i}"))
                    .collect();
                (format!(" {{ {} }}", binds.join(", ")), names.len())
            }
        };
        let _ = write!(
            enc,
            "Self::{vname}{pat} => {{ <::core::primitive::u16 as {cp}::HandleFieldCodec>::encode_handle_field(&{tag}u16, __out);"
        );
        for i in 0..count {
            let _ = write!(
                enc,
                "{cp}::HandleFieldCodec::encode_handle_field(__f{i}, __out);"
            );
        }
        enc.push('}');
    }
    enc.push('}');
    dec.push_str("_ => ::core::option::Option::None }");
    Ok((enc, dec))
}

fn format_angle_list(items: &[String]) -> String {
    if items.is_empty() {
        String::new()
    } else {
        format!("<{}>", items.join(", "))
    }
}

fn flatten_none_groups(stream: TokenStream) -> Vec<TokenTree> {
    let mut out = Vec::new();
    for tt in stream {
        match tt {
            TokenTree::Group(g) if g.delimiter() == Delimiter::None => {
                out.extend(flatten_none_groups(g.stream()));
            }
            other => out.push(other),
        }
    }
    out
}

fn parse_derive_input(input: TokenStream, macro_name: &str) -> Result<ParsedDeriveInput, String> {
    let tokens = flatten_none_groups(input);
    let mut pos = 0;
    let mut custom_schema = None;
    let mut custom_crate = None;
    while is_punct(tokens.get(pos), '#') {
        pos += 1 + usize::from(is_punct(tokens.get(pos + 1), '!'));
        let g = group_of(tokens.get(pos), Delimiter::Bracket)
            .ok_or_else(|| format!("malformed attribute on {macro_name} target"))?;
        parse_kelva_outer_attr(
            &flatten_none_groups(g.stream()),
            &mut custom_schema,
            &mut custom_crate,
        )?;
        pos += 1;
    }
    pos = skip_visibility(&tokens, pos);

    let Some(TokenTree::Ident(kw)) = tokens.get(pos) else {
        return Err(format!(
            "{macro_name} can only be derived for structs and enums"
        ));
    };
    let kw_str = kw.to_string();
    pos += 1;
    if kw_str == "union" {
        return Err(format!("{macro_name} cannot be derived for unions"));
    }
    if kw_str != "struct" && kw_str != "enum" {
        return Err(format!(
            "{macro_name} can only be derived for structs and enums"
        ));
    }
    let Some(TokenTree::Ident(type_ident)) = tokens.get(pos) else {
        return Err(format!("expected type identifier in {macro_name} derive"));
    };
    let ident = type_ident.to_string();
    let schema_name =
        custom_schema.unwrap_or_else(|| ident.strip_prefix("r#").unwrap_or(&ident).to_owned());
    if schema_name.is_empty() {
        return Err("#[kelva(schema = ...)] cannot be empty".to_owned());
    }
    let crate_path = custom_crate.unwrap_or_else(|| "::kelva".to_owned());
    if crate_path.trim().is_empty() {
        return Err("#[kelva(crate = ...)] cannot be empty".to_owned());
    }
    let (mut generics, pos) = parse_generics(&tokens, pos + 1)?;
    let data = if kw_str == "struct" {
        parse_struct_body(&tokens, pos, &mut generics)?
    } else {
        parse_enum_body(&tokens, pos, &mut generics)?
    };
    Ok(ParsedDeriveInput {
        ident,
        schema_name,
        crate_path,
        generics,
        data,
    })
}

fn parse_kelva_outer_attr(
    attr_tokens: &[TokenTree],
    custom_schema: &mut Option<String>,
    custom_crate: &mut Option<String>,
) -> Result<(), String> {
    if !is_ident(attr_tokens.first(), "kelva") {
        return Ok(());
    }
    let group = (attr_tokens.len() == 2)
        .then(|| group_of(attr_tokens.get(1), Delimiter::Parenthesis))
        .flatten()
        .ok_or("expected #[kelva(schema = \"...\")] or #[kelva(crate = \"...\")]")?;
    for item in split_top_level_commas(&flatten_none_groups(group.stream())) {
        if item.is_empty() {
            continue;
        }
        let Some(TokenTree::Ident(key)) = item.first() else {
            return Err("invalid #[kelva(...)] attribute syntax".to_owned());
        };
        let key_str = key.to_string();
        let slot = match key_str.as_str() {
            "schema" => &mut *custom_schema,
            "crate" => &mut *custom_crate,
            _ => return Err(format!("unknown #[kelva] attribute `{key}`")),
        };
        if item.len() != 3 || !is_punct(item.get(1), '=') {
            return Err(format!("expected #[kelva({key_str} = \"...\")]"));
        }
        let TokenTree::Literal(lit) = &item[2] else {
            return Err(format!(
                "#[kelva({key_str} = ...)] expects a string literal"
            ));
        };
        if slot
            .replace(parse_string_literal(&lit.to_string())?)
            .is_some()
        {
            return Err(format!("duplicate #[kelva({key_str} = ...)] attribute"));
        }
    }
    Ok(())
}

fn skip_outer_attrs(tokens: &[TokenTree], mut pos: usize) -> usize {
    while is_punct(tokens.get(pos), '#')
        && group_of(tokens.get(pos + 1), Delimiter::Bracket).is_some()
    {
        pos += 2;
    }
    pos
}

fn skip_visibility(tokens: &[TokenTree], mut pos: usize) -> usize {
    if is_ident(tokens.get(pos), "pub") {
        pos += 1 + usize::from(group_of(tokens.get(pos + 1), Delimiter::Parenthesis).is_some());
    }
    pos
}

fn is_arrow_at(tokens: &[TokenTree], idx: usize) -> bool {
    matches!(
        (tokens.get(idx), tokens.get(idx + 1)),
        (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b)))
            if (a.as_char() == '-' || a.as_char() == '=') && a.spacing() == Spacing::Joint && b.as_char() == '>'
    )
}

fn scan_angles<F: FnMut(usize, usize, Option<char>) -> bool>(
    tokens: &[TokenTree],
    mut idx: usize,
    mut f: F,
) {
    let mut depth = 0usize;
    while idx < tokens.len() {
        if is_arrow_at(tokens, idx) {
            idx += 2;
            continue;
        }
        let ch = match &tokens[idx] {
            TokenTree::Punct(p) => Some(p.as_char()),
            _ => None,
        };
        if ch == Some('<') {
            depth += 1;
        } else if ch == Some('>') {
            depth = depth.saturating_sub(1);
        }
        if f(idx, depth, ch) {
            return;
        }
        idx += 1;
    }
}

fn parse_generics(tokens: &[TokenTree], pos: usize) -> Result<(GenericsInfo, usize), String> {
    let mut info = GenericsInfo::default();
    if !is_punct(tokens.get(pos), '<') {
        return Ok((info, pos));
    }
    let mut end_idx = None;
    scan_angles(tokens, pos, |idx, depth, ch| {
        if ch == Some('>') && depth == 0 {
            end_idx = Some(idx);
            return true;
        }
        false
    });
    let close_idx = end_idx.ok_or("unclosed generic parameter list `<...>`")?;
    for raw_param in split_top_level_commas(&tokens[pos + 1..close_idx]) {
        let param = &raw_param[skip_outer_attrs(raw_param, 0)..];
        if param.is_empty() {
            continue;
        }
        if is_punct(param.first(), '\'') {
            let Some(TokenTree::Ident(lt_ident)) = param.get(1) else {
                return Err("malformed lifetime parameter".to_owned());
            };
            let lt = format!("'{lt_ident}");
            info.impl_params.push(tokens_to_string(param));
            info.type_args.push(lt.clone());
            info.lifetime_params.push(lt);
        } else if is_ident(param.first(), "const") {
            let Some(TokenTree::Ident(id)) = param.get(1) else {
                return Err("malformed const generic parameter".to_owned());
            };
            let name = id.to_string();
            info.impl_params
                .push(tokens_to_string(strip_top_level_default(param)));
            info.type_args.push(name.clone());
            info.const_param_idents.push(name);
        } else if let Some(TokenTree::Ident(id)) = param.first() {
            let name = id.to_string();
            info.impl_params
                .push(tokens_to_string(strip_top_level_default(param)));
            info.type_args.push(name.clone());
            info.type_param_idents.push(name);
        } else {
            return Err("unsupported generic parameter syntax".to_owned());
        }
    }
    Ok((info, close_idx + 1))
}

fn strip_top_level_default(tokens: &[TokenTree]) -> &[TokenTree] {
    let mut cut = tokens.len();
    scan_angles(tokens, 0, |idx, depth, ch| {
        if ch == Some('=') && depth == 0 {
            cut = idx;
            return true;
        }
        false
    });
    &tokens[..cut]
}

fn split_top_level_commas(tokens: &[TokenTree]) -> Vec<&[TokenTree]> {
    let mut parts = Vec::new();
    let mut start = 0;
    scan_angles(tokens, 0, |idx, depth, ch| {
        if ch == Some(',') && depth == 0 {
            parts.push(&tokens[start..idx]);
            start = idx + 1;
        }
        false
    });
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

fn tokens_to_string(tokens: &[TokenTree]) -> String {
    let mut stream = TokenStream::new();
    stream.extend(tokens.iter().cloned());
    stream.to_string()
}

fn consume_where_clause(
    tokens: &[TokenTree],
    pos: usize,
    stop_before_brace: bool,
    generics: &mut GenericsInfo,
) -> usize {
    if !is_ident(tokens.get(pos), "where") {
        return pos;
    }
    let start = pos + 1;
    let mut idx = start;
    while idx < tokens.len() {
        if is_punct(tokens.get(idx), ';')
            || (stop_before_brace
                && group_of(tokens.get(idx), Delimiter::Brace).is_some()
                && idx + 1 == tokens.len())
        {
            break;
        }
        idx += 1;
    }
    generics.where_predicates = tokens_to_string(&tokens[start..idx]);
    idx
}

fn count_tuple_fields(group: &proc_macro::Group) -> usize {
    split_top_level_commas(&flatten_none_groups(group.stream()))
        .into_iter()
        .filter(|part| !part.is_empty())
        .count()
}

fn parse_struct_body(
    tokens: &[TokenTree],
    pos: usize,
    generics: &mut GenericsInfo,
) -> Result<DeriveData, String> {
    if let Some(group) = group_of(tokens.get(pos), Delimiter::Parenthesis) {
        let count = count_tuple_fields(group);
        consume_where_clause(tokens, pos + 1, false, generics);
        return Ok(DeriveData::Struct(FieldsKind::Tuple(count)));
    }
    let pos = consume_where_clause(tokens, pos, true, generics);
    if tokens.get(pos).is_none() || is_punct(tokens.get(pos), ';') {
        Ok(DeriveData::Struct(FieldsKind::Unit))
    } else if let Some(group) = group_of(tokens.get(pos), Delimiter::Brace) {
        Ok(DeriveData::Struct(FieldsKind::Named(parse_named_fields(
            &flatten_none_groups(group.stream()),
        )?)))
    } else {
        Err("unexpected tokens in struct definition".to_owned())
    }
}

fn parse_enum_body(
    tokens: &[TokenTree],
    pos: usize,
    generics: &mut GenericsInfo,
) -> Result<DeriveData, String> {
    let pos = consume_where_clause(tokens, pos, true, generics);
    let group = group_of(tokens.get(pos), Delimiter::Brace)
        .ok_or("expected `{ ... }` body in enum definition")?;
    let mut variants = Vec::new();
    for raw in split_top_level_commas(&flatten_none_groups(group.stream())) {
        if raw.is_empty() {
            continue;
        }
        let vpos = skip_outer_attrs(raw, 0);
        let Some(TokenTree::Ident(vident)) = raw.get(vpos) else {
            return Err("expected enum variant identifier".to_owned());
        };
        let ident = vident.to_string();
        let next = raw.get(vpos + 1);
        let fields = if next.is_none() || is_punct(next, '=') {
            FieldsKind::Unit
        } else if let Some(g) = group_of(next, Delimiter::Parenthesis) {
            FieldsKind::Tuple(count_tuple_fields(g))
        } else if let Some(g) = group_of(next, Delimiter::Brace) {
            FieldsKind::Named(parse_named_fields(&flatten_none_groups(g.stream()))?)
        } else {
            return Err(format!("unexpected tokens after enum variant `{ident}`"));
        };
        variants.push((ident, fields));
    }
    Ok(DeriveData::Enum(variants))
}

fn parse_named_fields(tokens: &[TokenTree]) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for raw in split_top_level_commas(tokens) {
        if raw.is_empty() {
            continue;
        }
        let fpos = skip_visibility(raw, skip_outer_attrs(raw, 0));
        let Some(TokenTree::Ident(fident)) = raw.get(fpos) else {
            return Err("expected named field identifier".to_owned());
        };
        if !is_punct(raw.get(fpos + 1), ':') {
            return Err(format!("expected `:` after field `{fident}`"));
        }
        names.push(fident.to_string());
    }
    Ok(names)
}
