//! The A2UI binding of the MCP server (cargo feature `a2ui`): the `a2ui://` resources and the
//! `a2ui_action` tool. The surfaces themselves are built in [`crate::a2ui`].

use std::sync::PoisonError;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock as Content, ErrorCode, MetaObject, Resource};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{FilmcraftMcp, On, join_error};
use crate::AutomationError;
use crate::a2ui::{self, State};

/// An A2UI 1.0 `action`, as a renderer sends it (A2UI MCP binding, reserved tool `a2ui_action`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionParams {
    /// The action's event name; FilmCraft's surfaces send `runCommand`.
    pub name: String,
    /// The surface the action came from (`filmcraft.timeline` or `filmcraft.commands`).
    pub surface_id: String,
    /// The component that sent it.
    pub source_component_id: String,
    /// When it was sent (ISO 8601).
    pub timestamp: String,
    /// The resolved context: `command` (a command id), `revision` (the project revision the
    /// surface showed) and the command's parameters.
    pub context: Map<String, Value>,
    /// The renderer's description of the action, if any.
    #[serde(default)]
    pub user_message: Option<String>,
    /// Renderer metadata, if any.
    #[serde(default)]
    pub metadata: Option<Value>,
}

/// What became of an action.
enum Outcome {
    Ran(Value),
    /// The project's revision, which the action's isn't.
    Stale(u64),
    Failed(String),
}

/// `a2ui_action` is for renderers, not models (A2UI MCP binding, "Reserved Renderer-to-Agent Tools").
fn app_only() -> MetaObject {
    let mut meta = MetaObject::default();
    meta.insert(a2ui::EXTENSION.into(), json!({"visibility": ["app"]}));
    meta.insert("ui".into(), json!({"visibility": ["app"]}));
    meta
}

/// The two surfaces in `resources/list`.
pub(super) fn resources() -> Vec<Resource> {
    vec![
        Resource::new(a2ui::COMMANDS_URI, "a2ui_commands")
            .with_title("Commands (A2UI)")
            .with_description("A2UI 1.0 palette surface generated from the command registry: labels, shortcuts, enablement and its reasons.")
            .with_mime_type(a2ui::MIME_TYPE),
        Resource::new(a2ui::TIMELINE_URI, "a2ui_timeline")
            .with_title("Timeline (A2UI)")
            .with_description("A2UI 1.0 timeline surface of the active sequence: tracks, clips, playhead, selection and the transport and edit commands.")
            .with_mime_type(a2ui::MIME_TYPE),
    ]
}

impl FilmcraftMcp {
    /// What the surfaces show, read where `on` says. A headless session answers under one lock, so
    /// the revision, the commands and the sequence belong together; the open window answers three
    /// requests.
    async fn a2ui_state(&self, on: &On) -> Result<State, AutomationError> {
        let read = |commands: Value, project: Value, sequence: Option<Value>| State {
            commands: commands.as_array().cloned().unwrap_or_default(),
            sequence,
            revision: project["revision"].as_u64().unwrap_or(0),
        };
        match on {
            On::Session(s) => {
                let s = s.clone();
                tokio::task::spawn_blocking(move || {
                    let mut g = s.lock().unwrap_or_else(PoisonError::into_inner);
                    let commands = g.execute("command.list", json!({}))?;
                    let project = g.execute("project.inspect", json!({}))?;
                    let sequence = g.execute("sequence.inspect", json!({})).ok();
                    Ok(read(commands, project, sequence))
                })
                .await
                .map_err(join_error)?
            }
            On::App(_) => {
                let commands = self.run_on(on, "command.list", json!({})).await?;
                let project = self.run_on(on, "project.inspect", json!({})).await?;
                let sequence = self.run_on(on, "sequence.inspect", json!({})).await.ok();
                Ok(read(commands, project, sequence))
            }
        }
    }

    /// The A2UI messages of the resource at `uri`, or `None` when it isn't an A2UI resource.
    pub(super) async fn read_a2ui(&self, uri: &str) -> Option<Result<String, AutomationError>> {
        if uri != a2ui::COMMANDS_URI && uri != a2ui::TIMELINE_URI {
            return None;
        }
        let messages = async {
            let on = self.on().await?;
            let state = self.a2ui_state(&on).await?;
            let messages = a2ui::surface(uri, &state, "Ready").unwrap_or_default();
            serde_json::to_string(&messages).map_err(|e| AutomationError::Other(e.to_string()))
        };
        Some(messages.await)
    }

