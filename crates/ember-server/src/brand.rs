//! What every server page shares: the Ember look from `site/` (ink and cream,
//! Figtree, flat shapes, orange bars), the header with the logo, the font and
//! the tab icon. Pages add their own rules after [`head`].

use axum::{
    extract::Request,
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};

use crate::api::{escape, AppState};

/// The header on every page: the logo and the lowercase name, linking home,
/// and the leaderboard.
/// It opens `<main>`; every page closes it (the source footer does, or the
/// page adds `</main>` itself) so screen readers get a main landmark.
pub const HEADER: &str = "<header class=site><a href='/' aria-label='ember, home'>\
    <svg viewBox='0 0 100 100' aria-hidden=true>\
    <rect x=10 y=12 width=20 height=76 rx=5 fill='#ff8c37'/>\
    <rect x=10 y=12 width=56 height=20 rx=5 fill='#ff8c37'/>\
    <rect x=72 y=12 width=18 height=20 rx=5 fill='#ff8c37'/>\
    <rect x=10 y=40 width=62 height=20 rx=5 fill='#ec3750'/>\
    <rect x=10 y=68 width=80 height=20 rx=5 fill='#ff8c37'/></svg>ember</a>\
    <nav><a href='/leaderboard'>Leaderboard</a></nav></header><main>";

/// The style every page starts from. The tokens are `site/index.html`'s.
pub const CSS: &str = "\
@font-face{font-family:Figtree;font-weight:300 900;font-style:normal;font-display:swap;src:url(/fonts/figtree-latin.woff2) format('woff2')}\
:root{color-scheme:light dark;--fg:#17171d;--bg:#fffdf9;--cream:#fff6eb;--line:#e3ddd3;--muted:#55555c;--bar:#ff8c37;--red:#ec3750;--track:#f1ebe1;\
--sans:'Phantom Sans',Figtree,system-ui,sans-serif}\
@media(prefers-color-scheme:dark){:root{--fg:#fff6eb;--bg:#17171d;--line:#3a3a42;--muted:#b5aea4;--track:#26262e}}\
*{box-sizing:border-box}\
body{font:16px/1.5 var(--sans);max-width:640px;margin:0 auto;padding:0 16px 2rem;color:var(--fg);background:var(--bg)}\
@media(min-width:1000px){body{max-width:960px}}\
h1{font-weight:800;font-size:2.1rem;letter-spacing:-.03em;line-height:1.05;margin:1.6rem 0 .5rem;overflow-wrap:anywhere}\
h2{font-weight:800;font-size:1.35rem;letter-spacing:-.02em;line-height:1.2;margin:2.2rem 0 .5rem}\
h3{font-weight:800;font-size:1.05rem;margin:1.5rem 0 .4rem}\
p{margin:.5rem 0}\
a{color:inherit;text-underline-offset:.15em}\
:focus-visible{outline:3px solid #338eda;outline-offset:3px}\
code,pre{font:700 .88em ui-monospace,SFMono-Regular,Menlo,monospace}\
code,pre{background:var(--track);border-radius:4px}code{padding:2px 6px;-webkit-box-decoration-break:clone;box-decoration-break:clone}\
pre{white-space:pre-wrap;word-break:break-all;padding:12px;border-radius:6px}\
header.site{display:flex;align-items:center;justify-content:space-between;gap:16px;padding:16px 0 12px;border-bottom:2px solid var(--fg)}\
header.site>a{display:inline-flex;align-items:center;gap:8px;font-weight:800;font-size:26px;letter-spacing:-.04em;text-decoration:none}\
header.site svg{width:26px;height:26px;margin:0}\
header.site nav a{font-weight:700;text-decoration:none}header.site nav a:hover{text-decoration:underline}\
footer{margin-top:2.5rem}\
.btn,button{display:inline-block;font:700 16px var(--sans);background:var(--red);color:#fff;border:0;border-radius:6px;padding:10px 18px;text-decoration:none;cursor:pointer}\
.btn:hover,button:hover{background:#d92d46}\
label{display:block;font-weight:600;margin:.8rem 0 .25rem}\
input,select,textarea{font:inherit;color:inherit;background:var(--bg);border:2px solid var(--fg);border-radius:6px;padding:.5rem .6rem;width:100%}\
table{width:100%;border-collapse:collapse;font-variant-numeric:tabular-nums}\
td,th{text-align:left;padding:8px 0 8px 14px;border-bottom:1px solid var(--line);overflow-wrap:anywhere}\
td:first-child,th:first-child{padding-left:0}\
th{font-size:.9rem;font-weight:600;color:var(--muted)}\
td+td,th+th{white-space:nowrap;text-align:right}\
dl{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1fr);margin:1rem 0}\
dt,dd{margin:0;padding:7px 0;border-bottom:1px solid var(--line);overflow-wrap:anywhere}dt{color:var(--muted);padding-right:16px}\
.today{font-size:3rem;font-weight:800;letter-spacing:-.04em;line-height:1;margin:1.2rem 0 .3rem}.muted{color:var(--muted);font-size:.9rem}\
.facts{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:12px;margin:1.2rem 0 .6rem;padding-top:.8rem;border-top:2px solid var(--fg)}\
.facts p{margin:0;font-size:.95rem;color:var(--muted)}.facts b{display:block;font-size:1.6rem;font-weight:800;letter-spacing:-.02em;line-height:1.15;color:var(--fg)}\
.tabs{display:flex;align-items:baseline;flex-wrap:wrap;gap:4px 18px}.tabs b,.tabs a{padding:4px 0}.tabs b{border-bottom:3px solid var(--bar)}\
svg{max-width:100%}svg.chart,figure svg{display:block;width:100%;height:auto}svg.chart{margin:1rem 0}.lbl{font-size:12px;fill:var(--muted)}.chart .lbl{font-size:14px}.bar{fill:var(--bar)}.alone{fill:#338eda}\
.daystrip{margin:1.5rem 0}.axis{display:flex;justify-content:space-between;font-size:.8rem;color:var(--muted);margin-top:4px}\
.key{display:flex;flex-wrap:wrap;gap:2px 16px;font-size:.9rem;margin:.3rem 0}.key i{display:inline-block;width:11px;height:11px;border-radius:2px;margin-right:6px}\
ul{padding-left:1.2rem;margin:.5rem 0}li{margin:.3rem 0;overflow-wrap:anywhere}\
.board td{padding-top:18px;padding-bottom:18px;vertical-align:top;font-size:1.15rem;font-weight:800}\
.board td:first-child{width:2.5em;color:var(--muted)}.board td:nth-child(2),.board th:nth-child(2){text-align:left;white-space:normal}.board td:last-child{width:5.5em}\
.meter{display:block;height:18px;margin-top:8px;background:var(--track);border-radius:4px;overflow:hidden}.meter i{display:block;height:100%;background:var(--bar)}\
.board .open td{font-weight:600;color:var(--muted);font-size:1rem}.open .meter{background:none;border:2px dashed var(--line)}\
@media(max-width:480px){.chart .lbl{font-size:20px}td,th{padding-left:10px}}";

