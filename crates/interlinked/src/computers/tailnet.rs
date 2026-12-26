use std::net::Ipv4Addr;
use std::process::Command;

use anyhow::{ensure, Context, Result};
use serde_json::Value;

use super::ssh;
use crate::state::App;
use crate::workers::Message;

pub struct Peer {
    pub name: String,
    pub system: &'static str,
    pub online: bool,
    pub ip: Ipv4Addr,
}

fn peers(status: &Value) -> Result<Vec<Peer>> {
    ensure!(
        status["BackendState"] == "Running",
        "Connect Tailscale on this Mac first."
    );
    let mut peers = vec![];
    for peer in status["Peer"]
        .as_object()
        .context("No Tailscale peers found")?
        .values()
    {
        let system = match peer["OS"].as_str() {
            Some("windows") => "Windows",
            Some("linux") => "Linux",
            _ => continue,
        };
        let Some(ip) = peer["TailscaleIPs"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|s| s.as_str()?.parse::<Ipv4Addr>().ok())
        else {
            continue;
        };
        let name = peer["DNSName"]
            .as_str()
            .and_then(|dns| dns.split('.').next())
            .filter(|s| !s.contains('@') && ssh::validate(s).is_ok())
            .map(str::to_owned)
            .unwrap_or_else(|| ip.to_string());
        peers.push(Peer {
            name,
            system,
            online: peer["Online"] == true,
            ip,
        });
    }
    peers.sort_by(|a, b| b.online.cmp(&a.online).then(a.name.cmp(&b.name)));
    Ok(peers)
}

fn discover() -> Result<Vec<Peer>> {
    let output = Command::new(crate::remote::tailscale_cli()?)
        .args(["status", "--json"])
        .output()?;
    ensure!(
        output.status.success(),
        "Could not read Tailscale status. Check that the app is running."
    );
    peers(&serde_json::from_slice(&output.stdout)?)
}

impl App {
    pub fn browse_tailnet(&mut self) {
        if self.computers.peers.take().is_some() || self.computers.discovering {
            return;
        }
        if self.demo.is_some() {
            self.computers.error = Some("Tailscale is offline in the demo.".into());
            return;
        }
        self.computers.discovering = true;
        self.computers.error = None;
        let out = self.workers.outbox();
        std::thread::spawn(move || {
            out.send(Message::Tailnet(discover().map_err(|e| format!("{e:#}"))));
        });
    }

    pub fn choose_peer(&mut self, name: &str) {
        let user = self
            .computers
            .address
            .text
            .split_once('@')
            .map(|(user, _)| user);
        let destination = user.map_or_else(|| name.to_string(), |user| format!("{user}@{name}"));
        self.computers.address = rune::TextEdit::new(destination);
        self.computers.address.focused = true;
        self.computers.peers = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finding_computers_is_local_and_selection_does_not_connect() {
        let status = serde_json::json!({"BackendState":"Running","Peer":{
            "off":{"DNSName":"office.tailnet.ts.net.","OS":"windows","Online":false,"TailscaleIPs":["100.70.0.2"]},
            "phone":{"OS":"iOS","Online":true,"TailscaleIPs":["100.70.0.3"]},
            "dev":{"DNSName":"dev.tailnet.ts.net.","OS":"linux","Online":true,"TailscaleIPs":["::1","100.70.0.4"]}
        }});
        let found = peers(&status).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "dev");
        assert_eq!(found[1].system, "Windows");
        let mut s = crate::demo_app(false);
        s.computers.address = rune::TextEdit::new("sam@");
        s.choose_peer(&found[0].name);
        assert_eq!(s.computers.address.text, "sam@dev");
        assert!(s.computers.hosts.is_empty());
    }
}