    /// Run `action` if the project is still at the revision the surface showed. A headless session
    /// checks and runs under one lock. The open window checks with `project.inspect` and then runs,
    /// so an edit made in the window between the two requests is not caught.
    async fn run_if_current(&self, on: &On, action: a2ui::Action) -> Result<Outcome, AutomationError> {
        if crate::long_job::is_long(&action.command, &action.params) {
            return Ok(Outcome::Failed(format!("{} runs as a long job; run it with command_run, which reports its progress", action.command)));
        }
        match on {
            On::Session(s) => {
                let s = s.clone();
                tokio::task::spawn_blocking(move || {
                    let mut g = s.lock().unwrap_or_else(PoisonError::into_inner);
                    if g.revision != action.revision {
                        return Outcome::Stale(g.revision);
                    }
                    match g.execute(&action.command, action.params) {
                        Ok(v) => Outcome::Ran(v),
                        Err(e) => Outcome::Failed(e.to_string()),
                    }
                })
                .await
                .map_err(join_error)
            }
            On::App(_) => {
                let now = self.run_on(on, "project.inspect", json!({})).await?["revision"].as_u64().unwrap_or(0);
                if now != action.revision {
                    return Ok(Outcome::Stale(now));
                }
                Ok(match self.run_on(on, &action.command, action.params).await {
                    Ok(v) => Outcome::Ran(v),
                    Err(e) => Outcome::Failed(e.to_string()),
                })
            }
        }
    }
}

/// True when the client said it renders A2UI (`extensions["org.a2ui/ui"]`, at initialize or on
/// this request).
fn renders_a2ui(context: &RequestContext<RoleServer>) -> bool {
    context.client_capabilities().and_then(|c| c.extensions).is_some_and(|e| e.contains_key(a2ui::EXTENSION))
}

/// The answer to a call from a client that didn't declare A2UI: `-32021` on MCP 2026-07-28 and
/// later, invalid params before.
fn needs_a2ui(context: &RequestContext<RoleServer>) -> McpError {
    let message = "a2ui_action is for A2UI renderers: declare the org.a2ui/ui extension in the client capabilities; agents use command_run";
    let data = Some(json!({"requiredCapabilities": {"extensions": {a2ui::EXTENSION: {}}}}));
    if context.protocol_version().is_some_and(|v| v >= rmcp::model::ProtocolVersion::V_2026_07_28) {
        McpError::new(ErrorCode(-32021), message, data)
    } else {
        McpError::invalid_params(message, data)
    }
}

#[tool_router(router = a2ui_router, vis = "pub(crate)")]
impl FilmcraftMcp {
    #[tool(
        title = "A2UI action",
        description = "For A2UI renderers: run the command an a2ui:// surface's control names, if the project is still at the revision the surface showed. Returns the surfaces' updates.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false),
        meta = app_only()
    )]
    async fn a2ui_action(&self, Parameters(p): Parameters<ActionParams>, context: RequestContext<RoleServer>) -> Result<CallToolResult, McpError> {
        if !renders_a2ui(&context) {
            return Err(needs_a2ui(&context));
        }
        let action = a2ui::action(&p.name, &p.surface_id, &p.context).map_err(|m| McpError::invalid_params(m, None))?;
        let on = self.on().await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let command = action.command.clone();
        let seen = action.revision;
        let outcome = self.run_if_current(&on, action).await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let state = self.a2ui_state(&on).await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let label = state.commands.iter().find(|c| c["id"] == command.as_str()).and_then(|c| c["label"].as_str()).unwrap_or(&command).to_string();
        let (ok, status, result) = match outcome {
            Outcome::Ran(v) => (true, format!("{label}: done"), v),
            Outcome::Stale(now) => (false, a2ui::stale_message(seen, now), json!({"stale": true, "revision": now})),
            Outcome::Failed(e) => (false, format!("{label} did not run: {e}"), Value::Null),
        };
        let mut meta = MetaObject::default();
        meta.insert(a2ui::EXTENSION.into(), json!({"messages": a2ui::updates(&state, &status)}));
        // the action as received, without its context, so a client can journal who did what
        let from = json!({"name": p.name, "surfaceId": p.surface_id, "sourceComponentId": p.source_component_id, "timestamp": p.timestamp, "userMessage": p.user_message, "metadata": p.metadata});
        let text = json!({"ok": ok, "command": command, "status": status, "revision": state.revision, "result": result, "action": from}).to_string();
        let r = if ok { CallToolResult::success(vec![Content::text(text)]) } else { CallToolResult::error(vec![Content::text(text)]) };
        Ok(r.with_meta(Some(meta)))
    }
}