/// A board lists at least this many places, so a new one isn't a blank page.
const BOARD_PLACES: usize = 7;

/// One place on a board: rank, username, the amount shown and its size.
pub struct Place<'a> {
    pub rank: i64,
    pub username: &'a str,
    pub shown: String,
    pub size: i64,
}

/// A board table with a bar for each person, then the places nobody has taken.
/// `column` names the amounts. No made-up people: open places say they are open.
pub fn board(column: &str, places: &[Place]) -> String {
    let top = places.iter().map(|p| p.size).max().unwrap_or(0).max(1);
    let mut rows = String::new();
    for p in places {
        let name = crate::api::escape(p.username);
        rows.push_str(&format!(
            "<tr><td>{}</td><td><a href='/u/{name}'>{name}</a><span class=meter><i style='width:{}%'></i></span></td><td>{}</td></tr>",
            p.rank,
            p.size * 100 / top,
            p.shown,
        ));
    }
    for i in places.len()..BOARD_PLACES {
        let label = if i == places.len() { "Open place" } else { "" };
        rows.push_str(&format!(
            "<tr class=open><td>{}</td><td>{label}<span class=meter></span></td><td></td></tr>",
            i + 1,
        ));
    }
    format!("<table class=board><tr><th>#</th><th>Who</th><th>{column}</th></tr>{rows}</table>")
}

/// `2026-12-23` as `Dec 23`, with the year when it isn't this one. Anything
/// that isn't a date comes back as it is (not escaped).
pub fn short_date(date: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let parts: Vec<&str> = date.split('-').collect();
    let [year, month, day] = parts[..] else {
        return date.to_string();
    };
    let (Ok(m), Ok(d)) = (month.parse::<usize>(), day.parse::<u32>()) else {
        return date.to_string();
    };
    let Some(name) = m.checked_sub(1).and_then(|m| MONTHS.get(m)) else {
        return date.to_string();
    };
    if ember_core::utc_date(crate::api::now()).starts_with(year) {
        format!("{name} {d}")
    } else {
        format!("{name} {d}, {year}")
    }
}

