//! T3's native browser opens one ticketed WebSocket per loopback connection.
use super::server::Host;
use crate::{computers::ssh, state::App};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};
use uuid::Uuid;

// The native tunnel sends only a port. Use distinct aliases so two shared
// computers can both preview localhost:3000 without changing each other's origin.
const FIRST: u16 = 64000;
const END: u16 = 64128;

#[derive(Default)]
pub(super) struct Forwards(Vec<(Uuid, u16)>);

impl Forwards {
    pub fn alias(&mut self, computer: Uuid, port: u16) -> Result<u16> {
        let target = (computer, port);
        let index = self
            .0
            .iter()
            .position(|v| *v == target)
            .unwrap_or(self.0.len());
        ensure!(index < usize::from(END - FIRST), "Too many preview ports");
        if index == self.0.len() {
            self.0.push(target);
        }
        Ok(FIRST + index as u16)
    }
}

pub(super) fn allowed(port: u16, served: u16) -> bool {
    port != 0 && port != served && port != super::mobile::PORT && !(FIRST..END).contains(&port)
}

fn target(app: &App, port: u16) -> Result<(String, u16)> {
    let (id, remote) = *app
        .remote
        .previews
        .0
        .get(usize::from(port - FIRST))
        .context("Unknown preview")?;
    let host = app
        .computers
        .hosts
        .values()
        .find(|c| c.host.id == id && c.host.shared && c.online())
        .context("Preview computer unavailable")?;
    ssh::validate(&host.host.destination)?;
    Ok((host.host.destination.clone(), remote))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueryParams {
    port: u16,
    ws_ticket: String,
}

fn refused(status: StatusCode) -> Response {
    (status, [("x-t3-tunnel-port-refused", "1")]).into_response()
}

pub(super) async fn upgrade(
    State(host): State<Arc<Host>>,
    Query(q): Query<QueryParams>,
    ws: WebSocketUpgrade,
) -> Response {
    if !host.terminal {
        return (StatusCode::FORBIDDEN, [("x-t3-tunnel-disabled", "1")]).into_response();
    }
    if !host.valid_media(&q.ws_ticket).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(permit) = host.tunnels.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let port = q.port;
    let ws = ws.max_frame_size(1024 * 1024).max_message_size(1024 * 1024);
    if (FIRST..END).contains(&port) {
        let Ok((name, remote)) = host.desktop.request(move |app| target(app, port)).await else {
            return refused(StatusCode::FORBIDDEN);
        };
        if !allowed(remote, host.addr.port()) || remote == super::PORT {
            return refused(StatusCode::FORBIDDEN);
        }
        let Ok(mut child) = tokio::process::Command::new("ssh")
            .args(ssh::OPTIONS)
            .args(["-T", "-W", &format!("127.0.0.1:{remote}"), "--", &name])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        else {
            return refused(StatusCode::NOT_FOUND);
        };
        return ws.on_upgrade(move |socket| async move {
            let _permit = permit;
            let reader = child.stdout.take().unwrap();
            let writer = child.stdin.take().unwrap();
            let watch = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    if host
                        .desktop
                        .request(move |app| target(app, port))
                        .await
                        .ok()
                        .as_ref()
                        != Some(&(name.clone(), remote))
                    {
                        break;
                    }
                }
            };
            tokio::select! {
                _ = pump(socket,reader,writer)=>{},
                _ = watch=>{},
            }
            let _ = child.kill().await;
        });
    }
    if !allowed(port, host.addr.port()) {
        return refused(StatusCode::FORBIDDEN);
    }
    let connect = async {
        match TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await {
            Ok(stream) => Ok(stream),
            Err(_) => TcpStream::connect((std::net::Ipv6Addr::LOCALHOST, port)).await,
        }
    };
    let Ok(Ok(stream)) = tokio::time::timeout(Duration::from_secs(5), connect).await else {
        return refused(StatusCode::NOT_FOUND);
    };
    ws.on_upgrade(move |socket| async move {
        let _permit = permit;
        let (reader, writer) = stream.into_split();
        let _ = pump(socket, reader, writer).await;
    })
}

async fn pump(
    socket: WebSocket,
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
) -> Result<()> {
    use futures_util::{SinkExt, StreamExt};
    let (mut out, mut incoming) = socket.split();
    let upload = async {
        while let Some(frame) = incoming.next().await {
            match frame? {
                Message::Binary(data) => writer.write_all(&data).await?,
                Message::Ping(_) | Message::Pong(_) => {}
                _ => break,
            }
        }
        Ok(())
    };
    let download = async {
        let mut buf = vec![0; 64 * 1024];
        loop {
            let n = reader.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            out.send(Message::Binary(buf[..n].to_vec().into())).await?;
        }
        out.close().await?;
        Ok(())
    };
    tokio::select! { result=upload=>result,result=download=>result }
}
