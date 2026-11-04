use axum::{
    extract::State,
    http::{header, uri::Authority},
    response::{Html, IntoResponse},
    routing::get,
    Json, Router,
};
use serde::Serialize;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

const HOST: &str = "tunnel.winthermoen.no";

#[derive(Clone, Serialize)]
struct ServerStatus {
    version: &'static str,
    revision: &'static str,
    started_at: String,
}

pub fn matches_host(host: &str) -> bool {
    host.parse::<Authority>().is_ok_and(|authority| {
        let hostname = authority.host();
        hostname
            .strip_suffix('.')
            .unwrap_or(hostname)
            .eq_ignore_ascii_case(HOST)
    })
}

pub fn router(started_at: OffsetDateTime) -> Router {
    let status = ServerStatus {
        version: env!("CARGO_PKG_VERSION"),
        revision: env!("TUNNEL_BUILD_REVISION"),
        started_at: started_at.format(&Rfc3339).expect("valid UTC start time"),
    };

    Router::new()
        .route("/", get(index))
        .route("/ping", get(ping))
        .route("/status", get(server_status))
        .with_state(status)
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../static/index.html"))
}

async fn ping() -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], "pong\n")
}

async fn server_status(State(status): State<ServerStatus>) -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], Json(status))
}
