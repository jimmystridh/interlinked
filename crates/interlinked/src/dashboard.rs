use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::thread;
use std::time::Duration;

use agent_history_lib::{Settings, TokenUsage};
use anyhow::{bail, ensure, Context, Result};
use interlinked_host::protocol::{Event, Request};
use interlinked_host::usage::{self, Quota, Sample};
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::state::App;
use crate::workers::Message;
use crate::workspace::Panel;

const RATES: &str = "usage_rates";
const PRICES: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";

#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub enum Group {
    #[default]
    Harness,
    Project,
    Model,
    Computer,
    Day,
}
#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub enum Page {
    #[default]
    Overview,
    Rates,
    Limits,
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cached: f64,
}
impl Rates {
    fn valid(self) -> bool {
        [self.input, self.output, self.cached]
            .iter()
            .all(|n| (0.0..=1_000_000.0).contains(n))
    }
    fn estimate(self, t: TokenUsage) -> f64 {
        (self.input * t.input as f64
            + self.output * t.output as f64
            + self.cached * t.cached as f64)
            / 1_000_000.0
    }
}
type Prices = BTreeMap<String, Rates>;

pub enum Update {
    Samples(String, Result<Vec<Sample>, String>),
    Quotas(String, Result<Vec<Quota>, String>),
    Prices(Result<(Prices, String), String>),
}

#[derive(Default)]
pub struct Dashboard {
    pub page: Page,
    pub loading: usize,
    pub checking: usize,
    pub downloading: bool,
    pub days: u32,
    pub grouping: Group,
    pub samples: BTreeMap<String, Vec<Sample>>,
    pub quotas: BTreeMap<String, Vec<Quota>>,
    pub errors: Vec<String>,
    pub limit_errors: Vec<String>,
    pub host: Option<String>,
    pub custom: Prices,
    public: Prices,
    pub updated: Option<String>,
    pub model: TextEdit,
    pub rates: [TextEdit; 3],
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Total {
    pub tokens: TokenUsage,
    pub measured: usize,
    pub estimated: usize,
    pub cost: f64,
}
impl Total {
    fn add(&mut self, tokens: TokenUsage, rates: Option<Rates>) {
        self.tokens.input = self.tokens.input.saturating_add(tokens.input);
        self.tokens.output = self.tokens.output.saturating_add(tokens.output);
        self.tokens.cached = self.tokens.cached.saturating_add(tokens.cached);
        self.measured += 1;
        if let Some(price) = rates {
            self.cost += price.estimate(tokens);
            self.estimated += 1;
        }
    }
}

#[derive(Default)]
pub struct Report {
    pub total: Total,
    pub skipped: usize,
    pub groups: Vec<(String, Total)>,
}

pub struct Pool {
    pub hosts: Vec<String>,
    pub limits: BTreeMap<String, crate::providers::Limit>,
}

pub fn count(usage: TokenUsage) -> u64 {
    usage
        .input
        .saturating_add(usage.output)
        .saturating_add(usage.cached)
}

fn parse_prices(data: &Value) -> Result<Prices> {
    let mut prices = Prices::new();
    for (name, row) in data.as_object().context("Missing price table")? {
        let (Some(input), Some(output)) = (
            row["input_cost_per_token"].as_f64(),
            row["output_cost_per_token"].as_f64(),
        ) else {
            continue;
        };
        if name.len() > 200 || name.starts_with("sample_") || (input == 0. && output == 0.) {
            continue;
        }
        let rate = Rates {
            input: input * 1e6,
            output: output * 1e6,
            cached: row["cache_read_input_token_cost"].as_f64().unwrap_or(input) * 1e6,
        };
        if rate.valid() {
            prices.insert(name.to_owned(), rate);
        }
    }
    ensure!(!prices.is_empty(), "Price table was empty");
    Ok(prices)
}

fn fetch_prices(cache: &Settings) -> Result<(Prices, String)> {
    let reply = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(30))
        .build()
        .get(PRICES)
        .call()?;
    let prices = parse_prices(&serde_json::from_reader(
        reply.into_reader().take(16 * 1024 * 1024),
    )?)?;
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    cache.update(|map| {
        map.insert("prices".into(), json!(&prices));
        map.insert("updated".into(), json!(&date));
    })?;
    Ok((prices, date))
}

