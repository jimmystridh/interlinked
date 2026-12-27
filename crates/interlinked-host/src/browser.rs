//! Single-window MCP bridge. Only the owning turn gets the temporary capability file.
use crate::mcp::{Server, Transport};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::Duration;
use tempfile::NamedTempFile;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
pub struct Access {
    pub port: u16,
    pub token: Uuid,
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BrowserAccess")
    }
}

impl Access {
    pub fn provision(&self, servers: &mut Vec<Server>) -> Result<NamedTempFile> {
        let file = NamedTempFile::new()?;
        serde_json::to_writer(&file, self)?;
        let name = "interlinked_browser";
        ensure!(
            !servers.iter().any(|s| s.name == name),
            "The MCP name interlinked_browser is already in use"
        );
        servers.push(Server {
            name: name.into(),
            harness: None,
            folder: None,
            enabled: true,
            transport: Transport::Stdio {
                command: std::env::current_exe()?.to_string_lossy().into(),
                args: vec!["--browser-mcp".into(), file.path().to_string_lossy().into()],
                env: vec![],
            },
        });
        Ok(file)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "name", content = "arguments", deny_unknown_fields)]
pub enum Action {
    #[serde(rename = "preview_snapshot")]
    Snapshot {},
    #[serde(rename = "preview_screenshot")]
    Screenshot {},
    #[serde(rename = "preview_navigate")]
    Navigate { url: String },
    #[serde(rename = "preview_click")]
    Click { selector: String },
    #[serde(rename = "preview_type")]
    Type { selector: String, text: String },
    #[serde(rename = "preview_scroll")]
    Scroll { pixels: i32 },
}

fn tools() -> Value {
    let string = json!({"type":"string","maxLength":4096});
    let target = json!({"selector":string});
    let mut list = Vec::new();
    for (name, description, props, required) in [
        (
            "preview_snapshot",
            "Inspect visible page content and interactive CSS selectors.",
            json!({}),
            vec![],
        ),
        (
            "preview_screenshot",
            "Capture this browser viewport.",
            json!({}),
            vec![],
        ),
        (
            "preview_navigate",
            "Navigate within the shared origin. Relative paths are supported.",
            json!({"url":string}),
            vec!["url"],
        ),
        (
            "preview_click",
            "Click a visible element by CSS selector.",
            target,
            vec!["selector"],
        ),
        (
            "preview_type",
            "Fill a visible text field by CSS selector.",
            json!({"selector":string,"text":string}),
            vec!["selector", "text"],
        ),
        (
            "preview_scroll",
            "Scroll the viewport vertically.",
            json!({"pixels":{"type":"integer"}}),
            vec!["pixels"],
        ),
    ] {
        list.push(json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":props,"required":required,"additionalProperties":false}}));
    }
    json!({"tools":list})
}

fn call(access: &Access, params: &Value) -> Result<Value> {
    let action: Action = serde_json::from_value(
        json!({"name":params["name"],"arguments":params.get("arguments").cloned().unwrap_or(json!({}))}),
    )?;
    let timeout = Duration::from_secs(14);
    let mut tcp = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, access.port).into(), timeout)?;
    tcp.set_read_timeout(Some(timeout))?;
    tcp.set_write_timeout(Some(timeout))?;
    serde_json::to_writer(&tcp, &(access.token, action))?;
    tcp.write_all(b"\n")?;
    let result: Value = serde_json::from_reader(tcp.take(12 * 1024 * 1024))?;
    if let Some(error) = result["error"].as_str() {
        bail!("{}", error)
    }
    if let Some(image) = result["png"].as_str() {
        return Ok(json!({"content":[{"type":"image","mimeType":"image/png","data":image}]}));
    }
    Ok(json!({"content":[{"type":"text","text":result.to_string()}]}))
}

pub fn stdio() -> Result<()> {
    let file = std::env::args_os()
        .nth(2)
        .context("Missing browser access file")?;
    let access: Access = serde_json::from_reader(std::fs::File::open(file)?)?;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    loop {
        let mut line = String::new();
        if input.by_ref().take(65536).read_line(&mut line)? == 0 {
            break;
        }
        ensure!(line.ends_with('\n'), "Oversized browser request");
        let req: Value = serde_json::from_str(&line)?;
        let Some(id) = req.get("id") else { continue };
        let mut response = json!({"jsonrpc":"2.0","id":id});
        match req["method"].as_str() {
            Some("initialize") => {
                response["result"] = json!({"protocolVersion":req["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),"capabilities":{"tools":{}},"serverInfo":{"name":"interlinked-browser","version":env!("CARGO_PKG_VERSION")}})
            }
            Some("ping") => response["result"] = json!({}),
            Some("tools/list") => response["result"] = tools(),
            Some("tools/call") => {
                response["result"] = call(&access, &req["params"]).unwrap_or_else(
                    |e| json!({"isError":true,"content":[{"type":"text","text":e.to_string()}]}),
                )
            }
            _ => response["error"] = json!({"code":-32601,"message":"Unsupported method"}),
        }
        serde_json::to_writer(&mut output, &response)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tools_are_bounded_and_do_not_offer_arbitrary_script_execution() {
        assert_eq!(tools()["tools"].as_array().unwrap().len(), 6);
        for value in [
            json!({"name":"evaluate","arguments":{"js":"1"}}),
            json!({"name":"preview_click","arguments":{"selector":"input","script":"1"}}),
        ] {
            assert!(serde_json::from_value::<Action>(value).is_err());
        }
        let mut servers = vec![];
        let access = Access {
            port: 3304,
            token: Uuid::new_v4(),
        };
        let f = access.provision(&mut servers).unwrap();
        assert!(!serde_json::to_string(&servers)
            .unwrap()
            .contains(&access.token.to_string()));
        let path = f.path().to_path_buf();
        drop(f);
        assert!(!path.exists());
    }
}
