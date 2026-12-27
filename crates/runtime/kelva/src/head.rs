use std::borrow::Cow;
use std::fmt::Write as _;

use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use kelva_kbp::format::write_escaped;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeadLink {
    pub rel: String,
    pub href: String,
    pub r#as: Option<String>,
    pub r#type: Option<String>,
    pub crossorigin: Option<String>,
    pub fetchpriority: Option<String>,
}

impl HeadLink {
    pub fn new(rel: impl Into<String>, href: impl Into<String>) -> Self {
        Self {
            rel: rel.into(),
            href: href.into(),
            ..Self::default()
        }
    }

    pub fn preload_font(href: impl Into<String>) -> Self {
        Self::new("preload", href)
            .with_as("font")
            .with_type("font/woff2")
            .with_crossorigin("")
    }

    pub fn icon(href: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self::new("icon", href).with_type(mime_type)
    }

    pub fn preconnect(href: impl Into<String>) -> Self {
        Self::new("preconnect", href).with_crossorigin("")
    }

    #[must_use]
    pub fn with_as(mut self, value: impl Into<String>) -> Self {
        self.r#as = Some(value.into());
        self
    }

    #[must_use]
    pub fn with_type(mut self, value: impl Into<String>) -> Self {
        self.r#type = Some(value.into());
        self
    }

    #[must_use]
    pub fn with_crossorigin(mut self, value: impl Into<String>) -> Self {
        self.crossorigin = Some(value.into());
        self
    }

    #[must_use]
    pub fn with_fetchpriority(mut self, value: impl Into<String>) -> Self {
        self.fetchpriority = Some(value.into());
        self
    }

    pub(crate) fn is_early_hint(&self) -> bool {
        self.rel.eq_ignore_ascii_case("preload")
            || self.rel.eq_ignore_ascii_case("preconnect")
            || self.rel.eq_ignore_ascii_case("dns-prefetch")
            || self.rel.eq_ignore_ascii_case("modulepreload")
    }

    pub(crate) fn write_http_link(&self, href: &str, out: &mut String) {
        out.push('<');
        out.push_str(href);
        out.push_str(">; rel=");
        out.push_str(&self.rel);
        if let Some(as_val) = &self.r#as {
            out.push_str("; as=");
            out.push_str(as_val);
        }
        if let Some(ty) = &self.r#type {
            out.push_str("; type=\"");
            out.push_str(ty);
            out.push('"');
        }
        if let Some(co) = &self.crossorigin {
            if co.is_empty() {
                out.push_str("; crossorigin=anonymous");
            } else {
                out.push_str("; crossorigin=\"");
                out.push_str(co);
                out.push('"');
            }
        }
    }

    fn write_html(&self, href: &str, out: &mut Vec<u8>) {
        out.extend_from_slice(b"<link");
        write_html_attr(out, b" rel", &self.rel);
        write_html_attr(out, b" href", href);
        if let Some(as_val) = &self.r#as {
            write_html_attr(out, b" as", as_val);
        }
        if let Some(ty) = &self.r#type {
            write_html_attr(out, b" type", ty);
        }
        if let Some(co) = &self.crossorigin {
            if co.is_empty() {
                out.extend_from_slice(b" crossorigin");
            } else {
                write_html_attr(out, b" crossorigin", co);
            }
        }
        if let Some(fp) = &self.fetchpriority {
            write_html_attr(out, b" fetchpriority", fp);
        }
        out.push(b'>');
    }
}

pub(crate) fn compose_title<'a>(
    child: Option<&'a str>,
    parent: Option<&'a str>,
) -> Option<Cow<'a, str>> {
    let child = child.filter(|t| !t.is_empty());
    let parent = parent.filter(|t| !t.is_empty());
    match (child, parent) {
        (Some(c), Some(p)) => {
            if p.contains("%title%") {
                Some(Cow::Owned(p.replace("%title%", c)))
            } else {
                Some(Cow::Borrowed(c))
            }
        }
        (None, Some(p)) => {
            if p.contains("%title%") {
                None
            } else {
                Some(Cow::Borrowed(p))
            }
        }
        (Some(c), None) => Some(Cow::Borrowed(c)),
        (None, None) => None,
    }
}

