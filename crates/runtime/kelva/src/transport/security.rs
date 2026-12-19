use http::header::{self, HeaderName};
use http::{HeaderMap, HeaderValue};

const DEFAULT_HSTS: &str = "max-age=63072000; includeSubDomains";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityHeaders {
    pub content_type_options: Option<String>,
    pub referrer_policy: Option<String>,
    pub frame_options: Option<String>,
    pub coop: Option<String>,
    pub hsts: Option<String>,
    pub csp: Option<String>,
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

    pub fn compiled_entries(&self) -> Vec<(HeaderName, HeaderValue)> {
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
            (header::CONTENT_SECURITY_POLICY, self.csp.as_deref()),
        ];
        let mut out = Vec::with_capacity(candidates.len());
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
        insert_if_missing(
            headers,
            header::X_CONTENT_TYPE_OPTIONS,
            self.content_type_options.as_deref(),
        );
        insert_if_missing(
            headers,
            header::REFERRER_POLICY,
            self.referrer_policy.as_deref(),
        );
        insert_if_missing(
            headers,
            header::X_FRAME_OPTIONS,
            self.frame_options.as_deref(),
        );
        insert_if_missing(
            headers,
            HeaderName::from_static("cross-origin-opener-policy"),
            self.coop.as_deref(),
        );
        insert_if_missing(
            headers,
            header::STRICT_TRANSPORT_SECURITY,
            self.hsts.as_deref(),
        );
        insert_if_missing(
            headers,
            header::CONTENT_SECURITY_POLICY,
            self.csp.as_deref(),
        );
    }
}

fn insert_if_missing(headers: &mut HeaderMap, name: HeaderName, value: Option<&str>) {
    if headers.contains_key(&name) {
        return;
    }
    if let Some(raw) = value
        && let Ok(val) = HeaderValue::from_str(raw)
    {
        headers.insert(name, val);
    }
}
