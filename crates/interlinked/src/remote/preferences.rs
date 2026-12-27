use crate::{
    mcp::{Manager, Server, Transport},
    models::{Choice, Model},
    state::App,
    workspace::Mode,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};

pub(super) fn permission(app: &App, v: &Value) -> Result<Mode> {
    if v == "approval-required" {
        return Ok(Mode::Supervised);
    }
    ensure!(app.remote.manage, "Enable phone agent settings first.");
    match v.as_str() {
        Some("auto-accept-edits") => Ok(Mode::Edits),
        Some("auto") => Ok(Mode::Auto),
        Some("full-access") => Ok(Mode::Full),
        _ => bail!("Unsupported mode"),
    }
}

pub(super) fn capabilities(model: &Model) -> Value {
    let mut list = Vec::new();
    for (id, label, values) in [
        ("reasoningEffort", "Reasoning", &model.efforts),
        ("serviceTier", "Service tier", &model.tiers),
    ] {
        if values.is_empty() {
            continue;
        }
        let mut choices = vec![json!({"id":"default","label":"Provider default","isDefault":true})];
        choices.extend(
            values
                .iter()
                .filter(|v| v.as_str() != "default")
                .map(|v| json!({"id":v,"label":v})),
        );
        list.push(json!({"type":"select","id":id,"label":label,"options":choices}));
    }
    if list.is_empty() {
        Value::Null
    } else {
        json!({"optionDescriptors":list})
    }
}

pub(super) fn options(choice: &mut Choice, model: &Model, opts: &Value) -> Result<()> {
    for (id, values, out) in [
        ("reasoningEffort", &model.efforts, &mut choice.effort),
        ("serviceTier", &model.tiers, &mut choice.tier),
    ] {
        let value = opts.get(id).or_else(|| {
            opts.as_array()?
                .iter()
                .find(|x| x["id"] == id)?
                .get("value")
        });
        if let Some(value) = value {
            let value = value.as_str().context("Invalid model option")?;
            ensure!(
                value == "default" || values.iter().any(|v| v == value),
                "Option unavailable for selected model"
            );
            *out = (value != "default").then(|| value.to_owned());
        }
    }
    Ok(())
}

fn shared(server: &Server) -> bool {
    server.harness.is_none()
        && server.folder.is_none()
        && match &server.transport {
            Transport::Stdio { env, .. } => env.is_empty(),
            Transport::Http { bearer, url } => {
                bearer.is_none()
                    && url::Url::parse(url)
                        .is_ok_and(|u| u.query().is_none() && u.fragment().is_none())
            }
        }
}
pub(super) fn configure(app: &App, config: &mut Value) -> Result<()> {
    if !app.remote.manage {
        return Ok(());
    }
    if let Some(providers) = config["providers"].as_array_mut() {
        for p in providers {
            p["supportedRuntimeModes"] = json!([
                "approval-required",
                "auto-accept-edits",
                "auto",
                "full-access"
            ]);
        }
    }
    let mut servers = json!({});
    for s in interlinked_host::mcp::read(&app.settings)?
        .iter()
        .filter(|s| shared(s))
    {
        let transport = match &s.transport {
            Transport::Stdio { command, args, .. } => {
                json!({"type":"stdio","command":command,"args":args,"env":[]})
            }
            Transport::Http { url, .. } => json!({"type":"http","url":url,"headers":[]}),
        };
        servers[&s.name] = json!({"enabled":s.enabled,"transport":transport});
    }
    config["settings"]["mcpServers"] = servers;
    Ok(())
}
pub(super) fn update(app: &mut App, patch: &Value) -> Result<()> {
    ensure!(app.remote.manage, "Phone agent settings are disabled.");
    ensure!(
        patch.as_object().is_some_and(|p| p.len() == 1),
        "Only MCP settings are supported."
    );
    let changes = patch["mcpServers"]
        .as_object()
        .context("Use the Mac for these settings.")?;
    let old = interlinked_host::mcp::read(&app.settings)?;
    let mut servers = old.clone();
    for (name, value) in changes {
        ensure!(
            !servers.iter().any(|s| s.name == *name && !shared(s)),
            "Manage scoped servers or credentials on the host."
        );
        servers.retain(|s| s.name != *name);
        if value.is_null() {
            continue;
        }
        let t = &value["transport"];
        for key in ["headers", "env", "oauth"] {
            ensure!(
                t[key].is_null() || t[key].as_array().is_some_and(Vec::is_empty),
                "Configure credentials on the host."
            );
        }
        let transport = match t["type"].as_str() {
            Some("stdio") => Transport::Stdio {
                command: t["command"].as_str().context("Missing command")?.into(),
                args: serde_json::from_value(t.get("args").cloned().unwrap_or(json!([])))?,
                env: vec![],
            },
            Some("http") => Transport::Http {
                url: t["url"].as_str().context("Missing URL")?.into(),
                bearer: None,
            },
            _ => bail!("Unsupported MCP server"),
        };
        let server = Server {
            name: name.clone(),
            harness: None,
            folder: None,
            enabled: value["enabled"].as_bool().unwrap_or(true),
            transport,
        };
        server.validate()?;
        ensure!(shared(&server), "Keep private URLs on the host.");
        servers.push(server);
    }
    ensure!(servers.len() <= 128, "Too many servers");
    Manager {
        servers: old,
        ..Default::default()
    }
    .store(&app.settings, servers)?;
    app.remote.notify(false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_need_explicit_grant_and_cannot_set_credentials() {
        let mut s = crate::demo_app(false);
        let mut patch = json!({"mcpServers":{"demo":{"transport":{"type":"http","url":"https://example.org/mcp"}}}});
        assert!(update(&mut s, &patch).is_err());
        assert!(permission(&s, &json!("full-access")).is_err());
        s.remote.manage = true;
        update(&mut s, &patch).unwrap();
        let mut config = json!({});
        configure(&s, &mut config).unwrap();
        assert_eq!(
            config["settings"]["mcpServers"]["demo"]["transport"]["url"],
            "https://example.org/mcp"
        );
        patch["mcpServers"]["demo"]["transport"]["headers"] =
            json!([{"name":"key","value":"example"}]);
        assert!(update(&mut s, &patch).is_err());
        update(&mut s, &json!({"mcpServers":{"demo":null}})).unwrap();
        assert!(interlinked_host::mcp::read(&s.settings).unwrap().is_empty());
    }
}