/// Someone looking at a page in a browser gets errors as a page too, not a
/// line of plain text (or, for an unknown address, nothing). The API and
/// anything that doesn't ask for HTML get the plain answer as before.
pub async fn error_pages(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let may_be_page = !path.starts_with("/api/") && !path.starts_with("/.well-known/");
    let wants_page = may_be_page
        && req
            .headers()
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/html"));
    let mut res = next.run(req).await;
    let status = res.status();
    let is_html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if is_html || !may_be_page || !(status.is_client_error() || status.is_server_error()) {
        return res;
    }
    // The same address answers differently by Accept, so caches must keep both.
    res.headers_mut()
        .append(header::VARY, header::HeaderValue::from_static("accept"));
    if !wants_page {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let text = axum::body::to_bytes(body, 4096).await.unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let text = text.trim();
    let title = match status {
        // Never put a server fault's details on a page.
        s if s.is_server_error() && s != StatusCode::BAD_GATEWAY => "Something broke on the server",
        StatusCode::NOT_FOUND if text.is_empty() => "Page not found",
        _ if text.is_empty() => status.canonical_reason().unwrap_or("That didn't work"),
        _ => text,
    };
    let mut chars = title.chars();
    let title = chars.next().map_or(String::new(), |c| {
        c.to_uppercase().chain(chars).collect::<String>()
    });
    let title = escape(&title);
    let page = format!(
        "{}{HEADER}<h1>{title}</h1><p><a href='/'>Go to the home page</a></p></main>",
        head(&title)
    );
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/html; charset=utf-8"),
    );
    Response::from_parts(parts, axum::body::Body::from(page))
}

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

    async fn get_as(uri: &str, accept: &str) -> (StatusCode, axum::http::HeaderMap, String) {
        let app = crate::api::router(AppState::new(db::open(":memory:").unwrap(), true));
        let req = Request::builder()
            .uri(uri)
            .header("accept", accept)
            .body(Body::empty())
            .unwrap();
        let res = app.oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn a_browser_gets_errors_as_a_page() {
        let html = "text/html,application/xhtml+xml,*/*;q=0.8";
        for (uri, says) in [("/u/nobody", "No such user"), ("/nope", "Page not found")] {
            let (code, headers, body) = get_as(uri, html).await;
            assert_eq!(code, StatusCode::NOT_FOUND);
            assert!(headers["content-type"].to_str().unwrap().contains("html"));
            assert!(headers.contains_key("content-security-policy"), "{uri}");
            assert!(body.contains(&format!("<h1>{says}</h1>")), "{uri}: {body}");
            assert_eq!(body.matches("<main>").count(), 1);
        }
        // A page that exists but not for this method is not "not found".
        let (code, headers, body) = get_as("/auth/login/device", html).await;
        assert_eq!(code, StatusCode::METHOD_NOT_ALLOWED);
        assert!(body.contains("<h1>Method Not Allowed</h1>"), "{body}");
        assert_eq!(headers["vary"], "accept");
        // Scripts and the API still get plain text.
        let (_, headers, body) = get_as("/u/nobody", "*/*").await;
        assert_eq!(body, "no such user");
        assert_eq!(headers["vary"], "accept");
        let (_, headers, body) = get_as("/api/users/nobody", html).await;
        assert!(!headers.contains_key("vary"));
        assert!(!body.contains("<h1>"), "{body}");
    }

    #[tokio::test]
    async fn an_error_page_escapes_the_message_and_hides_server_faults() {
        let app = Router::new()
            .route(
                "/bad",
                axum::routing::get(|| async { (StatusCode::BAD_REQUEST, "<script>x") }),
            )
            .route(
                "/broken",
                axum::routing::get(|| async {
                    (StatusCode::INTERNAL_SERVER_ERROR, "server error: /srv/db")
                }),
            )
            .layer(axum::middleware::from_fn(error_pages));
        let ask = |uri: &str| {
            let req = Request::builder()
                .uri(uri)
                .header("accept", "text/html")
                .body(Body::empty())
                .unwrap();
            app.clone().oneshot(req)
        };
        let body = ask("/bad").await.unwrap().into_body();
        let body = String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap();
        assert!(!body.contains("<script>"), "{body}");
        let body = ask("/broken").await.unwrap().into_body();
        let body = String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap();
        assert!(!body.contains("/srv/db"), "{body}");
        assert!(body.contains("Something broke on the server"));
    }

    #[test]
    fn short_dates_name_another_year() {
        let this_year = ember_core::utc_date(crate::api::now())[..4].to_string();
        assert_eq!(short_date(&format!("{this_year}-03-07")), "Mar 7");
        assert_eq!(short_date("2020-12-23"), "Dec 23, 2020");
        assert_eq!(short_date("junk"), "junk");
        assert_eq!(short_date("2020-13-01"), "2020-13-01");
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
