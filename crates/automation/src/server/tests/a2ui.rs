//! The A2UI surfaces and `a2ui_action` (feature `a2ui`), over the MCP line protocol on the demo
//! project, as a renderer sees them.

use std::collections::HashSet;

use super::*;
use crate::a2ui::{COMMANDS_URI as PALETTE_URI, RUN_EVENT, TIMELINE_SURFACE, TIMELINE_URI};

impl Client {
    /// `initialize` as a client that renders A2UI.
    async fn init_renderer(&mut self) -> Value {
        let caps = json!({"extensions": {"org.a2ui/ui": {}}});
        let r = self.ask(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":caps,"clientInfo":{"name":"t","version":"1"}}})).await;
        self.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string()).await;
        r
    }

    /// The A2UI messages of the resource at `uri`.
    async fn surface(&mut self, id: u64, uri: &str) -> Vec<Value> {
        let r = self.ask(json!({"jsonrpc":"2.0","id":id,"method":"resources/read","params":{"uri":uri}})).await;
        assert_eq!(r["result"]["contents"][0]["mimeType"], "application/a2ui+json", "{r}");
        serde_json::from_str(r["result"]["contents"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// Send a `runCommand` action from the timeline surface.
    async fn act(&mut self, id: u64, context: Value) -> Value {
        let action =
            json!({"name": RUN_EVENT, "surfaceId": TIMELINE_SURFACE, "sourceComponentId": "t", "timestamp": "2026-12-14T00:00:00Z", "context": context});
        self.call(id, "a2ui_action", action).await
    }
}

/// The components of a surface's `updateComponents` message.
fn components(messages: &[Value]) -> Vec<Value> {
    messages.iter().find_map(|m| m["updateComponents"]["components"].as_array().cloned()).unwrap()
}

/// The root data model of the timeline in a list of messages.
fn timeline_model(messages: &[Value]) -> Value {
    messages.iter().find(|m| m["updateDataModel"]["surfaceId"] == TIMELINE_SURFACE).map(|m| m["updateDataModel"]["value"].clone()).unwrap()
}

/// A UAX #31 identifier (the ASCII profile the projection produces).
fn is_identifier(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphabetic()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Every `{"@path": p}` binding inside `v`.
fn bindings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            if let Some(p) = o.get("@path").and_then(Value::as_str) {
                out.push(p.to_string());
            }
            o.values().for_each(|x| bindings(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| bindings(x, out)),
        _ => {}
    }
}

fn v1_clips(model: &Value) -> usize {
    model["tracks"].as_array().unwrap().iter().find(|t| t["short"] == "V1").map(|t| t["clips"].as_array().unwrap().len()).unwrap()
}

/// Both surfaces are well formed for a renderer: ids are unique identifiers, every reference
/// resolves to a component, every data binding resolves in the data model, and every control runs
/// a command the registry has. A command that can't run now shows a reason.
#[tokio::test(flavor = "multi_thread")]
async fn a2ui_surfaces_resolve_and_name_registered_commands() {
    let mut c = Client::start(demo());
    c.init_renderer().await;
    let list = c.call(1, "command_list", json!({})).await;
    let list: Vec<Value> = serde_json::from_str(list["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let registered: HashSet<&str> = list.iter().filter_map(|c| c["id"].as_str()).collect();
    for (n, uri) in [PALETTE_URI, TIMELINE_URI].into_iter().enumerate() {
        let messages = c.surface(10 + n as u64, uri).await;
        let comps = components(&messages);
        let model = messages.iter().find_map(|m| m.get("updateDataModel")).map(|m| m["value"].clone()).unwrap();
        let ids: HashSet<&str> = comps.iter().filter_map(|c| c["id"].as_str()).collect();
        assert_eq!(ids.len(), comps.len(), "{uri}: ids are unique");
        assert!(ids.contains("root"), "{uri}: has a root");
        for id in &ids {
            assert!(is_identifier(id), "{uri}: {id} is not an identifier");
        }
        let mut controls = 0;
        for comp in &comps {
            let mut refs: Vec<&str> = comp["child"].as_str().into_iter().collect();
            refs.extend(comp["children"].as_array().into_iter().flatten().filter_map(Value::as_str));
            refs.extend(comp["children"]["componentId"].as_str());
            refs.extend(comp["tabs"].as_array().into_iter().flatten().filter_map(|t| t["child"].as_str()));
            for r in refs {
                assert!(ids.contains(r), "{uri}: {} refers to the missing {r}", comp["id"]);
            }
            if let Some(event) = comp["action"].get("event") {
                controls += 1;
                assert_eq!(event["name"], RUN_EVENT, "{comp}");
                let command = event["context"]["command"].as_str().unwrap_or("");
                assert!(registered.contains(command), "{uri}: {} runs the unregistered command {command:?}", comp["id"]);
                assert_eq!(event["context"]["revision"]["@path"], "/revision", "{comp}");
            }
        }
        assert!(controls > 0, "{uri} has controls");
        let mut paths = Vec::new();
        comps.iter().for_each(|c| bindings(c, &mut paths));
        for p in paths.iter().filter(|p| p.starts_with('/')) {
            assert!(model.pointer(p).is_some(), "{uri}: the binding {p} is not in the data model");
        }
        let checks = model["checks"].as_object().unwrap();
        assert!(checks.values().any(|c| c["valid"] == false), "{uri}: the demo has something to redo or not");
        for (id, check) in checks.iter().filter(|(_, c)| c["valid"] == false) {
            assert!(check["message"].as_str().is_some_and(|m| !m.is_empty()), "{uri}: {id} is disabled without a reason");
        }
    }
}

/// An action runs its command through the same path as command_run, the surfaces come back up to
/// date, and an action from a surface that showed an older revision is refused without running.
#[tokio::test(flavor = "multi_thread")]
async fn a2ui_action_runs_a_command_and_refuses_a_stale_revision() {
    let mut c = Client::start(demo());
    c.init_renderer().await;
    let before = timeline_model(&c.surface(1, TIMELINE_URI).await);
    let clip = before["tracks"].as_array().unwrap().iter().find(|t| t["short"] == "V1").unwrap()["clips"][0].clone();
    let (start, end) = (clip["startFrame"].as_i64().unwrap(), clip["endFrame"].as_i64().unwrap());
    assert!(end - start >= 2, "{clip}");
    let r = c.act(2, json!({"command": "playhead.set", "frame": (start + end) / 2, "revision": before["revision"]})).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let shown = timeline_model(r["result"]["_meta"]["org.a2ui/ui"]["messages"].as_array().unwrap());
    assert!(shown["playhead"]["frame"].as_i64().unwrap() > start, "{shown}");

    // Add Edit at the playhead: one more clip on V1, a newer revision
    let r = c.act(3, json!({"command": "sequence.addEdit", "revision": shown["revision"]})).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let cut = timeline_model(r["result"]["_meta"]["org.a2ui/ui"]["messages"].as_array().unwrap());
    assert!(cut["revision"].as_u64() > shown["revision"].as_u64(), "the edit moved the revision");
    assert_eq!(v1_clips(&cut), v1_clips(&before) + 1, "the cut split a V1 clip");

    // the surface that showed the older revision: refused, and nothing ran
    let r = c.act(4, json!({"command": "edit.undo", "revision": shown["revision"]})).await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    let reply: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["result"]["stale"], true, "{reply}");
    let after = timeline_model(&c.surface(5, TIMELINE_URI).await);
    assert_eq!((after["revision"].clone(), v1_clips(&after)), (cut["revision"].clone(), v1_clips(&cut)), "the stale undo did not run");
    let refused = timeline_model(r["result"]["_meta"]["org.a2ui/ui"]["messages"].as_array().unwrap());
    assert_ne!(refused["status"], cut["status"], "the status line says why");

    // with the current revision the undo runs
    let r = c.act(6, json!({"command": "edit.undo", "revision": after["revision"]})).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(v1_clips(&timeline_model(r["result"]["_meta"]["org.a2ui/ui"]["messages"].as_array().unwrap())), v1_clips(&before));

    // an action without a revision or a command is refused before anything runs
    for context in [json!({"command": "edit.redo"}), json!({"revision": after["revision"]})] {
        let r = c.act(7, context).await;
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
}

/// `a2ui_action` answers only clients that said they render A2UI; agents use command_run.
#[tokio::test(flavor = "multi_thread")]
async fn a2ui_action_needs_a_renderer() {
    let mut c = Client::start(demo());
    c.init().await;
    let r = c.act(1, json!({"command": "sequence.addEdit", "revision": 0})).await;
    assert_eq!(r["error"]["code"], -32602, "{r}");
    assert!(r["error"]["data"]["requiredCapabilities"]["extensions"]["org.a2ui/ui"].is_object(), "{r}");
}
