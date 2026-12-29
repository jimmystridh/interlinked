use crate::{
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
    ensure!(
        app.remote.manage,
        "Allow this phone to change permissions in Settings → Phones on the host."
    );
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_phone_that_may_change_permissions_can_leave_supervised() {
        let mut s = crate::demo_app(false);
        assert!(permission(&s, &json!("approval-required")).is_ok());
        assert!(permission(&s, &json!("full-access")).is_err());
        s.remote.manage = true;
        assert_eq!(permission(&s, &json!("full-access")).unwrap(), Mode::Full);
    }
}
