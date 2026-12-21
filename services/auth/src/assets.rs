//! The stylesheet and htmx, embedded and served under names that change with their contents, so
//! they can be cached forever.

use std::sync::LazyLock;

use axum::http::header;
use axum::response::IntoResponse;
use sha2::{Digest, Sha256};

const CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/main.css"));
const HTMX: &str = include_str!("../static/htmx-4.0.2.min.js");
/// Already versioned, so it needs no hash.
const HTMX_FILE: &str = "htmx-4.0.2.min.js";

static CSS_PATH: LazyLock<String> = LazyLock::new(|| {
    let hash = Sha256::digest(CSS.as_bytes());
    let short: String = hash[..6].iter().map(|byte| format!("{byte:02x}")).collect();
    format!("/static/main.{short}.css")
});

pub fn css_path() -> &'static str {
    &CSS_PATH
}

pub fn htmx_path() -> String {
    format!("/static/{HTMX_FILE}")
}

const FOREVER: &str = "public, max-age=31536000, immutable";

pub async fn css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, FOREVER)], CSS)
}

pub async fn htmx() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, FOREVER)], HTMX)
}

/// Serve the main site's typefaces under this origin so sign-in also works on a standalone service.
pub async fn font(axum::extract::Path(file): axum::extract::Path<String>) -> axum::response::Response {
    let bytes: &[u8] = match file.as_str() {
        "AlfaSlabOne-Regular.ttf" => include_bytes!("../../../web/static/fonts/AlfaSlabOne-Regular.ttf"),
        "JetBrainsMono-Regular.ttf" => include_bytes!("../../../web/static/fonts/JetBrainsMono-Regular.ttf"),
        _ => return axum::http::StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, "font/ttf"), (header::CACHE_CONTROL, "public, max-age=86400")], bytes).into_response()
}