impl Dashboard {
    pub fn load(settings: &Settings) -> Self {
        Self {
            custom: serde_json::from_value(settings.section(RATES).into()).unwrap_or_default(),
            ..Default::default()
        }
    }

    pub fn price(&self, model: &str) -> Option<Rates> {
        self.custom
            .get(model)
            .or_else(|| self.public.get(model))
            .copied()
            .filter(|r| r.valid())
    }

    pub fn edit(&mut self, model: String) {
        self.page = Page::Rates;
        self.model = TextEdit::new(&model);
        self.error = None;
        self.rates = self
            .price(&model)
            .map(|p| [p.input, p.output, p.cached].map(|n| TextEdit::new(n.to_string())))
            .unwrap_or_default();
    }

    fn set(&mut self, settings: &Settings, remove: bool) -> Result<()> {
        let model = self.model.text.trim();
        ensure!(
            !model.is_empty() && model.len() <= 256 && !model.contains(char::is_control),
            "Enter a model ID."
        );
        let rates = if remove {
            None
        } else {
            let field = |i: usize| {
                self.rates[i]
                    .text
                    .trim()
                    .parse::<f64>()
                    .context("Enter all three rates as numbers.")
            };
            let r = Rates {
                input: field(0)?,
                output: field(1)?,
                cached: field(2)?,
            };
            ensure!(r.valid(), "Use non-negative rates up to $1,000,000.");
            Some(r)
        };
        settings.update_section(RATES, |map| {
            if let Some(r) = rates {
                map.insert(model.into(), json!(r));
            } else {
                map.remove(model);
            }
        })?;
        self.custom = serde_json::from_value(settings.section(RATES).into())?;
        self.page = Page::Overview;
        Ok(())
    }

    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Samples(host, result) => {
                self.loading = self.loading.saturating_sub(1);
                match result {
                    Ok(samples) => {
                        self.samples.insert(host, samples);
                    }
                    Err(e) => self.errors.push(format!("{host} · {e}")),
                }
            }
            Update::Quotas(host, result) => {
                self.checking = self.checking.saturating_sub(1);
                match result {
                    Ok(quotas) if !quotas.is_empty() => {
                        self.quotas.insert(host, quotas);
                    }
                    Ok(_) => self
                        .limit_errors
                        .push(format!("{host} · No limits reported")),
                    Err(e) => self.limit_errors.push(format!("{host} · {e}")),
                }
            }
            Update::Prices(result) => {
                self.downloading = false;
                match result {
                    Ok((prices, date)) => {
                        self.public = prices;
                        self.updated = Some(date);
                    }
                    Err(e) => self.error = Some(e),
                }
            }
        }
    }

    pub fn pools(&self) -> BTreeMap<String, Pool> {
        let mut pools = BTreeMap::new();
        for (host, records) in &self.quotas {
            for record in records {
                let account = &record.account;
                let identity = account.split(" · ").next().unwrap_or(account);
                let name = if identity.contains('@') {
                    identity.trim().to_lowercase()
                } else {
                    format!("{account} · {host}")
                };
                let key = format!("{} · {name}", record.harness.label());
                let pool = pools.entry(key).or_insert_with(|| Pool {
                    hosts: vec![],
                    limits: BTreeMap::new(),
                });
                pool.hosts.push(host.clone());
                for limit in &record.limits {
                    let current = pool
                        .limits
                        .entry(limit.label.clone())
                        .or_insert_with(|| limit.clone());
                    if limit.used > current.used {
                        current.clone_from(limit);
                    }
                }
            }
        }
        pools
    }

    pub fn report(&self, now: i64) -> Report {
        let mut report = Report::default();
        let mut groups = HashMap::<String, Total>::new();
        let cutoff = now.saturating_sub(i64::from(self.days) * 86_400_000);
        for (host, samples) in &self.samples {
            if self.host.as_ref().is_some_and(|h| h != host) {
                continue;
            }
            for sample in samples {
                if self.days != 0 && sample.when < cutoff {
                    continue;
                }
                let Some(u) = sample.tokens.filter(|t| !t.is_empty()) else {
                    report.skipped += 1;
                    continue;
                };
                let name = match self.grouping {
                    Group::Harness => sample.harness.label().to_string(),
                    Group::Project => sample.project.clone(),
                    Group::Computer => host.clone(),
                    Group::Model => sample
                        .model
                        .clone()
                        .unwrap_or_else(|| "Mixed or unknown".into()),
                    Group::Day => chrono::DateTime::from_timestamp_millis(sample.when)
                        .filter(|_| sample.when > 0)
                        .map(|t| {
                            t.with_timezone(&chrono::Local)
                                .format("%Y-%m-%d")
                                .to_string()
                        })
                        .unwrap_or_else(|| "Unknown date".into()),
                };
                let rate = sample.model.as_deref().and_then(|m| self.price(m));
                groups.entry(name).or_default().add(u, rate);
                report.total.add(u, rate);
            }
        }
        report.groups = groups.into_iter().collect();
        if self.grouping == Group::Day {
            report.groups.sort_by(|a, b| b.0.cmp(&a.0));
        } else {
            report
                .groups
                .sort_by_key(|(name, u)| (std::cmp::Reverse(count(u.tokens)), name.clone()));
        }
        report
    }
}

