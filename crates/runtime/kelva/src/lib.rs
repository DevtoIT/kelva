extern crate self as kelva;

mod assets;
#[cfg(feature = "http")]
mod context;
#[cfg(feature = "http")]
mod error;
mod handle;
#[cfg(feature = "http")]
mod head;
mod route;
pub mod ssr;
#[cfg(feature = "http")]
pub mod transport;
mod vault;

#[cfg(feature = "http")]
pub use http;
pub use kelva_kbp as kbp;
pub use kelva_macros::{HandlePayload, VaultPayload, action, embed_dir};

pub use assets::{ASSET_BASE_ENV, AssetConfig};
#[cfg(feature = "http")]
pub use context::{
    PageContext, PeerAddr, QueryPairs, RequestContext, RequestMeta, RpcMutationEffect,
};
#[cfg(feature = "http")]
pub use error::{Error, Result};
pub use handle::{
    DEFAULT_HANDLE_TTL_SECS, HandleFieldCodec, HandlePayload, HandleReader, SealedHandle,
    VaultPayload, now_unix, schema_id,
};
#[cfg(feature = "http")]
pub use head::{DocumentHead, HeadLink, RouteOutput, build_head_header_value};
pub use kelva_kbp::{HandleCodec, HandleMode, Keyring, ServerHandle, TaggedSlot};
pub use route::{match_not_found_prefix, match_route_path, percent_decode_segment};
pub use ssr::{SsrContext, SsrHandleError, TrustedHtml};
#[cfg(feature = "http")]
pub use transport::{
    AssetManifest, Cookie, CookieBuilder, ResponseCacheConfig, SameSite, SecurityHeaders,
};
pub use vault::{DEFAULT_MAX_VAULT_ENTRIES, Vault, VaultError};

pub mod prelude {
    pub use crate::{
        AssetConfig, HandleFieldCodec, HandlePayload, Keyring, SealedHandle, ServerHandle,
        TaggedSlot, TrustedHtml, Vault, VaultPayload, action, app, embed_dir, schema_id,
    };

    #[cfg(feature = "http")]
    pub use crate::{
        Cookie, CookieBuilder, DocumentHead, Error, HeadLink, PageContext, PeerAddr,
        RequestContext, ResponseCacheConfig, Result, RouteOutput, RpcMutationEffect, SameSite,
        SecurityHeaders,
        http::{Method, StatusCode},
    };
}

#[macro_export]
macro_rules! app {
    ($dir:expr, $app:ident $(,)?) => {
        $crate::app!(@mod views, $dir, "/views.gen.rs");
        $crate::app!(@mod transport, $dir, "/transport.gen.rs");
        #[allow(unused_imports, unreachable_pub)]
        pub use transport::Routes;
        #[allow(unused_imports, unreachable_pub)]
        pub use views::props::*;
        transport::bind_app!($app);
    };
    ($dir:literal $(,)?) => {
        $crate::app!(@mod views, $dir, "/views.gen.rs");
        $crate::app!(@mod transport, $dir, "/transport.gen.rs");
        #[allow(unused_imports, unreachable_pub)]
        pub use transport::Routes;
        #[allow(unused_imports, unreachable_pub)]
        pub use views::props::*;
    };
    ($app:ident $(,)?) => {
        $crate::app!("../gen", $app);
    };
    (@mod $name:ident, $dir:expr, $file:literal) => {
        #[allow(
            clippy::all,
            clippy::pedantic,
            unreachable_pub,
            unused_qualifications,
            dead_code,
            private_interfaces
        )]
        pub mod $name {
            ::core::include!(::core::concat!(
                ::core::env!("CARGO_MANIFEST_DIR"),
                "/",
                $dir,
                $file
            ));
        }
    };
}
