//! What every server page shares: the Ember look from `site/` (ink and cream,
//! Figtree, flat shapes, orange bars), the header with the logo, the font and
//! the tab icon. Pages add their own rules after [`head`].

use axum::{
    http::header,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};

use crate::api::AppState;

/// The header on every page: the logo and the lowercase name, linking home.
/// It opens `<main>`; every page closes it (the source footer does, or the
/// page adds `</main>` itself) so screen readers get a main landmark.
pub const HEADER: &str = "<header class=site><a href='/' aria-label='ember, home'>\
    <svg viewBox='0 0 100 100' aria-hidden=true>\
    <rect x=10 y=12 width=20 height=76 rx=5 fill='#ff8c37'/>\
    <rect x=10 y=12 width=56 height=20 rx=5 fill='#ff8c37'/>\
    <rect x=72 y=12 width=18 height=20 rx=5 fill='#ff8c37'/>\
    <rect x=10 y=40 width=62 height=20 rx=5 fill='#ec3750'/>\
    <rect x=10 y=68 width=80 height=20 rx=5 fill='#ff8c37'/></svg>ember</a></header><main>";

/// The style every page starts from. The tokens are `site/index.html`'s.
pub const CSS: &str = "\
@font-face{font-family:Figtree;font-weight:300 900;font-style:normal;font-display:swap;src:url(/fonts/figtree-latin.woff2) format('woff2')}\
:root{color-scheme:light dark;--fg:#17171d;--bg:#fffdf9;--cream:#fff6eb;--line:#e3ddd3;--muted:#55555c;--bar:#ff8c37;--red:#ec3750;--track:#f1ebe1;\
--sans:'Phantom Sans',Figtree,system-ui,sans-serif}\
@media(prefers-color-scheme:dark){:root{--fg:#fff6eb;--bg:#17171d;--line:#3a3a42;--muted:#b5aea4;--track:#26262e}}\
*{box-sizing:border-box}\
body{font:16px/1.5 var(--sans);max-width:640px;margin:0 auto;padding:0 16px 2rem;color:var(--fg);background:var(--bg)}\
h1{font-weight:800;letter-spacing:-.03em;line-height:1.05;margin:1.5rem 0 .8rem;overflow-wrap:anywhere}\
h2{font-weight:800;letter-spacing:-.02em}\
a{color:inherit}\
:focus-visible{outline:3px solid #338eda;outline-offset:3px}\
code,pre{font:700 .88em ui-monospace,SFMono-Regular,Menlo,monospace}\
code{background:var(--cream);color:#17171d;border:1px solid var(--line);border-radius:4px;padding:1px 6px}\
header.site{padding:16px 0 12px;border-bottom:2px solid var(--fg)}\
header.site a{display:inline-flex;align-items:center;gap:8px;font-weight:800;font-size:26px;letter-spacing:-.04em;text-decoration:none}\
header.site svg{width:26px;height:26px}\
.btn,button{display:inline-block;font:700 16px var(--sans);background:var(--red);color:#fff;border:0;border-radius:6px;padding:10px 18px;text-decoration:none;cursor:pointer}\
.btn:hover,button:hover{background:#d92d46}\
table{width:100%;border-collapse:collapse}td,th{text-align:left;padding:6px;border-bottom:1px solid var(--line);overflow-wrap:anywhere}\
td+td,th+th{white-space:nowrap}\
.today{font-size:2.5rem;font-weight:800;letter-spacing:-.03em;margin:.5rem 0 0}.muted{color:var(--muted);font-size:.9rem}\
svg{max-width:100%}svg.chart,figure svg{width:100%;height:auto}svg.chart{margin:1rem 0}.lbl{font-size:12px;fill:var(--muted)}.bar{fill:var(--bar)}.alone{fill:var(--track)}\
ul.list{padding-left:1.2rem}ul.list li{margin:.3rem 0;overflow-wrap:anywhere}\
header.site svg{margin:0}";

/// Everything up to and including the shared style, for a page called
/// `title` (already escaped). The page's own `<style>` and body follow.
pub fn head(title: &str) -> String {
    format!(
        "<!doctype html><html lang=en><meta charset=utf-8>\
         <meta name=viewport content='width=device-width,initial-scale=1'>\
         <link rel=icon href=/favicon.svg type=image/svg+xml>\
         <title>{title}</title><style>{CSS}</style>"
    )
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/favicon.svg", get(favicon))
        .route("/fonts/figtree-latin.woff2", get(font))
}

async fn favicon() -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        include_str!("../../../site/favicon.svg"),
    )
        .into_response()
}

/// Figtree (SIL Open Font License, `site/fonts/LICENSE.txt`), the same file
/// the landing site serves.
async fn font() -> Response {
    (
        [
            (header::CONTENT_TYPE, "font/woff2"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        include_bytes!("../../../site/fonts/figtree-latin.woff2").as_slice(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn get(uri: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let app = crate::api::router(AppState::new(db::open(":memory:").unwrap(), true));
        let res = app
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        (status, headers, body)
    }

    #[tokio::test]
    async fn the_font_and_the_icon_are_served_from_the_server() {
        let (code, headers, body) = get("/fonts/figtree-latin.woff2").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(headers["content-type"], "font/woff2");
        assert_eq!(&body[..4], b"wOF2");
        let (code, headers, body) = get("/favicon.svg").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/svg+xml");
        assert!(String::from_utf8(body).unwrap().contains("#ec3750"));
    }

    #[tokio::test]
    async fn every_page_has_the_header_the_icon_and_the_site_font() {
        // "/" is the full marketing page (site/index.html), with its own header.
        for uri in ["/leaderboard", "/auth/login/device?code=ABCD-EFGH"] {
            let (_, _, body) = get(uri).await;
            let html = String::from_utf8(body).unwrap();
            if !html.starts_with("<!doctype") {
                continue;
            }
            assert!(html.contains("<header class=site>"), "{uri}");
            assert!(html.contains("rel=icon href=/favicon.svg"), "{uri}");
            assert!(html.contains("Figtree"), "{uri}");
            for old in ["font:16px system-ui", "#e8590c", "#c2410c", "color:#111"] {
                assert!(!html.contains(old), "{uri}: {old}");
            }
        }
    }

    #[tokio::test]
    async fn pages_may_load_the_font_from_the_server() {
        let (_, headers, _) = get("/").await;
        assert!(headers["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("font-src 'self'"));
    }

    #[tokio::test]
    async fn the_landing_page_says_the_tagline() {
        let (_, _, body) = get("/").await;
        let html = String::from_utf8(body).unwrap();
        assert!(html.contains("Show you did it."));
        assert!(!html.contains("Open source time tracking"));
    }

    #[tokio::test]
    async fn pages_have_one_balanced_main_landmark() {
        for uri in ["/leaderboard", "/u/nobody"] {
            let (_, _, body) = get(uri).await;
            let html = String::from_utf8(body).unwrap();
            assert_eq!(
                html.matches("<main>").count(),
                html.matches("</main>").count(),
                "{uri}"
            );
            assert!(html.matches("<main>").count() <= 1, "{uri}");
        }
        let (_, _, body) = get("/leaderboard").await;
        assert_eq!(
            String::from_utf8(body).unwrap().matches("<main>").count(),
            1
        );
    }
}
