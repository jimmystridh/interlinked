use anyhow::{ensure, Result};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use std::net::SocketAddr;

pub(super) const PORT: u16 = 3775;

fn valid_name(name: &str) -> bool {
    name.ends_with(".ts.net")
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

pub(super) fn domain() -> Result<Option<String>> {
    let Some(value) = std::env::var_os("INTERLINKED_MOBILE_DOMAIN") else {
        return Ok(None);
    };
    let name = value.to_string_lossy();
    ensure!(
        valid_name(&name),
        "Set INTERLINKED_MOBILE_DOMAIN to the full lowercase Tailscale DNS name"
    );
    Ok(Some(name.into_owned()))
}

async fn boundary(
    State(domain): State<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    if !peer.ip().is_loopback()
        || headers.get("host").is_none_or(|v| v != domain.as_str())
        || headers
            .get("origin")
            .is_some_and(|v| v != format!("https://{domain}").as_str())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert("cache-control", "no-store".parse().unwrap());
    headers.insert("referrer-policy", "no-referrer".parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    let policy=format!("default-src 'self'; connect-src 'self' wss://{domain}; img-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; object-src 'none'; form-action 'none'");
    headers
        .entry("content-security-policy")
        .or_insert(policy.parse().unwrap());
    response
}

fn routes(api: Router, domain: String) -> Router {
    assets(api).layer(middleware::from_fn_with_state(domain, boundary))
}

pub(super) fn assets(api: Router) -> Router {
    let mut router = api;
    for (path, mime, body) in [
        (
            "/",
            "text/html; charset=utf-8",
            include_str!("mobile/index.html"),
        ),
        ("/app.js", "text/javascript", include_str!("mobile/app.js")),
        (
            "/sync.js",
            "text/javascript",
            include_str!("mobile/sync.js"),
        ),
        ("/app.css", "text/css", include_str!("mobile/app.css")),
        (
            "/worker.js",
            "text/javascript",
            include_str!("mobile/worker.js"),
        ),
        (
            "/icon.svg",
            "image/svg+xml",
            include_str!("mobile/icon.svg"),
        ),
        (
            "/app.webmanifest",
            "application/manifest+json",
            include_str!("mobile/app.webmanifest"),
        ),
    ] {
        router = router.route(
            path,
            get(move || async move {
                let headers = [("content-type", mime)];
                #[cfg(debug_assertions)]
                if std::env::var("INTERLINKED_MOBILE_DEV").as_deref() == Ok("1") {
                    let name = if path == "/" {
                        "index.html"
                    } else {
                        &path[1..]
                    };
                    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("src/remote/mobile")
                        .join(name);
                    return match tokio::task::spawn_blocking(move || std::fs::read(file)).await {
                        Ok(Ok(bytes)) => (headers, bytes).into_response(),
                        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    };
                }
                (headers, body).into_response()
            }),
        );
    }
    router
}

pub(super) async fn serve(api: Router, domain: Option<String>) -> Result<()> {
    let Some(domain) = domain else {
        return std::future::pending().await;
    };
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, PORT)).await?;
    axum::serve(
        listener,
        routes(api, domain).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn only_the_configured_https_origin_can_use_the_proxy() {
        let name = "desk.private.ts.net";
        for invalid in [
            "localhost",
            "evil.ts.net.example.com",
            "a.ts.net:8080",
            "https://desk.ts.net",
            "*.ts.net",
            "a..ts.net",
        ] {
            assert!(!valid_name(invalid));
        }
        assert!(valid_name(name));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = routes(Router::new(), name.into());
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap()
        });
        let client = reqwest::Client::new();
        for (host, origin, status) in [
            (name, "https://desk.private.ts.net", 200),
            (name, "http://desk.private.ts.net", 403),
            ("wrong.ts.net", "https://desk.private.ts.net", 403),
            (name, "https://other.ts.net", 403),
        ] {
            let r = client
                .get(format!("http://{addr}/"))
                .header("host", host)
                .header("origin", origin)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), status);
            if status == 200 {
                assert!(r.text().await.unwrap().contains("app.webmanifest"));
            }
        }
        task.abort();
    }

    #[test]
    #[ignore = "Requires Node, Playwright and a local Chromium browser"]
    fn browser_pairs_sends_and_recovers() {
        use super::super::tests::{fixture, pump, start};
        let mut app = fixture();
        let selected = app.selected.clone().unwrap();
        let url = start(&mut app, std::net::Ipv4Addr::LOCALHOST);
        let status = pump(&mut app, move || {
            std::process::Command::new("node")
                .arg("tests/mobile.cjs")
                .env("DEMO_PAIRING", url)
                .status()
                .unwrap()
        });
        assert!(status.success());
        assert_eq!(app.composers[&selected].generation, 1);
    }
}
