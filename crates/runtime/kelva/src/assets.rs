use std::env;

#[cfg(feature = "http")]
use crate::head::DocumentHead;
#[cfg(feature = "http")]
use crate::transport::AssetManifest;

pub const ASSET_BASE_ENV: &str = "KELVA_ASSET_BASE";

#[derive(Debug, Clone)]
pub struct AssetConfig {
    asset_base: String,
    #[cfg(feature = "http")]
    manifest: Option<AssetManifest>,
    #[cfg(feature = "http")]
    default_head: Option<DocumentHead>,
}

impl PartialEq for AssetConfig {
    fn eq(&self, other: &Self) -> bool {
        self.asset_base == other.asset_base
    }
}

impl Eq for AssetConfig {}

impl AssetConfig {
    pub fn new(asset_base: impl Into<String>) -> Self {
        let mut base = asset_base.into();
        while base.ends_with("//") && base != "//" && !base.ends_with("://") {
            base.pop();
        }
        if !base.is_empty() && !base.ends_with('/') {
            base.push('/');
        }
        Self {
            asset_base: base,
            #[cfg(feature = "http")]
            manifest: None,
            #[cfg(feature = "http")]
            default_head: None,
        }
    }

    pub fn from_env_or(default_base: &str) -> Self {
        match env::var(ASSET_BASE_ENV) {
            Ok(value) if !value.is_empty() => Self::new(value),
            _ => Self::new(default_base),
        }
    }

    #[cfg(feature = "http")]
    #[must_use]
    pub fn with_manifest(mut self, manifest: AssetManifest) -> Self {
        self.manifest = Some(manifest);
        self
    }

    #[cfg(feature = "http")]
    pub fn manifest(&self) -> Option<&AssetManifest> {
        self.manifest.as_ref()
    }

    #[cfg(feature = "http")]
    #[must_use]
    pub fn with_default_head(mut self, head: DocumentHead) -> Self {
        self.default_head = Some(head);
        self
    }

    #[cfg(feature = "http")]
    pub fn default_head(&self) -> Option<&DocumentHead> {
        self.default_head.as_ref()
    }

    pub fn asset_base(&self) -> &str {
        &self.asset_base
    }

    pub fn url_for(&self, rel_path: &str) -> String {
        let rel = rel_path.trim_start_matches('/');
        let mut url = String::with_capacity(self.asset_base.len() + rel.len());
        url.push_str(&self.asset_base);
        url.push_str(rel);
        url
    }

    pub fn resolve_asset_url(&self, spec: &str) -> String {
        if spec.starts_with("http://") || spec.starts_with("https://") || spec.starts_with("//") {
            return spec.to_owned();
        }
        #[cfg(feature = "http")]
        if let Some(manifest) = &self.manifest
            && let Some(resolved) = manifest.resolve_entry(spec)
        {
            return self.url_for(&resolved);
        }
        self.url_for(spec)
    }

    pub fn is_external_origin(&self) -> bool {
        self.asset_base.starts_with("http://")
            || self.asset_base.starts_with("https://")
            || self.asset_base.starts_with("//")
    }

    pub fn external_origin(&self) -> Option<&str> {
        let rest_start = if self.asset_base.starts_with("https://") {
            8
        } else if self.asset_base.starts_with("http://") {
            7
        } else if self.asset_base.starts_with("//") {
            2
        } else {
            return None;
        };
        let rest = &self.asset_base[rest_start..];
        let end = rest
            .find('/')
            .map_or(self.asset_base.len(), |i| rest_start + i);
        (end > rest_start).then_some(&self.asset_base[..end])
    }

    pub fn crossorigin_attr(&self) -> &'static str {
        if self.is_external_origin() {
            " crossorigin"
        } else {
            ""
        }
    }
}
