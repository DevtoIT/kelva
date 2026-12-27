use http::header::{self, HeaderName};
use http::{HeaderMap, HeaderValue, Response};

use crate::assets::AssetConfig;
use crate::head::write_script_body_safe;

const DEFAULT_HSTS: &str = "max-age=63072000; includeSubDomains";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteCspHashes(pub Vec<String>);

#[derive(Debug, Clone)]
pub struct CompiledSecurityHeaders {
    non_csp_entries: Vec<(HeaderName, HeaderValue)>,
    base_csp: Option<HeaderValue>,
    csp_template: Option<String>,
    startup_script_hashes: Vec<String>,
    csp_script_hashes: bool,
}

impl CompiledSecurityHeaders {
    pub fn from_assets(security: &SecurityHeaders, assets: &AssetConfig) -> Self {
        let non_csp_entries = security.compiled_non_csp_entries();
        let startup_script_hashes = if security.csp_script_hashes && security.csp.is_some() {
            collect_inline_script_hashes(assets)
        } else {
            Vec::new()
        };
        let base_csp = security.csp.as_deref().and_then(|csp| {
            let resolved = if security.csp_script_hashes {
                inject_script_hashes(csp, &startup_script_hashes)
            } else {
                csp.to_owned()
            };
            HeaderValue::from_str(&resolved).ok()
        });
        Self {
            non_csp_entries,
            base_csp,
            csp_template: security.csp.clone(),
            startup_script_hashes,
            csp_script_hashes: security.csp_script_hashes,
        }
    }

    pub fn apply_headers(&self, headers: &mut HeaderMap, extra_script_hashes: &[String]) {
        for (name, val) in &self.non_csp_entries {
            if !headers.contains_key(name) {
                headers.insert(name.clone(), val.clone());
            }
        }
        if headers.contains_key(header::CONTENT_SECURITY_POLICY) {
            return;
        }
        if self.csp_script_hashes
            && !extra_script_hashes.is_empty()
            && let Some(template) = self.csp_template.as_deref()
        {
            let merged = merge_unique_hashes(&self.startup_script_hashes, extra_script_hashes);
            let policy = inject_script_hashes(template, &merged);
            if let Ok(val) = HeaderValue::from_str(&policy) {
                headers.insert(header::CONTENT_SECURITY_POLICY, val);
            }
        } else if let Some(base_csp) = &self.base_csp {
            headers.insert(header::CONTENT_SECURITY_POLICY, base_csp.clone());
        }
    }

    pub fn apply_response<B>(&self, resp: &mut Response<B>) {
        let extra = resp
            .extensions()
            .get::<RouteCspHashes>()
            .map_or_default(|h| h.0.clone());
        self.apply_headers(resp.headers_mut(), &extra);
    }

