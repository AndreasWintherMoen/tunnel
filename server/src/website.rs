use axum::{
    http::{header, uri::Authority},
    response::{Html, IntoResponse},
    routing::get,
    Router,
};

const HOST: &str = "tunnel.winthermoen.no";

pub fn matches_host(host: &str) -> bool {
    host.parse::<Authority>().is_ok_and(|authority| {
        let hostname = authority.host();
        hostname
            .strip_suffix('.')
            .unwrap_or(hostname)
            .eq_ignore_ascii_case(HOST)
    })
}

pub fn router() -> Router {
    Router::new()
        .route("/", get(index))
        .route("/ping", get(ping))
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../static/index.html"))
}

async fn ping() -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], "pong\n")
}
