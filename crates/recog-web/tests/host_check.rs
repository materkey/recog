//! The Host check in front of the whole application: a request sent to a name that is
//! not this server's (what a page behind a re-pointed DNS name sends) gets the same
//! 403 on every route, static file and WebSocket handshake, and the origins of
//! `[web] extra_ws_origins` are names of this server with no other setting.

mod support;

use std::time::Duration;

use axum::http::StatusCode;
use futures_util::StreamExt as _;
use http_body_util::BodyExt as _;
use recog_web::host_check::REFUSAL;
use support::{App, obj, text};
use tokio_tungstenite::tungstenite::Error;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

type Ws = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

const UPGRADE: [(&str, &str); 2] = [("upgrade", "websocket"), ("connection", "upgrade")];

/// The installation of someone who opens the web UI through a reverse proxy: the
/// origin of that page is listed for the live stream, beside the conference hosts.
const PROXIED: &str = r#"[conferences]
jitsi = ["https://meet.example.org"]
matrix = ["https://element.example.org"]

[web]
extra_ws_origins = ["https://recog.example.org:9080"]
"#;

/// An application whose installation configuration is `toml`.
fn app_configured(toml: &str) -> App {
    App::with(|config| {
        let dir = config.repo_root.parent().unwrap().to_path_buf();
        support::write(&dir.join("config.toml"), toml);
        *config = support::config(&dir);
    })
}

async fn answer(app: &App, method: &str, path: &str, headers: &[(&str, &str)]) -> (StatusCode, String) {
    let response = app.response(method, path, headers).await;
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, String::from_utf8(body).unwrap())
}

/// A live-stream handshake as a reverse proxy forwards it: over a local connection,
/// with the Host the browser sent.
async fn forwarded_handshake(port: u16, host: &str, origin: Option<&str>) -> Result<Ws, Error> {
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut request = format!("ws://{host}/api/live/stream").into_client_request().unwrap();
    if let Some(origin) = origin {
        request.headers_mut().insert("origin", origin.parse().unwrap());
    }
    tokio_tungstenite::client_async(request, stream).await.map(|(ws, _)| ws)
}

#[tokio::test]
async fn foreign_host_when_any_route_file_or_handshake_is_requested_then_403_says_what_to_configure() {
    let app = App::new();
    for (method, path, upgrade) in [
        ("GET", "/", false),
        ("GET", "/api/meetings", false),
        ("DELETE", "/api/meetings/m", false),
        ("PUT", "/api/privacy", false),
        ("GET", "/static/app.js", false),
        ("GET", "/api/nope", false),
        ("POST", "/api/readiness/macos-permissions", false),
        ("GET", "/api/readiness/macos-permissions", false),
        ("GET", "/api/live/stream", true),
        ("GET", "/api/meetings/m/watch", true),
    ] {
        let mut headers = vec![("host", "evil.example:9080")];
        if upgrade {
            headers.extend(UPGRADE);
        }

        let response = app.response(method, path, &headers).await;

        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(response.headers()["content-type"], "text/plain; charset=utf-8", "{method} {path}");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body, REFUSAL.as_bytes(), "{method} {path}");
    }
    assert!(REFUSAL.contains("[web] extra_ws_origins") && REFUSAL.contains("recog service restart frontend"));
    assert!(!REFUSAL.contains("evil.example"));
}

#[tokio::test]
async fn local_name_ip_literal_or_no_host_when_requested_then_served() {
    let app = App::new();
    for host in ["localhost:9080", "LOCALHOST.", "127.0.0.1:9080", "[::1]:9080", "192.0.2.10"] {
        let (status, _) = answer(&app, "HEAD", "/static/app.js", &[("host", host)]).await;

        assert_eq!(status, StatusCode::OK, "{host}");
    }
    assert_eq!(answer(&app, "HEAD", "/static/app.js", &[]).await.0, StatusCode::OK);
}

#[tokio::test]
async fn two_hosts_or_a_foreign_uri_authority_when_requested_then_403() {
    let app = App::new();

    let twice = answer(&app, "HEAD", "/static/app.js", &[("host", "localhost"), ("host", "localhost")]).await;
    assert_eq!(twice.0, StatusCode::FORBIDDEN);
    // HTTP/2 names the host in the request URI and sends no Host header.
    assert_eq!(
        answer(&app, "GET", "http://evil.example/api/meetings", &[]).await,
        (StatusCode::FORBIDDEN, REFUSAL.into())
    );
    assert_eq!(answer(&app, "HEAD", "http://127.0.0.1:9080/static/app.js", &[]).await.0, StatusCode::OK);
    // A local Host does not cover for a foreign name in the request line.
    assert_eq!(
        answer(&app, "GET", "http://evil.example/api/meetings", &[("host", "localhost:9080")]).await,
        (StatusCode::FORBIDDEN, REFUSAL.into())
    );
}

#[tokio::test]
async fn origin_listed_for_the_live_stream_when_the_ui_is_opened_under_it_then_its_host_is_served() {
    // given: only `[web] extra_ws_origins` names the page, as before the Host check
    let app = app_configured(PROXIED);

    // when / then: the proxy passes the browser's Host through, with or without a port
    for host in ["recog.example.org:9080", "recog.example.org"] {
        let (status, _) = answer(&app, "HEAD", "/static/app.js", &[("host", host)]).await;
        assert_eq!(status, StatusCode::OK, "{host}");
    }
    // then: another name is refused, and so are the conference hosts, whose pages
    // may open the sockets but are not this server
    for host in ["evil.example:9080", "meet.example.org", "element.example.org"] {
        let refused = answer(&app, "GET", "/api/meetings", &[("host", host)]).await;
        assert_eq!(refused, (StatusCode::FORBIDDEN, REFUSAL.into()), "{host}");
    }
}

#[tokio::test]
async fn forwarded_handshake_when_the_host_is_the_listed_origin_then_the_live_stream_opens() {
    let app = app_configured(PROXIED);
    let port = app.serve().await;

    let mut ws =
        forwarded_handshake(port, "recog.example.org:9080", Some("https://recog.example.org:9080")).await.unwrap();

    let init = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(text(&obj(init.to_text().unwrap()), "type"), "init");
    let refused = forwarded_handshake(port, "evil.example:9080", None).await;
    assert!(matches!(&refused, Err(Error::Http(response)) if response.status() == 403), "{refused:?}");
    assert_eq!(app.state.live_watcher.client_count(), 1);
}
