mod router;
mod server;

pub use hyper::body::Incoming;
pub use kelva;
pub use kelva::ResponseCacheConfig;
pub use router::{
    BoxResponseFuture, IntoRouteResponse, Middleware, Next, RouteContext, RouteHandler, RouteParams,
};
pub use server::{KelvaService, Server, ServerRuntime, StaticAssets};

pub mod prelude {
    pub use kelva::prelude::*;

    pub use crate::{
        IntoRouteResponse, KelvaService, Middleware, Next, ResponseCacheConfig, RouteContext,
        RouteParams, Server, ServerRuntime, StaticAssets, static_assets,
    };
}

#[macro_export]
macro_rules! static_assets {
    ($dir:literal $(,)?) => {{
        #[cfg(debug_assertions)]
        {
            $crate::StaticAssets::Dir(
                ::std::path::PathBuf::from(::core::env!("CARGO_MANIFEST_DIR")).join($dir),
            )
        }
        #[cfg(not(debug_assertions))]
        {
            $crate::StaticAssets::Embedded($crate::kelva::embed_dir!($dir))
        }
    }};
}
