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
            r#as: None,
            r#type: None,
            crossorigin: None,
            fetchpriority: None,
        }
    }

    pub fn preload_font(href: impl Into<String>) -> Self {
        Self {
            rel: "preload".to_owned(),
            href: href.into(),
            r#as: Some("font".to_owned()),
            r#type: Some("font/woff2".to_owned()),
            crossorigin: Some(String::new()),
            fetchpriority: None,
        }
    }

    pub fn icon(href: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self {
            rel: "icon".to_owned(),
            href: href.into(),
            r#as: None,
            r#type: Some(mime_type.into()),
            crossorigin: None,
            fetchpriority: None,
        }
    }

    pub fn preconnect(href: impl Into<String>) -> Self {
        Self {
            rel: "preconnect".to_owned(),
            href: href.into(),
            r#as: None,
            r#type: None,
            crossorigin: Some(String::new()),
            fetchpriority: None,
        }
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
        out.extend_from_slice(b"<link rel=\"");
        write_escaped(out, &self.rel);
        out.extend_from_slice(b"\" href=\"");
        write_escaped(out, href);
        out.extend_from_slice(b"\"");
        if let Some(as_val) = &self.r#as {
            out.extend_from_slice(b" as=\"");
            write_escaped(out, as_val);
            out.extend_from_slice(b"\"");
        }
        if let Some(ty) = &self.r#type {
            out.extend_from_slice(b" type=\"");
            write_escaped(out, ty);
            out.extend_from_slice(b"\"");
        }
        if let Some(co) = &self.crossorigin {
            if co.is_empty() {
                out.extend_from_slice(b" crossorigin");
            } else {
                out.extend_from_slice(b" crossorigin=\"");
                write_escaped(out, co);
                out.extend_from_slice(b"\"");
            }
        }
        if let Some(fp) = &self.fetchpriority {
            out.extend_from_slice(b" fetchpriority=\"");
            write_escaped(out, fp);
            out.extend_from_slice(b"\"");
        }
        out.extend_from_slice(b">");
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
        let mut meta = Vec::with_capacity(parent.meta.len() + self.meta.len());
        for (name, content) in &parent.meta {
            if !self.meta.iter().any(|(n, _)| n == name) {
                meta.push((name.clone(), content.clone()));
            }
        }
        meta.extend(self.meta.iter().cloned());

        let mut meta_properties =
            Vec::with_capacity(parent.meta_properties.len() + self.meta_properties.len());
        for (prop, content) in &parent.meta_properties {
            if !self.meta_properties.iter().any(|(p, _)| p == prop) {
                meta_properties.push((prop.clone(), content.clone()));
            }
        }
        meta_properties.extend(self.meta_properties.iter().cloned());

        let mut links = Vec::with_capacity(parent.links.len() + self.links.len());
        links.extend(parent.links.iter().cloned());
        links.extend(self.links.iter().cloned());

        let mut inline_scripts =
            Vec::with_capacity(parent.inline_scripts.len() + self.inline_scripts.len());
        inline_scripts.extend(parent.inline_scripts.iter().cloned());
        inline_scripts.extend(self.inline_scripts.iter().cloned());

        let mut json_ld = Vec::with_capacity(parent.json_ld.len() + self.json_ld.len());
        json_ld.extend(parent.json_ld.iter().cloned());
        json_ld.extend(self.json_ld.iter().cloned());

        Self {
            lang: self.lang.clone().or_else(|| parent.lang.clone()),
            title: compose_title(self.title.as_deref(), parent.title.as_deref())
                .map(Cow::into_owned),
            description: self
                .description
                .clone()
                .or_else(|| parent.description.clone()),
            canonical: self.canonical.clone().or_else(|| parent.canonical.clone()),
            meta,
            meta_properties,
            links,
            inline_scripts,
            json_ld,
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

        if let Some(def) = defaults {
            for (name, content) in &def.meta {
                if !self.meta.iter().any(|(n, _)| n == name) {
                    write_meta_name(out, name, content);
                }
            }
        }
        for (name, content) in &self.meta {
            write_meta_name(out, name, content);
        }

        if let Some(def) = defaults {
            for (prop, content) in &def.meta_properties {
                if !self.meta_properties.iter().any(|(p, _)| p == prop) {
                    write_meta_property(out, prop, content);
                }
            }
        }
        for (prop, content) in &self.meta_properties {
            write_meta_property(out, prop, content);
        }

        if let Some(def) = defaults {
            for link in &def.links {
                if link.is_early_hint()
                    && let Some(href) = resolve_href(&link.href)
                {
                    link.write_html(&href, out);
                }
            }
        }
        for link in &self.links {
            if link.is_early_hint()
                && let Some(href) = resolve_href(&link.href)
            {
                link.write_html(&href, out);
            }
        }

        if let Some(def) = defaults {
            for script in &def.inline_scripts {
                write_inline_script(out, script);
            }
        }
        for script in &self.inline_scripts {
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
        let mut push_link = |link: &HeadLink| {
            if !link.is_early_hint() {
                return;
            }
            let Some(href) = resolve_href(&link.href) else {
                return;
            };
            let key = format!("{}:{href}", link.rel);
            if !seen.insert(key) {
                return;
            }
            if !out.is_empty() {
                out.push_str(", ");
            }
            link.write_http_link(&href, out);
        };

        if let Some(def) = defaults {
            for link in &def.links {
                push_link(link);
            }
        }
        for link in &self.links {
            push_link(link);
        }
    }

    pub(crate) fn write_head_suffix_with_defaults(
        &self,
        defaults: Option<&Self>,
        resolve_href: &dyn for<'a> Fn(&'a str) -> Option<Cow<'a, str>>,
        out: &mut Vec<u8>,
    ) {
        if let Some(def) = defaults {
            for link in &def.links {
                if !link.is_early_hint()
                    && let Some(href) = resolve_href(&link.href)
                {
                    link.write_html(&href, out);
                }
            }
        }
        for link in &self.links {
            if !link.is_early_hint()
                && let Some(href) = resolve_href(&link.href)
            {
                link.write_html(&href, out);
            }
        }

        if let Some(def) = defaults {
            for json in &def.json_ld {
                write_json_ld_script(out, json);
            }
        }
        for json in &self.json_ld {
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

        if defaults.is_none() && extra_links.is_empty() {
            let links: Vec<HeadLink> = self
                .links
                .iter()
                .filter(|link| !link.is_early_hint())
                .cloned()
                .collect();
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

        let mut meta = Vec::new();
        if let Some(def) = defaults {
            for (name, content) in &def.meta {
                if !self.meta.iter().any(|(n, _)| n == name) {
                    meta.push((name.clone(), content.clone()));
                }
            }
        }
        meta.extend(self.meta.iter().cloned());

        let mut meta_properties = Vec::new();
        if let Some(def) = defaults {
            for (prop, content) in &def.meta_properties {
                if !self.meta_properties.iter().any(|(p, _)| p == prop) {
                    meta_properties.push((prop.clone(), content.clone()));
                }
            }
        }
        meta_properties.extend(self.meta_properties.iter().cloned());

        let mut links = Vec::new();
        if let Some(def) = defaults {
            links.extend(
                def.links
                    .iter()
                    .filter(|link| !link.is_early_hint())
                    .cloned(),
            );
        }
        links.extend(
            self.links
                .iter()
                .filter(|link| !link.is_early_hint())
                .cloned(),
        );
        for link in extra_links {
            if !links
                .iter()
                .any(|existing| existing.rel == link.rel && existing.href == link.href)
            {
                links.push(link.clone());
            }
        }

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

fn write_meta_name(out: &mut Vec<u8>, name: &str, content: &str) {
    out.extend_from_slice(b"<meta name=\"");
    write_escaped(out, name);
    out.extend_from_slice(b"\" content=\"");
    write_escaped(out, content);
    out.extend_from_slice(b"\">");
}

fn write_meta_property(out: &mut Vec<u8>, prop: &str, content: &str) {
    out.extend_from_slice(b"<meta property=\"");
    write_escaped(out, prop);
    out.extend_from_slice(b"\" content=\"");
    write_escaped(out, content);
    out.extend_from_slice(b"\">");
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
    if let Some(desc) = description {
        out.push_str(",\"description\":");
        write_ascii_json_str(&mut out, desc);
    }
    if let Some(lang) = lang {
        out.push_str(",\"lang\":");
        write_ascii_json_str(&mut out, lang);
    }
    if let Some(canonical) = canonical {
        out.push_str(",\"canonical\":");
        write_ascii_json_str(&mut out, canonical);
    }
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
            if let Some(as_val) = &link.r#as {
                out.push_str(",\"as\":");
                write_ascii_json_str(&mut out, as_val);
            }
            if let Some(ty) = &link.r#type {
                out.push_str(",\"type\":");
                write_ascii_json_str(&mut out, ty);
            }
            if let Some(co) = &link.crossorigin {
                out.push_str(",\"crossorigin\":");
                write_ascii_json_str(&mut out, co);
            }
            if let Some(fp) = &link.fetchpriority {
                out.push_str(",\"fetchpriority\":");
                write_ascii_json_str(&mut out, fp);
            }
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
