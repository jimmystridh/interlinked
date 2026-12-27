use agent_history_lib::{Harness, HistoryRoots};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Limit {
    pub label: String,
    pub used: f64,
    pub reset: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct Health {
    pub account: String,
    pub version: String,
    pub ready: bool,
    pub limits: Vec<Limit>,
    pub note: String,
}

pub fn home(roots: &HistoryRoots, h: Harness) -> PathBuf {
    if h == Harness::Antigravity {
        return roots.gemini_home.clone();
    }
    if h == Harness::Codex {
        roots.codex_home.clone()
    } else {
        roots.claude_projects.parent().unwrap().to_owned()
    }
}

pub fn env_home(h: Harness, dir: &Path) -> Option<(&'static str, PathBuf)> {
    if h == Harness::Antigravity {
        return None;
    }
    if h == Harness::Claude
        && dirs::home_dir().is_some_and(|p| p.join(".claude") == dir)
        && std::env::var_os("CLAUDE_CONFIG_DIR").is_none()
    {
        return None;
    }
    Some((
        if h == Harness::Codex {
            "CODEX_HOME"
        } else {
            "CLAUDE_CONFIG_DIR"
        },
        dir.to_owned(),
    ))
}

pub fn limits(value: &Value) -> Vec<Limit> {
    let mut result = Vec::new();
    let data = value
        .get("rateLimits")
        .or_else(|| value.get("rate_limits"))
        .unwrap_or(value);
    for (field, label) in [
        ("primary", "Primary"),
        ("secondary", "Secondary"),
        ("five_hour", "5 hours"),
        ("seven_day", "Weekly"),
        ("seven_day_opus", "Opus weekly"),
        ("seven_day_sonnet", "Sonnet weekly"),
    ] {
        let item = &data[field];
        let Some(used) = item["usedPercent"]
            .as_f64()
            .or_else(|| item["utilization"].as_f64())
        else {
            continue;
        };
        let reset = item["resetsAt"].as_i64().or_else(|| {
            item["resets_at"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp())
        });
        let label = match item["windowDurationMins"].as_i64() {
            Some(10080) => "Weekly".to_string(),
            Some(n) if n % 60 == 0 => format!("{} hours", n / 60),
            Some(n) => format!("{n} min"),
            None => label.into(),
        };
        result.push(Limit { label, used, reset });
    }
    result
}

pub fn claude_account(init: &Value, usage: &Value) -> Result<Health> {
    let a = init
        .get("account")
        .context("Claude did not report an account")?;
    let email = a["email"].as_str();
    let source = [&a["apiKeySource"], &a["tokenSource"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.is_empty() && *s != "none");
    let ready = email.is_some() || source.is_some();
    let mut account = email.or(source).unwrap_or("Sign in required").to_owned();
    if let Some(plan) = usage["subscription_type"]
        .as_str()
        .or_else(|| a["subscriptionType"].as_str())
    {
        account.push_str(&format!(" · {plan}"));
    }
    Ok(Health {
        ready,
        account,
        limits: limits(usage),
        version: init["claude_code_version"]
            .as_str()
            .unwrap_or_default()
            .into(),
        note: String::new(),
    })
}
