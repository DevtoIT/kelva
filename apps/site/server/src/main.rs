use kelva_hyper::prelude::*;

kelva::app!(App);

#[derive(Debug, Default)]
struct App;

impl Routes for App {
    fn layout_docs_layout(
        &self,
        ctx: &mut PageContext<'_>,
    ) -> impl Future<Output = Result<DocsLayoutProps>> + Send {
        let trimmed = ctx.uri().path().trim_end_matches('/');
        let pathname = if trimmed.is_empty() {
            "/".to_owned()
        } else {
            trimmed.to_owned()
        };
        std::future::ready(Ok(DocsLayoutProps { pathname }))
    }
}

const THEME_INIT_SCRIPT: &str = "try{var t=localStorage.getItem('kelva-theme');if(t!=='light'&&t!=='dark')t=matchMedia('(prefers-color-scheme:dark)').matches?'dark':'light';document.documentElement.dataset.theme=t;var m=document.querySelector('meta[name=\"theme-color\"]');if(m)m.setAttribute('content',t==='dark'?'#131519':'#ffffff')}catch{}";
const SITE_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; worker-src 'self'; frame-ancestors 'self'; base-uri 'self'; form-action 'self'";

#[tokio::main]
async fn main() -> Result<()> {
    let head = DocumentHead::default()
        .with_lang("en")
        .with_meta("theme-color", "#131519")
        .with_property("og:site_name", "Kelva")
        .with_property("og:type", "website")
        .with_link(HeadLink::icon("/favicon.svg", "image/svg+xml"))
        .with_link(HeadLink::icon("/favicon.ico", "image/x-icon"))
        .with_link(HeadLink::preload_font("geist-latin-wght-normal.woff2"))
        .with_inline_script(THEME_INIT_SCRIPT);

    let security = SecurityHeaders::default()
        .with_default_hsts()
        .with_csp(SITE_CSP);

    Server::new(App)
        .static_assets(static_assets!("../web/dist"))
        .public_assets(static_assets!("../web/public"))
        .default_head(head)
        .security_headers(security)
        .default_cache_control("public, max-age=0, s-maxage=3600, must-revalidate")
        .serve()
        .await
}