impl App {
    fn usage_cache(&self) -> Settings {
        Settings::at(self.roots.data_dir.join("usage-prices.json"))
    }

    fn usage_hosts(&self) -> Vec<Option<String>> {
        let mut hosts = vec![None];
        if self.demo.is_none() {
            hosts.extend(
                self.computers
                    .hosts
                    .values()
                    .filter(|c| c.online())
                    .map(|c| Some(c.host.destination.clone())),
            );
        }
        hosts
    }

    pub fn save_rate(&mut self, remove: bool) {
        self.dashboard.error = self
            .dashboard
            .set(&self.settings, remove)
            .err()
            .map(|e| e.to_string());
    }

    pub fn download_rates(&mut self) {
        if self.demo.is_some() || self.dashboard.downloading {
            return;
        }
        self.dashboard.downloading = true;
        self.dashboard.error = None;
        let cache = self.usage_cache();
        let out = self.workers.outbox();
        thread::spawn(move || {
            let update = Update::Prices(
                fetch_prices(&cache).map_err(|e| format!("Could not update prices. {e}")),
            );
            out.send(Message::Usage(update));
        });
    }

    pub fn check_limits(&mut self) {
        self.dashboard.page = Page::Limits;
        if self.demo.is_some() || self.dashboard.checking != 0 {
            return;
        }
        self.dashboard.quotas.clear();
        self.dashboard.limit_errors.clear();
        for dest in self.usage_hosts() {
            self.dashboard.checking += 1;
            let name = dest.clone().unwrap_or_else(|| "This Mac".into());
            let out = self.workers.outbox();
            let roots = self.roots.clone();
            thread::spawn(move || {
                let job = || -> Result<_> {
                    if let Some(host) = dest {
                        let Event::AccountLimits(records) =
                            crate::computers::ssh::fetch(&host, Request::AccountLimits)?
                        else {
                            bail!("Update interlinked-host")
                        };
                        Ok(records)
                    } else {
                        Ok(usage::quotas(&roots))
                    }
                };
                out.send(Message::Usage(Update::Quotas(
                    name,
                    job().map_err(|e| e.to_string()),
                )));
            });
        }
    }