pub(crate) fn resolve_title<'a>(
    child_title: Option<&'a str>,
    defaults: Option<&'a DocumentHead>,
    fallback_title: &'a str,
) -> Cow<'a, str> {
    if let Some(composed) = compose_title(child_title, defaults.and_then(|d| d.title.as_deref())) {
        return composed;
    }
    if fallback_title.contains("%title%") {
        Cow::Borrowed("")
    } else {
        Cow::Borrowed(fallback_title)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentHead {
    pub lang: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub canonical: Option<String>,
    pub meta: Vec<(String, String)>,
    pub meta_properties: Vec<(String, String)>,
    pub links: Vec<HeadLink>,
    pub inline_scripts: Vec<String>,
    pub json_ld: Vec<String>,
}

impl DocumentHead {
    pub fn with_title(title: impl Into<String>) -> Self {
        Self {
            title: Some(title.into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_lang(mut self, lang: impl Into<String>) -> Self {
        self.lang = Some(lang.into());
        self
    }

    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    #[must_use]
    pub fn with_canonical(mut self, canonical: impl Into<String>) -> Self {
        self.canonical = Some(canonical.into());
        self
    }

    #[must_use]
    pub fn with_meta(mut self, name: impl Into<String>, content: impl Into<String>) -> Self {
        self.meta.push((name.into(), content.into()));
        self
    }

    #[must_use]
    pub fn with_property(
        mut self,
        property: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        self.meta_properties.push((property.into(), content.into()));
        self
    }

    #[must_use]
    pub fn with_link(mut self, link: HeadLink) -> Self {
        self.links.push(link);
        self
    }

    #[must_use]
    pub fn with_inline_script(mut self, script: impl Into<String>) -> Self {
        self.inline_scripts.push(script.into());
        self
    }

    #[must_use]
    pub fn with_json_ld(mut self, json: impl Into<String>) -> Self {
        self.json_ld.push(json.into());
        self
    }

    #[must_use]
    pub fn merge_with_parent(&self, parent: &Self) -> Self {
        Self {
            lang: self.lang.clone().or_else(|| parent.lang.clone()),
            title: compose_title(self.title.as_deref(), parent.title.as_deref())
                .map(Cow::into_owned),
            description: self
                .description
                .clone()
                .or_else(|| parent.description.clone()),
            canonical: self.canonical.clone().or_else(|| parent.canonical.clone()),
            meta: merge_keyed_pairs(&parent.meta, &self.meta),
            meta_properties: merge_keyed_pairs(&parent.meta_properties, &self.meta_properties),
            links: concat_cloned(&parent.links, &self.links),
            inline_scripts: concat_cloned(&parent.inline_scripts, &self.inline_scripts),
            json_ld: concat_cloned(&parent.json_ld, &self.json_ld),
        }
    }

    pub fn write_escaped_head_tags(
        &self,
        default_title: &str,
        default_description: Option<&str>,
        out: &mut Vec<u8>,
    ) {
        self.write_escaped_head_tags_with_defaults(None, default_title, default_description, out);
    }

    pub(crate) fn write_escaped_head_tags_with_defaults(
        &self,
        defaults: Option<&Self>,
        default_title: &str,
        default_description: Option<&str>,
        out: &mut Vec<u8>,
    ) {
        let passthrough: &dyn for<'a> Fn(&'a str) -> Option<Cow<'a, str>> =
            &|href| Some(Cow::Borrowed(href));
        self.write_head_prefix_with_defaults(
            defaults,
            default_title,
            default_description,
            passthrough,
            out,
        );
        self.write_head_suffix_with_defaults(defaults, passthrough, out);
    }

    pub(crate) fn write_head_prefix_with_defaults(
        &self,
        defaults: Option<&Self>,
        default_title: &str,
        default_description: Option<&str>,
        resolve_href: &dyn for<'a> Fn(&'a str) -> Option<Cow<'a, str>>,
        out: &mut Vec<u8>,
    ) {
        let title = resolve_title(self.title.as_deref(), defaults, default_title);
        out.extend_from_slice(b"<title>");
        write_escaped(out, &title);
        out.extend_from_slice(b"</title>");

        if let Some(description) = self
            .description
            .as_deref()
            .or(default_description)
            .or_else(|| defaults.and_then(|d| d.description.as_deref()))
        {
            out.extend_from_slice(b"<meta name=\"description\" content=\"");
            write_escaped(out, description);
            out.extend_from_slice(b"\">");
        }

        if let Some(canonical) = self
            .canonical
            .as_deref()
            .or_else(|| defaults.and_then(|d| d.canonical.as_deref()))
        {
            out.extend_from_slice(b"<link rel=\"canonical\" href=\"");
            write_escaped(out, canonical);
            out.extend_from_slice(b"\">");
        }

        for (name, content) in iter_merged_pairs(defaults.map(|d| d.meta.as_slice()), &self.meta) {
            write_meta_tag(out, b"name", name, content);
        }
        for (prop, content) in iter_merged_pairs(
            defaults.map(|d| d.meta_properties.as_slice()),
            &self.meta_properties,
        ) {
            write_meta_tag(out, b"property", prop, content);
        }
        write_filtered_links(defaults, &self.links, true, resolve_href, out);
        for script in defaults
            .iter()
            .flat_map(|d| &d.inline_scripts)
            .chain(&self.inline_scripts)
        {
            write_inline_script(out, script);
        }
    }

    pub(crate) fn write_early_hint_links_with_defaults(
        &self,
        defaults: Option<&Self>,
        resolve_href: &dyn for<'a> Fn(&'a str) -> Option<Cow<'a, str>>,
        seen: &mut std::collections::HashSet<String>,
        out: &mut String,
    ) {
        for link in defaults
            .iter()
            .flat_map(|d| &d.links)
            .chain(&self.links)
            .filter(|l| l.is_early_hint())
        {
            if let Some(href) = resolve_href(&link.href)
                && seen.insert(format!("{}:{href}", link.rel))
            {
                if !out.is_empty() {
                    out.push_str(", ");
                }
                link.write_http_link(&href, out);
            }
        }
    }

    pub(crate) fn write_head_suffix_with_defaults(
        &self,
        defaults: Option<&Self>,
        resolve_href: &dyn for<'a> Fn(&'a str) -> Option<Cow<'a, str>>,
        out: &mut Vec<u8>,
    ) {
        write_filtered_links(defaults, &self.links, false, resolve_href, out);
        for json in defaults
            .iter()
            .flat_map(|d| &d.json_ld)
            .chain(&self.json_ld)
        {
            write_json_ld_script(out, json);
        }
    }

    pub fn to_head_header_value(
        &self,
        default_title: &str,
        default_description: Option<&str>,
    ) -> Option<HeaderValue> {
        self.to_head_header_value_with_defaults(None, default_title, default_description, &[])
    }

    pub(crate) fn to_head_header_value_with_defaults(
        &self,
        defaults: Option<&Self>,
        default_title: &str,
        default_description: Option<&str>,
        extra_links: &[HeadLink],
    ) -> Option<HeaderValue> {
        let title = resolve_title(self.title.as_deref(), defaults, default_title);
        let description = self
            .description
            .as_deref()
            .or(default_description)
            .or_else(|| defaults.and_then(|d| d.description.as_deref()));
        let lang = self
            .lang
            .as_deref()
            .or_else(|| defaults.and_then(|d| d.lang.as_deref()));
        let canonical = self
            .canonical
            .as_deref()
            .or_else(|| defaults.and_then(|d| d.canonical.as_deref()));

        let mut links: Vec<HeadLink> = defaults
            .iter()
            .flat_map(|d| &d.links)
            .chain(&self.links)
            .filter(|link| !link.is_early_hint())
            .cloned()
            .collect();
        for link in extra_links {
            if !links
                .iter()
                .any(|existing| existing.rel == link.rel && existing.href == link.href)
            {
                links.push(link.clone());
            }
        }

        if defaults.is_none() {
            return build_full_head_header_value(
                &title,
                description,
                lang,
                canonical,
                &self.meta,
                &self.meta_properties,
                &links,
            );
        }
        let def = defaults.unwrap();
        let meta = merge_keyed_pairs(&def.meta, &self.meta);
        let meta_properties = merge_keyed_pairs(&def.meta_properties, &self.meta_properties);
        build_full_head_header_value(
            &title,
            description,
            lang,
            canonical,
            &meta,
            &meta_properties,
            &links,
        )
    }
}

