use agent_history_lib::ToolCall;
use base64::{engine::general_purpose::STANDARD, Engine};
use rune::{col, row, text, El};
use rune_kit::{Button, ButtonVariant, Kit};
use serde_json::{json, Value};

use super::{App, OpenSession};

pub(super) const MAX_HTML: usize = 512 * 1024;

#[derive(Clone)]
pub(super) struct Preview {
    pub(super) html: String,
    pub(super) app: Option<Value>,
}

impl Preview {
    fn page(&self, dark: bool, connected: bool) -> String {
        let data = json!({"html":self.html,"app":self.app,"theme":if dark{"dark"}else{"light"}});
        // Only base64 enters the trusted document. Raw HTML is assigned via
        // srcdoc after the sandbox and permissions are in place.
        include_str!("preview.html")
            .replace(
                "__TOOLS__",
                if connected && self.app.is_some() {
                    "window.webkit?.messageHandlers?.ilTool"
                } else {
                    "null"
                },
            )
            .replace("__PAYLOAD__", &STANDARD.encode(data.to_string()))
    }

    pub(super) fn show(&self, s: &mut App, dark: bool) {
        self.display(s, dark, 0);
    }
    pub(super) fn display(&self, s: &mut App, dark: bool, token: u64) {
        if s.demo.is_some() {
            s.toast("Interactive previews are disabled in the demo", None, false);
            return;
        }
        let page = self.page(dark, token != 0);
        #[cfg(target_os = "macos")]
        {
            extern "C" {
                fn interlinked_preview(html: *const std::ffi::c_char, app: bool, token: u64);
            }
            if let Ok(doc) = std::ffi::CString::new(page) {
                // AppKit copies the document before scheduling its new window.
                unsafe {
                    interlinked_preview(doc.as_ptr(), self.app.is_some(), token);
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            drop((page, token));
            s.toast("Interactive previews require macOS", None, false);
        }
    }

    pub(super) fn card(
        self,
        open: &OpenSession,
        source: &str,
        key: String,
        k: &'static Kit,
        widget: Option<(String, Option<El>)>,
    ) -> El {
        let is_app = self.app.is_some();
        let kind = if is_app {
            "MCP app"
        } else {
            "Interactive HTML"
        };
        let (heading, graphic) = widget.unwrap_or_else(|| (kind.into(), None));
        let mut header = col().grow(1.).min_w(0.).gap(3.).child(
            text(heading)
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .wrap_anywhere(),
        );
        if graphic.is_none() {
            header = header.child(
                text("Isolated preview · Offline")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
        }
        let expanded = open.toggled.contains(&key);
        let session = open.key.clone();
        let mut card = col()
            .w_full()
            .gap(10.)
            .padding(14.)
            .border(1., k.c.border_weak)
            .radius(k.radius.lg)
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .center_y()
                    .child(header)
                    .child(
                        Button::new(if expanded { "Hide source" } else { "Source" })
                            .variant(ButtonVariant::Outline)
                            .on_press(move |s: &mut App| {
                                s.select(session.clone());
                                s.toggle_block(&key);
                            })
                            .build(k),
                    )
                    .child(
                        Button::new("Open preview")
                            .variant(ButtonVariant::Submit)
                            .on_press(move |s: &mut App| self.show(s, k.dark))
                            .build(k)
                            .key(if is_app {
                                "reply-mcp-app"
                            } else {
                                "reply-html"
                            }),
                    ),
            );
        if let Some(graphic) = graphic {
            card = card.child(graphic);
        }
        if expanded {
            card = card.child(
                text(source.to_owned())
                    .selectable(true)
                    .font(k.ty.mono)
                    .wrap_anywhere()
                    .color(k.c.text_base),
            );
        }
        card
    }
}

pub(super) fn html_preview(
    open: &OpenSession,
    html: &str,
    source: &str,
    position: usize,
    k: &'static Kit,
) -> Option<El> {
    use sha2::{Digest, Sha256};
    if html.trim().is_empty() || html.len() > MAX_HTML {
        return None;
    }
    let key = format!("html/{position}/{:x}", Sha256::digest(html));
    Some(
        Preview {
            html: html.into(),
            app: None,
        }
        .card(open, source, key, k, None),
    )
}

pub(super) fn resource_html(item: &Value) -> Option<String> {
    if item["type"] != "resource" {
        return None;
    }
    let resource = &item["resource"];
    if !resource["uri"].as_str()?.starts_with("ui://") {
        return None;
    }
    let mut parts = resource["mimeType"].as_str()?.split(';').map(str::trim);
    if parts.next() != Some("text/html")
        || !parts.any(|p| p == "profile=mcp-app" || p == "profile=\"mcp-app\"")
    {
        return None;
    }
    let html = if let Some(source) = resource["text"].as_str() {
        source.to_owned()
    } else {
        String::from_utf8(STANDARD.decode(resource["blob"].as_str()?).ok()?).ok()?
    };
    (!html.trim().is_empty() && html.len() <= MAX_HTML).then_some(html)
}

fn embedded(call: &ToolCall) -> Option<Preview> {
    let source = call.output.as_deref()?;
    if source.len() > 2 * MAX_HTML || !source.contains("ui://") || !source.contains("mcp-app") {
        return None;
    }
    let raw: Value = serde_json::from_str(source).ok()?;
    let result = raw.get("result").unwrap_or(&raw);
    let content = result.get("content").unwrap_or(result).as_array()?;
    let html = content.iter().find_map(resource_html)?;
    let mut output = json!({"content":content});
    if result["structuredContent"].is_object() {
        output["structuredContent"] = result["structuredContent"].clone();
    }
    if result["_meta"].is_object() {
        output["_meta"] = result["_meta"].clone();
    }
    let args = if call.input.is_object() {
        call.input.clone()
    } else {
        json!({})
    };
    if args.to_string().len() > MAX_HTML {
        return None;
    }
    Some(Preview {
        html,
        app: Some(json!({"arguments":args,"result":output})),
    })
}

pub fn tool_preview(open: &OpenSession, call: &ToolCall, k: &'static Kit) -> Option<El> {
    let app = embedded(call)?;
    Some(app.card(
        open,
        call.output.as_deref()?,
        format!("mcp-app/{}", call.key),
        k,
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn untrusted_code_never_enters_the_parent_document() {
        let html = "</script><script>window.parent.stolen=true</script>";
        let page = Preview {
            html: html.into(),
            app: None,
        }
        .page(false, false);
        assert!(!page.contains("stolen"));
        assert!(page.contains("connect-src 'none'") && page.contains("form-action 'none'"));
        assert!(page.contains("\"sandbox\", \"allow-scripts\""));
        assert!(!page.contains("allow-same-origin"));
        assert!(!page.contains("messageHandlers"));
    }
    #[test]
    fn only_embedded_mcp_app_ui_resources_render() {
        let mut call = ToolCall::new("call", "mcp__test__chart", json!({"subject":"latency"}));
        let item = json!({"type":"resource","resource":{"mimeType":"text/html;profile=mcp-app","uri":"ui://chart","blob":STANDARD.encode("<button>click</button>")}});
        call.output =
            Some(json!({"content":[item.clone()],"structuredContent":{"count":5}}).to_string());
        let preview = embedded(&call).unwrap();
        assert_eq!(preview.html, "<button>click</button>");
        let app = preview.app.unwrap();
        assert_eq!(app["arguments"]["subject"], "latency");
        assert_eq!(app["result"]["structuredContent"]["count"], 5);
        call.output = Some(json!([item.clone()]).to_string());
        assert!(embedded(&call).is_some());
        for (key, value) in [
            ("uri", "https://untrusted.invalid"),
            ("mimeType", "text/html"),
            ("blob", "%%%"),
        ] {
            let mut item = item.clone();
            item["resource"][key] = value.into();
            assert!(resource_html(&item).is_none());
        }
    }
}
