pub const ATTR_MOUNT: &str = "data-kv-mount";
pub const ATTR_REF: &str = "data-kv-ref";
pub const ATTR_VIEW: &str = "data-kv-view";
pub const ATTR_LAYOUT: &str = "data-kv-layout";
pub const ATTR_LINK: &str = "data-kv-link";
pub const ATTR_PREFETCH: &str = "data-kv-prefetch";
pub const ATTR_ACTIVE_CLASS: &str = "data-kv-active-class";
pub const ATTR_EXACT: &str = "data-kv-exact";
pub const ATTR_REPLACE: &str = "data-kv-replace";
pub const ATTR_SLOT: &str = "data-kv-slot";
pub const ATTR_DELTA: &str = "data-kv-delta";
pub const ATTR_BASE: &str = "data-kv-base";
pub const ATTR_HASH: &str = "data-kv-hash";
pub const ATTR_EVENTS: &str = "data-kv-ev";
pub const ATTR_SLOT_DEPTH: &str = "data-kv-slot-depth";
pub const ATTR_LAYOUT_ID: &str = "data-kv-layout-id";
pub const ATTR_ISLAND: &str = "data-kv-island";
pub const ATTR_ERROR: &str = "data-kv-error";
pub const ATTR_EVENT_PREFIX: &str = "data-kv-";

pub const KBP_SCRIPT_TYPE: &str = "application/x-kelva-b85";

pub const HEADER_STREAM: &str = "x-kelva-stream";
pub const HEADER_LAYOUT: &str = "x-kelva-layout";
pub const HEADER_LAYOUTS: &str = "x-kelva-layouts";
pub const HEADER_SWAP_DEPTH: &str = "x-kelva-swap-depth";
pub const HEADER_EVENTS: &str = "x-kelva-events";
pub const HEADER_HEAD: &str = "x-kelva-head";
pub const HEADER_TITLE: &str = "x-kelva-title";
pub const HEADER_SKEW: &str = "x-kelva-skew";
pub const HEADER_DEV_PROPS: &str = "x-kelva-dev-props";
pub const HEADER_CACHE_TTL: &str = "x-kelva-cache-ttl";

pub const CONTENT_TYPE_STREAM: &str = "application/x-kelva-stream";
pub const RPC_PATH: &str = "/_kv/rpc";
pub const DEFAULT_CHUNK_BASE: &str = "/_kv/";

pub const VOID_HTML_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

pub fn is_void_html_element(tag: &str) -> bool {
    VOID_HTML_ELEMENTS.contains(&tag)
}
