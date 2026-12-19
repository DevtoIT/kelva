mod context;
#[cfg(any(debug_assertions, feature = "dev-json"))]
pub mod dev_json;
mod helpers;

pub use context::{SsrContext, SsrHandleError, TrustedHtml};
#[cfg(any(debug_assertions, feature = "dev-json"))]
pub use dev_json::ToDevIrJson;
pub use helpers::{
    DynamicAttrValue, close_dynamic_tag, encode_uri_component, js_arr_at, js_arr_slice,
    js_str_slice, js_to_number, open_dynamic_tag, write_dynamic_attrs,
};
pub use kelva_kbp::format::{self, format_fixed, utf16_len, write_escaped};
pub use kelva_kbp::stream::{
    self, STREAM_CHUNK_HEADER_LEN, StreamChunkKind, padded_chunk_len, write_chunk,
};
#[cfg(feature = "http")]
pub use kelva_kbp::stream::{
    encode_boundary_error, encode_chunk, encode_rpc_value_stream, encode_stream_end,
};