fn write_html_attr(out: &mut Vec<u8>, name: &[u8], val: &str) {
    out.extend_from_slice(name);
    out.extend_from_slice(b"=\"");
    write_escaped(out, val);
    out.push(b'"');
}

fn merge_keyed_pairs(
    parent: &[(String, String)],
    child: &[(String, String)],
) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(parent.len() + child.len());
    for (k, v) in parent {
        if !child.iter().any(|(ck, _)| ck == k) {
            out.push((k.clone(), v.clone()));
        }
    }
    out.extend(child.iter().cloned());
    out
}

fn iter_merged_pairs<'a>(
    parent: Option<&'a [(String, String)]>,
    child: &'a [(String, String)],
) -> impl Iterator<Item = (&'a str, &'a str)> {
    parent
        .into_iter()
        .flatten()
        .filter(move |(k, _)| !child.iter().any(|(ck, _)| ck == k))
        .chain(child.iter())
        .map(|(k, v)| (k.as_str(), v.as_str()))
}

fn concat_cloned<T: Clone>(a: &[T], b: &[T]) -> Vec<T> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    out.extend_from_slice(a);
    out.extend_from_slice(b);
    out
}

fn write_filtered_links(
    defaults: Option<&DocumentHead>,
    self_links: &[HeadLink],
    early_hint: bool,
    resolve_href: &dyn for<'a> Fn(&'a str) -> Option<Cow<'a, str>>,
    out: &mut Vec<u8>,
) {
    for link in defaults
        .iter()
        .flat_map(|d| &d.links)
        .chain(self_links)
        .filter(|l| l.is_early_hint() == early_hint)
    {
        if let Some(href) = resolve_href(&link.href) {
            link.write_html(&href, out);
        }
    }
}