    pub fn show_dashboard(&mut self) {
        self.panel = Some(Panel::Usage);
        self.dashboard.page = Page::Overview;
        if self.dashboard.loading != 0 {
            return;
        }
        self.dashboard.samples.clear();
        self.dashboard.errors.clear();
        self.dashboard.host = None;
        let cache = self.usage_cache();
        if self.dashboard.updated.is_none() && !self.dashboard.downloading {
            let out = self.workers.outbox();
            thread::spawn(move || {
                let mut values = cache.read();
                if let (Some(prices), Some(Value::String(date))) =
                    (values.remove("prices"), values.remove("updated"))
                {
                    if let Ok(data) = serde_json::from_value::<Prices>(prices) {
                        out.send(Message::Usage(Update::Prices(Ok((data, date)))));
                    }
                }
            });
        }
        for dest in self.usage_hosts() {
            self.dashboard.loading += 1;
            let name = dest.clone().unwrap_or_else(|| "This Mac".into());
            let out = self.workers.outbox();
            let history = self.workers.history.clone();
            thread::spawn(move || {
                let job = || -> Result<_> {
                    if let Some(host) = dest {
                        let Event::UsageReport(samples) =
                            crate::computers::ssh::fetch(&host, Request::UsageReport)?
                        else {
                            bail!("Update interlinked-host")
                        };
                        Ok(samples)
                    } else {
                        Ok(usage::collect(&history))
                    }
                };
                out.send(Message::Usage(Update::Samples(
                    name,
                    job().map_err(|e| e.to_string()),
                )));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Limit;
    use agent_history_lib::Harness;

    fn sample(when: i64, model: Option<&str>) -> Sample {
        Sample {
            when,
            harness: Harness::Codex,
            project: "api".into(),
            model: model.map(String::from),
            tokens: Some(TokenUsage {
                input: 1_000_000,
                cached: 500_000,
                output: 100_000,
            }),
        }
    }

    #[test]
    fn costs_include_only_measured_and_priced_sessions_and_respect_host_and_date() {
        let mut d = Dashboard {
            public: parse_prices(&json!({
                 "demo":{
                     "input_cost_per_token":0.000002,
                     "output_cost_per_token":0.00001,
                     "cache_read_input_token_cost":0.0000002
                 }
            }))
            .unwrap(),
            ..Default::default()
        };
        d.samples.insert(
            "Local".into(),
            vec![sample(900_000_000, Some("demo")), sample(800_000_000, None)],
        );
        d.samples.insert(
            "Remote".into(),
            vec![
                sample(0, Some("demo")),
                Sample {
                    tokens: None,
                    ..sample(900_000_000, None)
                },
            ],
        );
        let all = d.report(900_000_000);
        assert_eq!(
            (all.total.measured, all.skipped, all.total.estimated),
            (3, 1, 2)
        );
        assert_eq!(all.total.cost, 6.2);
        d.days = 7;
        d.grouping = Group::Computer;
        assert_eq!(d.report(900_000_000).groups.len(), 1);
        d.host = Some("Local".into());
        d.grouping = Group::Model;
        let filtered = d.report(900_000_000);
        assert_eq!(
            (
                filtered.groups.len(),
                filtered.total.measured,
                filtered.total.cost,
                filtered.skipped
            ),
            (2, 2, 3.1, 0)
        );
    }

    #[test]
    fn valid_overrides_survive_restart_and_clear_back_to_reference() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::at(dir.path().join("config.json"));
        let mut d = Dashboard::load(&settings);
        d.edit("test-model".into());
        for bad in ["-1", "NaN", "inf", "x", ""] {
            d.rates = [bad, "2", "3"].map(TextEdit::new);
            assert!(d.set(&settings, false).is_err());
        }
        d.rates = ["10", "2", "3"].map(TextEdit::new);
        d.set(&settings, false).unwrap();
        let mut d = Dashboard::load(&settings);
        assert_eq!(d.price("test-model").unwrap().input, 10.);
        d.edit("test-model".into());
        d.set(&settings, true).unwrap();
        assert!(d.price("test-model").is_none());
    }

    #[test]
    fn repeated_logins_are_counted_once_but_unnamed_accounts_stay_separate() {
        let mut d = Dashboard::default();
        for (host, used, email) in [
            ("A", 30., "TEST@EXAMPLE.COM"),
            ("B", 50., "test@example.com"),
        ] {
            d.quotas.insert(
                host.into(),
                [email, "API key"]
                    .map(|account| Quota {
                        harness: Harness::Codex,
                        account: account.into(),
                        limits: vec![Limit {
                            label: "Weekly".into(),
                            used,
                            reset: None,
                        }],
                    })
                    .into(),
            );
        }
        let pools = d.pools();
        assert_eq!(pools.len(), 3);
        let same = pools.values().find(|p| p.hosts.len() == 2).unwrap();
        assert_eq!(same.limits["Weekly"].used, 50.);
    }

    #[test]
    fn the_dashboard_reads_fixture_sessions_through_the_worker() {
        let mut s = crate::demo_app(false);
        s.show_dashboard();
        let start = std::time::Instant::now();
        while s.dashboard.loading > 0 {
            s.drain();
            assert!(start.elapsed().as_secs() < 5);
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!s.dashboard.samples["This Mac"].is_empty());
    }
}
