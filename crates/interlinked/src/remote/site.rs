//! The phone web app and the private HTTPS address that Tailscale Serve gives it.
use anyhow::{bail, ensure, Result};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Router,
};
use std::net::SocketAddr;

/// Ends Tailscale Serve when its stdin closes, so the route never outlives Interlinked.
#[cfg(unix)]
const TIED_TO_STDIN: &str = r#"exec 3<&0
"$0" "$@" 3<&- &
served=$!
(read -r _ <&3; kill $served) &
watcher=$!
wait $served
kill $watcher"#;

fn authority(status: &serde_json::Value, port: u16) -> Result<String> {
    let name = status["Self"]["DNSName"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches('.');
    ensure!(
        status["BackendState"] == "Running" && valid_name(name),
        "Connect Tailscale and enable MagicDNS, then try again."
    );
    ensure!(
        status["CertDomains"]
            .as_array()
            .is_some_and(|domains| domains.iter().any(|d| d == name)),
        "Enable HTTPS certificates in your tailnet’s DNS settings, then try again."
    );
    Ok(format!("{name}:{port}"))
}

fn port_busy(config: &serde_json::Value, port: u16) -> bool {
    !config["TCP"][port.to_string()].is_null()
        || config["AllowFunnel"].as_object().is_some_and(|routes| {
            routes
                .iter()
                .any(|(host, on)| host.ends_with(&format!(":{port}")) && on == true)
        })
        || ["Foreground", "Services"].iter().any(|key| {
            config[*key]
                .as_object()
                .is_some_and(|entries| entries.values().any(|v| port_busy(v, port)))
        })
}

async fn inspect(args: &[&str]) -> Result<serde_json::Value> {
    let mut command = tokio::process::Command::from(super::tailscale_command()?);
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        command.args(args).kill_on_drop(true).output(),
    )
    .await??;
    ensure!(
        output.status.success(),
        "Could not check Tailscale. Open Tailscale and check your connection."
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn tied_command(program: &std::path::Path) -> tokio::process::Command {
    #[cfg(unix)]
    let command = {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", TIED_TO_STDIN]).arg(program);
        command
    };
    #[cfg(not(unix))]
    let command = tokio::process::Command::new(program);
    command
}

async fn wait_for_free_port(port: u16) -> Result<()> {
    for _ in 0..12 {
        if !port_busy(&inspect(&["serve", "status", "--json"]).await?, port) {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    bail!("Tailscale port {port} is already in use. Existing routes were left alone.")
}

struct Proxy {
    authority: String,
    child: tokio::process::Child,
    /// Held here because `Child::wait` closes a stdin it still owns.
    _lifeline: Option<tokio::process::ChildStdin>,
}

impl Proxy {
    async fn start(local: SocketAddr) -> Result<Self> {
        use std::process::Stdio;
        let port = super::port();
        let authority = authority(&inspect(&["status", "--json"]).await?, port)?;
        wait_for_free_port(port).await?;
        let mut child = tied_command(&super::tailscale_cli()?)
            .env("TAILSCALE_BE_CLI", "1")
            .args([
                "serve",
                &format!("--https={port}"),
                &format!("http://{local}"),
            ])
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let lifeline = child.stdin.take();
        for _ in 0..20 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            ensure!(
                child.try_wait()?.is_none(),
                "Could not start Tailscale Serve. Check HTTPS permissions and update Tailscale."
            );
            let state = inspect(&["serve", "status", "--json"]).await?;
            if has_proxy(&state, &authority, local) {
                return Ok(Self {
                    authority,
                    child,
                    _lifeline: lifeline,
                });
            }
        }
        bail!("Tailscale did not confirm the private HTTPS address. Check Tailscale Serve permissions.")
    }
}

fn has_proxy(config: &serde_json::Value, authority: &str, local: SocketAddr) -> bool {
    config["Web"][authority]["Handlers"]["/"]["Proxy"] == format!("http://{local}")
        || config["Foreground"]
            .as_object()
            .is_some_and(|entries| entries.values().any(|v| has_proxy(v, authority, local)))
}

pub(super) fn valid_name(name: &str) -> bool {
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

/// Where phones reach the site, checked on every request against DNS rebinding.
#[derive(Clone)]
struct Origin {
    scheme: &'static str,
    authority: String,
}

impl Origin {
    fn url(&self) -> String {
        format!("{}://{}", self.scheme, self.authority)
    }

    fn policy(&self) -> String {
        let socket = self.scheme.replace("http", "ws");
        format!(
            "default-src 'self'; connect-src 'self' {socket}://{}; img-src 'self' blob:; \
             style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; \
             object-src 'none'; form-action 'none'",
            self.authority
        )
    }
}

async fn boundary(
    State(origin): State<Origin>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    if !peer.ip().is_loopback()
        || headers
            .get("host")
            .is_none_or(|v| v != origin.authority.as_str())
        || headers
            .get("origin")
            .is_some_and(|v| v != origin.url().as_str())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert("cache-control", "no-store".parse().unwrap());
    headers.insert("referrer-policy", "no-referrer".parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers
        .entry("content-security-policy")
        .or_insert(origin.policy().parse().unwrap());
    response
}

fn routes(api: Router, origin: Origin) -> Router {
    super::assets::routes(api).layer(middleware::from_fn_with_state(origin, boundary))
}

/// The code is a fragment, so it never reaches a server log.
pub(super) fn pairing_link(url: &str, code: &str) -> String {
    format!("{url}/#pair={code}")
}

pub(super) struct Site {
    pub origin: String,
    served: Origin,
    listener: tokio::net::TcpListener,
    proxy: Option<Proxy>,
}

/// Tests pass their own listener. Everything else goes through Tailscale Serve.
pub(super) async fn prepare(local: Option<tokio::net::TcpListener>) -> Result<Site> {
    let (listener, served, proxy) = if let Some(listener) = local {
        let served = Origin {
            scheme: "http",
            authority: listener.local_addr()?.to_string(),
        };
        (listener, served, None)
    } else {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let proxy = Proxy::start(listener.local_addr()?).await?;
        let served = Origin {
            scheme: "https",
            authority: proxy.authority.clone(),
        };
        (listener, served, Some(proxy))
    };
    Ok(Site {
        origin: served.url(),
        served,
        listener,
        proxy,
    })
}

pub(super) async fn serve(api: Router, site: Site) -> Result<()> {
    let Site {
        served,
        listener,
        mut proxy,
        ..
    } = site;
    let server = axum::serve(
        listener,
        routes(api, served).into_make_service_with_connect_info::<SocketAddr>(),
    );
    let stopped = async {
        match &mut proxy {
            Some(proxy) => drop(proxy.child.wait().await),
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        result = server => Ok(result?),
        _ = stopped => bail!("Tailscale Serve stopped. Interlinked will reconnect automatically."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_site_checks_certificate_and_respects_existing_routes() {
        use serde_json::json;
        let mut status =
            json!({"BackendState":"Running","Self":{"DNSName":"desk.private.ts.net."}});
        assert!(authority(&status, 3774).is_err());
        status["CertDomains"] = json!(["desk.private.ts.net"]);
        let host = authority(&status, 3774).unwrap();
        assert_eq!(host, "desk.private.ts.net:3774");
        let config = json!({"Foreground":{"test":{"TCP":{"3774":{"HTTPS":true}},"Web":{(host.clone()):{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3775"}}}}}}});
        assert!(port_busy(&config, 3774));
        let local = "127.0.0.1:3775".parse().unwrap();
        assert!(has_proxy(&config, &host, local));
        assert!(!has_proxy(&config, "another.ts.net:3774", local));
        assert!(port_busy(
            &json!({"AllowFunnel":{"desk.private.ts.net:3774":true}}),
            3774
        ));
        assert!(!port_busy(&json!({"TCP":{"443":{"HTTPS":true}}}), 3774));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn serve_ends_when_interlinked_exits() {
        let mut child = tied_command(std::path::Path::new("/bin/sleep"))
            .arg("30")
            .stdin(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let lifeline = child.stdin.take();
        let early = std::time::Duration::from_millis(300);
        assert!(tokio::time::timeout(early, child.wait()).await.is_err());
        drop(lifeline);
        tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
            .await
            .expect("Serve outlived its owner")
            .unwrap();
    }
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
        let origin = Origin {
            scheme: "https",
            authority: name.into(),
        };
        let app = routes(Router::new(), origin);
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
                let policy = r.headers()["content-security-policy"].to_str().unwrap();
                assert!(policy.contains("wss://desk.private.ts.net;"));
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
        app.seed_demo_boards();
        let selected = app.selected.clone().unwrap();
        let plan = "1. Freeze the clock\n2. Run the tests ten times";
        let record = &mut app.composers.get_mut(&selected).unwrap().record;
        record
            .plan
            .update(crate::runner::PlanUpdate::Proposal(plan.into()));
        let url = start(&mut app);
        assert_eq!(app.remote.code.as_ref().unwrap().len(), 12);
        let status = pump(&mut app, move || {
            std::process::Command::new("node")
                .arg("tests/phone.cjs")
                .env("DEMO_PAIRING", url)
                .status()
                .unwrap()
        });
        assert!(status.success());
        assert!(app.remote.code.is_none());
        let phones = app.remote.phones.as_ref().unwrap().list();
        assert_eq!(phones.len(), 1);
        assert_eq!(phones[0].0.name, "Test phone");
        assert_eq!(app.composers[&selected].generation, 1);
    }
}