fn write_meta_tag(out: &mut Vec<u8>, attr: &[u8], key: &str, content: &str) {
    out.extend_from_slice(b"<meta ");
    write_html_attr(out, attr, key);
    write_html_attr(out, b" content", content);
    out.push(b'>');
}

pub(crate) fn write_script_body_safe(out: &mut Vec<u8>, body: &str) {
    let bytes = body.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && i + 8 <= bytes.len()
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 8].eq_ignore_ascii_case(b"script")
        {
            out.extend_from_slice(&bytes[start..i]);
            out.extend_from_slice(b"<\\/");
            start = i + 2;
            i += 2;
        } else if bytes[i] == b'<' && i + 4 <= bytes.len() && &bytes[i + 1..i + 4] == b"!--" {
            out.extend_from_slice(&bytes[start..i]);
            out.extend_from_slice(b"<\\!");
            start = i + 2;
            i += 2;
        } else {
            i += 1;
        }
    }
    out.extend_from_slice(&bytes[start..]);
}

fn write_inline_script(out: &mut Vec<u8>, script: &str) {
    out.extend_from_slice(b"<script>");
    write_script_body_safe(out, script);
    out.extend_from_slice(b"</script>");
}

fn write_json_ld_safe(out: &mut Vec<u8>, body: &str) {
    let bytes = body.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && ((i + 8 <= bytes.len()
                && bytes[i + 1] == b'/'
                && bytes[i + 2..i + 8].eq_ignore_ascii_case(b"script"))
                || (i + 4 <= bytes.len() && &bytes[i + 1..i + 4] == b"!--"))
        {
            out.extend_from_slice(&bytes[start..i]);
            out.extend_from_slice(b"\\u003c");
            start = i + 1;
            i += 1;
        } else {
            i += 1;
        }
    }
    out.extend_from_slice(&bytes[start..]);
}

fn write_json_ld_script(out: &mut Vec<u8>, json: &str) {
    out.extend_from_slice(b"<script type=\"application/ld+json\">");
    write_json_ld_safe(out, json);
    out.extend_from_slice(b"</script>");
}

pub fn build_head_header_value(
    title: &str,
    description: Option<&str>,
    meta: &[(String, String)],
) -> Option<HeaderValue> {
    build_full_head_header_value(title, description, None, None, meta, &[], &[])
}

fn write_opt_json_field(out: &mut String, key: &str, value: Option<&str>) {
    if let Some(val) = value {
        out.push_str(key);
        write_ascii_json_str(out, val);
    }
}