    pub fn apply_response_with_assets<B>(&self, resp: &mut Response<B>, assets: &AssetConfig) {
        #[cfg(debug_assertions)]
        if self.csp_script_hashes
            && let Some(template) = self.csp_template.as_deref()
        {
            for (name, val) in &self.non_csp_entries {
                if !resp.headers().contains_key(name) {
                    resp.headers_mut().insert(name.clone(), val.clone());
                }
            }
            if !resp.headers().contains_key(header::CONTENT_SECURITY_POLICY) {
                let extra = resp
                    .extensions()
                    .get::<RouteCspHashes>()
                    .map_or_default(|h| h.0.clone());
                let live_hashes = collect_inline_script_hashes(assets);
                let merged = merge_unique_hashes(&live_hashes, &extra);
                let policy = inject_script_hashes(template, &merged);
                if let Ok(val) = HeaderValue::from_str(&policy) {
                    resp.headers_mut()
                        .insert(header::CONTENT_SECURITY_POLICY, val);
                }
            }
            return;
        }
        #[cfg(not(debug_assertions))]
        let _ = assets;
        self.apply_response(resp);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityHeaders {
    pub content_type_options: Option<String>,
    pub referrer_policy: Option<String>,
    pub frame_options: Option<String>,
    pub coop: Option<String>,
    pub hsts: Option<String>,
    pub csp: Option<String>,
    pub csp_script_hashes: bool,
}

impl Default for SecurityHeaders {
    fn default() -> Self {
        Self {
            content_type_options: Some("nosniff".to_owned()),
            referrer_policy: Some("strict-origin-when-cross-origin".to_owned()),
            frame_options: Some("SAMEORIGIN".to_owned()),
            coop: Some("same-origin".to_owned()),
            hsts: None,
            csp: None,
            csp_script_hashes: false,
        }
    }
}

impl SecurityHeaders {
    #[must_use]
    pub fn with_hsts(mut self, value: impl Into<String>) -> Self {
        self.hsts = Some(value.into());
        self
    }

    #[must_use]
    pub fn with_default_hsts(mut self) -> Self {
        self.hsts = Some(DEFAULT_HSTS.to_owned());
        self
    }

    #[must_use]
    pub fn with_csp(mut self, policy: impl Into<String>) -> Self {
        self.csp = Some(policy.into());
        self
    }

    #[must_use]
    pub fn with_csp_script_hashes(mut self) -> Self {
        self.csp_script_hashes = true;
        self
    }

    #[must_use]
    pub fn with_x_frame_options(mut self, value: Option<String>) -> Self {
        self.frame_options = value;
        self
    }

    #[must_use]
    pub fn with_referrer_policy(mut self, value: Option<String>) -> Self {
        self.referrer_policy = value;
        self
    }

    #[must_use]
    pub fn with_coop(mut self, value: Option<String>) -> Self {
        self.coop = value;
        self
    }

    pub fn hash_inline_script(script: &str) -> String {
        let mut buf = Vec::with_capacity(script.len());
        write_script_body_safe(&mut buf, script);
        format!("'sha256-{}'", base64_standard(&sha256(&buf)))
    }

    pub fn hash_inline_scripts<S: AsRef<str>>(scripts: &[S]) -> Vec<String> {
        let mut hashes = Vec::with_capacity(scripts.len());
        let mut buf = Vec::new();
        for script in scripts {
            push_script_hash(&mut hashes, &mut buf, script.as_ref());
        }
        hashes
    }

    pub fn compile_with_assets(&self, assets: &AssetConfig) -> CompiledSecurityHeaders {
        CompiledSecurityHeaders::from_assets(self, assets)
    }

    pub fn compiled_entries(&self) -> Vec<(HeaderName, HeaderValue)> {
        self.compiled_entries_with_hashes(&[])
    }

    pub fn compiled_entries_with_assets(
        &self,
        assets: &AssetConfig,
    ) -> Vec<(HeaderName, HeaderValue)> {
        let hashes = if self.csp_script_hashes && self.csp.is_some() {
            collect_inline_script_hashes(assets)
        } else {
            Vec::new()
        };
        self.compiled_entries_with_hashes(&hashes)
    }

    pub fn compiled_entries_with_hashes(
        &self,
        script_hashes: &[String],
    ) -> Vec<(HeaderName, HeaderValue)> {
        let resolved_csp = self.resolve_csp_with_hashes(script_hashes);
        let mut out = self.compiled_non_csp_entries();
        if let Some(raw) = resolved_csp.as_deref()
            && let Ok(val) = HeaderValue::from_str(raw)
        {
            out.push((header::CONTENT_SECURITY_POLICY, val));
        }
        out
    }

    fn resolve_csp_with_hashes(&self, script_hashes: &[String]) -> Option<String> {
        self.csp.as_deref().map(|csp| {
            if self.csp_script_hashes && !script_hashes.is_empty() {
                inject_script_hashes(csp, script_hashes)
            } else {
                csp.to_owned()
            }
        })
    }

    fn compiled_non_csp_entries(&self) -> Vec<(HeaderName, HeaderValue)> {
        let candidates = [
            (
                header::X_CONTENT_TYPE_OPTIONS,
                self.content_type_options.as_deref(),
            ),
            (header::REFERRER_POLICY, self.referrer_policy.as_deref()),
            (header::X_FRAME_OPTIONS, self.frame_options.as_deref()),
            (
                HeaderName::from_static("cross-origin-opener-policy"),
                self.coop.as_deref(),
            ),
            (header::STRICT_TRANSPORT_SECURITY, self.hsts.as_deref()),
        ];
        let mut out = Vec::with_capacity(candidates.len() + 1);
        for (name, value) in candidates {
            if let Some(raw) = value
                && let Ok(val) = HeaderValue::from_str(raw)
            {
                out.push((name, val));
            }
        }
        out
    }

    pub fn apply(&self, headers: &mut HeaderMap) {
        self.apply_with_hashes(headers, &[]);
    }

    pub fn apply_with_assets(&self, headers: &mut HeaderMap, assets: &AssetConfig) {
        let hashes = if self.csp_script_hashes && self.csp.is_some() {
            collect_inline_script_hashes(assets)
        } else {
            Vec::new()
        };
        self.apply_with_hashes(headers, &hashes);
    }

    pub fn apply_with_inline_scripts<S: AsRef<str>>(
        &self,
        headers: &mut HeaderMap,
        assets: Option<&AssetConfig>,
        inline_scripts: &[S],
    ) {
        let hashes = if self.csp_script_hashes && self.csp.is_some() {
            let startup = assets.map_or_default(collect_inline_script_hashes);
            let extra = Self::hash_inline_scripts(inline_scripts);
            merge_unique_hashes(&startup, &extra)
        } else {
            Vec::new()
        };
        self.apply_with_hashes(headers, &hashes);
    }

    pub fn apply_with_hashes(&self, headers: &mut HeaderMap, script_hashes: &[String]) {
        for (name, val) in self.compiled_entries_with_hashes(script_hashes) {
            if !headers.contains_key(&name) {
                headers.insert(name, val);
            }
        }
    }

    pub fn apply_response<B>(&self, resp: &mut Response<B>, assets: Option<&AssetConfig>) {
        let extra = resp
            .extensions()
            .get::<RouteCspHashes>()
            .map_or_default(|h| h.0.clone());
        let hashes = if self.csp_script_hashes && self.csp.is_some() {
            let startup = assets.map_or_default(collect_inline_script_hashes);
            merge_unique_hashes(&startup, &extra)
        } else {
            Vec::new()
        };
        self.apply_with_hashes(resp.headers_mut(), &hashes);
    }
}

fn merge_unique_hashes(base: &[String], extra: &[String]) -> Vec<String> {
    let mut merged = Vec::with_capacity(base.len() + extra.len());
    for h in base.iter().chain(extra.iter()) {
        if !merged.contains(h) {
            merged.push(h.clone());
        }
    }
    merged
}

fn push_script_hash(hashes: &mut Vec<String>, buf: &mut Vec<u8>, script: &str) {
    buf.clear();
    write_script_body_safe(buf, script);
    let token = format!("'sha256-{}'", base64_standard(&sha256(buf)));
    if !hashes.contains(&token) {
        hashes.push(token);
    }
}

fn collect_inline_script_hashes(assets: &AssetConfig) -> Vec<String> {
    let mut hashes = Vec::new();
    let mut buf = Vec::new();
    if let Some(head) = assets.default_head() {
        for script in &head.inline_scripts {
            push_script_hash(&mut hashes, &mut buf, script);
        }
    }
    if let Some(manifest) = assets.manifest()
        && let Some(loader) = manifest.snapshot().inline_loader()
    {
        push_script_hash(&mut hashes, &mut buf, loader);
    }
    hashes
}

fn inject_script_hashes(csp: &str, hashes: &[String]) -> String {
    if hashes.is_empty() {
        return csp.to_owned();
    }
    let suffix = hashes.join(" ");
    let mut parts: Vec<String> = Vec::new();
    let mut script_src_elem_idx: Option<usize> = None;
    let mut script_src_idx: Option<usize> = None;
    let mut default_src_idx: Option<usize> = None;

    for raw in csp.split(';') {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let directive_name = trimmed.split_ascii_whitespace().next().unwrap_or("");
        let idx = parts.len();
        if directive_name.eq_ignore_ascii_case("script-src-elem") && script_src_elem_idx.is_none() {
            script_src_elem_idx = Some(idx);
        } else if directive_name.eq_ignore_ascii_case("script-src") && script_src_idx.is_none() {
            script_src_idx = Some(idx);
        } else if directive_name.eq_ignore_ascii_case("default-src") && default_src_idx.is_none() {
            default_src_idx = Some(idx);
        }
        parts.push(trimmed.to_owned());
    }

    if let Some(idx) = script_src_elem_idx.or(script_src_idx) {
        let mut tokens = parts[idx].split_ascii_whitespace();
        let name = tokens.next().unwrap_or("script-src");
        let kept: Vec<&str> = tokens
            .filter(|tok| !tok.eq_ignore_ascii_case("'none'"))
            .collect();
        parts[idx] = if kept.is_empty() {
            format!("{name} {suffix}")
        } else {
            format!("{name} {} {suffix}", kept.join(" "))
        };
    } else if let Some(idx) = default_src_idx {
        let inherited: Vec<&str> = parts[idx]
            .split_ascii_whitespace()
            .skip(1)
            .filter(|tok| !tok.eq_ignore_ascii_case("'none'"))
            .collect();
        if inherited.is_empty() {
            parts.push(format!("script-src {suffix}"));
        } else {
            parts.push(format!("script-src {} {suffix}", inherited.join(" ")));
        }
    } else {
        parts.push(format!("script-src 'self' {suffix}"));
    }

    parts.join("; ")
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut schedule = [0u32; 64];
        for i in 0..16 {
            schedule[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = schedule[i - 15].rotate_right(7)
                ^ schedule[i - 15].rotate_right(18)
                ^ (schedule[i - 15] >> 3);
            let s1 = schedule[i - 2].rotate_right(17)
                ^ schedule[i - 2].rotate_right(19)
                ^ (schedule[i - 2] >> 10);
            schedule[i] = schedule[i - 16]
                .wrapping_add(s0)
                .wrapping_add(schedule[i - 7])
                .wrapping_add(s1);
        }

        let [
            mut v0,
            mut v1,
            mut v2,
            mut v3,
            mut v4,
            mut v5,
            mut v6,
            mut v7,
        ] = state;
        for i in 0..64 {
            let s1 = v4.rotate_right(6) ^ v4.rotate_right(11) ^ v4.rotate_right(25);
            let ch = (v4 & v5) ^ ((!v4) & v6);
            let t1 = v7
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(schedule[i]);
            let s0 = v0.rotate_right(2) ^ v0.rotate_right(13) ^ v0.rotate_right(22);
            let maj = (v0 & v1) ^ (v0 & v2) ^ (v1 & v2);
            let t2 = s0.wrapping_add(maj);

            v7 = v6;
            v6 = v5;
            v5 = v4;
            v4 = v3.wrapping_add(t1);
            v3 = v2;
            v2 = v1;
            v1 = v0;
            v0 = t1.wrapping_add(t2);
        }

        for (slot, delta) in state.iter_mut().zip([v0, v1, v2, v3, v4, v5, v6, v7]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64_standard(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}