pub(crate) fn build_full_head_header_value(
    title: &str,
    description: Option<&str>,
    lang: Option<&str>,
    canonical: Option<&str>,
    meta: &[(String, String)],
    meta_properties: &[(String, String)],
    links: &[HeadLink],
) -> Option<HeaderValue> {
    let mut out = String::with_capacity(128);
    out.push_str("{\"title\":");
    write_ascii_json_str(&mut out, title);
    write_opt_json_field(&mut out, ",\"description\":", description);
    write_opt_json_field(&mut out, ",\"lang\":", lang);
    write_opt_json_field(&mut out, ",\"canonical\":", canonical);
    if !meta.is_empty() || !meta_properties.is_empty() {
        out.push_str(",\"meta\":[");
        let mut first = true;
        for (name, content) in meta {
            if !first {
                out.push(',');
            }
            first = false;
            out.push('[');
            write_ascii_json_str(&mut out, name);
            out.push(',');
            write_ascii_json_str(&mut out, content);
            out.push(']');
        }
        for (prop, content) in meta_properties {
            if !first {
                out.push(',');
            }
            first = false;
            out.push_str("{\"property\":");
            write_ascii_json_str(&mut out, prop);
            out.push_str(",\"content\":");
            write_ascii_json_str(&mut out, content);
            out.push('}');
        }
        out.push(']');
    }
    if !links.is_empty() {
        out.push_str(",\"links\":[");
        for (i, link) in links.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"rel\":");
            write_ascii_json_str(&mut out, &link.rel);
            out.push_str(",\"href\":");
            write_ascii_json_str(&mut out, &link.href);
            write_opt_json_field(&mut out, ",\"as\":", link.r#as.as_deref());
            write_opt_json_field(&mut out, ",\"type\":", link.r#type.as_deref());
            write_opt_json_field(&mut out, ",\"crossorigin\":", link.crossorigin.as_deref());
            write_opt_json_field(
                &mut out,
                ",\"fetchpriority\":",
                link.fetchpriority.as_deref(),
            );
            out.push('}');
        }
        out.push(']');
    }
    out.push('}');
    HeaderValue::from_str(&out).ok()
}

fn write_ascii_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) >= 0x7F => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteOutput<P> {
    Render {
        props: P,
        head: Option<DocumentHead>,
        status: Option<StatusCode>,
        headers: HeaderMap,
    },
    Redirect {
        status: StatusCode,
        location: String,
        headers: HeaderMap,
    },
}

impl<P> RouteOutput<P> {
    pub fn new(props: P) -> Self {
        Self::Render {
            props,
            head: None,
            status: None,
            headers: HeaderMap::new(),
        }
    }

    pub fn with_head(props: P, head: DocumentHead) -> Self {
        Self::Render {
            props,
            head: Some(head),
            status: None,
            headers: HeaderMap::new(),
        }
    }

    pub fn redirect(status: StatusCode, location: impl Into<String>) -> Self {
        Self::Redirect {
            status,
            location: location.into(),
            headers: HeaderMap::new(),
        }
    }

    pub fn temporary_redirect(location: impl Into<String>) -> Self {
        Self::redirect(StatusCode::FOUND, location)
    }

    pub fn see_other(location: impl Into<String>) -> Self {
        Self::redirect(StatusCode::SEE_OTHER, location)
    }

    #[must_use]
    pub fn with_status(mut self, new_status: StatusCode) -> Self {
        match &mut self {
            Self::Render { status, .. } => *status = Some(new_status),
            Self::Redirect { status, .. } => *status = new_status,
        }
        self
    }

    #[must_use]
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        match &mut self {
            Self::Render { headers, .. } | Self::Redirect { headers, .. } => {
                headers.append(name, value);
            }
        }
        self
    }

    #[must_use]
    pub fn with_layout_head(self, layout_head: &DocumentHead) -> Self {
        match self {
            Self::Render {
                props,
                head,
                status,
                headers,
            } => {
                let merged = head.map_or_else(
                    || DocumentHead::default().merge_with_parent(layout_head),
                    |doc| doc.merge_with_parent(layout_head),
                );
                Self::Render {
                    props,
                    head: Some(merged),
                    status,
                    headers,
                }
            }
            redirect @ Self::Redirect { .. } => redirect,
        }
    }

    pub fn map_props<U>(self, f: impl FnOnce(P) -> U) -> RouteOutput<U> {
        match self {
            Self::Render {
                props,
                head,
                status,
                headers,
            } => RouteOutput::Render {
                props: f(props),
                head,
                status,
                headers,
            },
            Self::Redirect {
                status,
                location,
                headers,
            } => RouteOutput::Redirect {
                status,
                location,
                headers,
            },
        }
    }
}

impl<P> From<P> for RouteOutput<P> {
    fn from(props: P) -> Self {
        Self::new(props)
    }
}
