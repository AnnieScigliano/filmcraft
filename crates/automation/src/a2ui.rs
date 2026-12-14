//! A2UI 1.0 surfaces of FilmCraft's own interface contract (cargo feature `a2ui`, off by default).
//!
//! [A2UI](https://a2ui.org/specification/v1.0-a2ui/) describes an interface as JSON components
//! bound to a data model; each client draws them with its own widgets and sends `action`s back.
//! The MCP binding serves surfaces as `a2ui://` resources (`application/a2ui+json`) and takes
//! actions through an `a2ui_action` tool ([`crate::server`]).
//!
//! This module only maps data every backend already answers, so the window, a headless session
//! and the deprecated bridge project the same way:
//!
//! * [`COMMANDS_URI`]: a palette generated from `command.list` alone: labels, shortcuts and
//!   enablement (an A2UI check per command, with the engine's reason when `command.list` gives one).
//! * [`TIMELINE_URI`]: tracks, clips, playhead and selection from `sequence.inspect`, with the
//!   transport and edit commands taken from the registry.
//!
//! Every control runs a registered command: its action is the event [`RUN_EVENT`] with the
//! command id, its parameters and the project revision the surface showed ([`Action`]).
//! Component ids are UAX #31 identifiers, as A2UI requires; automation-style dotted names
//! (`timeline.clip.29`) are mapped by [`identifier`].

use filmcraft_time::{FrameRate, Tick, TimeDisplay, format_time};
use serde_json::{Map, Value, json};

/// The A2UI protocol version of every message.
pub const VERSION: &str = "1.0";
/// The media type of A2UI message lists in MCP resources and tool results.
pub const MIME_TYPE: &str = "application/a2ui+json";
/// The MCP extension id a client declares to show it renders A2UI.
pub const EXTENSION: &str = "org.a2ui/ui";
/// The A2UI Basic Catalog: the surfaces use only its components.
pub const BASIC_CATALOG: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

pub const COMMANDS_URI: &str = "a2ui://filmcraft/commands";
pub const TIMELINE_URI: &str = "a2ui://filmcraft/timeline";
pub const COMMANDS_SURFACE: &str = "filmcraft.commands";
pub const TIMELINE_SURFACE: &str = "filmcraft.timeline";

/// The one action event the surfaces send. Its context holds `command` (a registered id),
/// `revision` (the project revision the surface showed) and the command's parameters.
pub const RUN_EVENT: &str = "runCommand";

/// Transport controls on the timeline surface, in order. Labels, shortcuts and enablement come
/// from the registry; a command the registry doesn't have is left out.
const TRANSPORT: [&str; 6] = ["playhead.start", "playhead.prevEdit", "playhead.stepBack", "playhead.stepForward", "playhead.nextEdit", "playhead.end"];
/// Edit controls on the timeline surface, in order.
const EDIT: [&str; 6] = ["sequence.addEdit", "timeline.selectClipAtPlayhead", "edit.rippleDelete", "edit.deselectAll", "edit.undo", "edit.redo"];
/// The palette offers the commands of these menus that run without parameters, one tab per menu.
const PALETTE_MENUS: [&str; 4] = ["Edit", "Sequence", "Markers", "Clip"];

/// What the surfaces are built from: one read of the engine.
#[derive(Debug, Clone, Default)]
pub struct State {
    /// `command.list`.
    pub commands: Vec<Value>,
    /// `sequence.inspect` of the active sequence; `None` when there is none.
    pub sequence: Option<Value>,
    /// The project revision (`project.inspect`'s `revision`): it moves with every change of the
    /// project, undo and redo included.
    pub revision: u64,
}

impl State {
    fn command(&self, id: &str) -> Option<&Value> {
        self.commands.iter().find(|c| c["id"].as_str() == Some(id))
    }
}

/// The A2UI messages of the surface at `uri` (`createSurface`, `updateComponents`,
/// `updateDataModel`), or `None` when `uri` is not one of ours.
pub fn surface(uri: &str, state: &State, status: &str) -> Option<Vec<Value>> {
    let (surface_id, components, model) = match uri {
        COMMANDS_URI => (COMMANDS_SURFACE, palette_components(state), commands_model(state, status)),
        TIMELINE_URI => (TIMELINE_SURFACE, timeline_components(state), timeline_model(state, status)),
        _ => return None,
    };
    Some(vec![
        json!({"version": VERSION, "createSurface": {"surfaceId": surface_id, "catalogId": BASIC_CATALOG}}),
        json!({"version": VERSION, "updateComponents": {"surfaceId": surface_id, "components": identifiers(components)}}),
        json!({"version": VERSION, "updateDataModel": {"surfaceId": surface_id, "path": "/", "value": model}}),
    ])
}

/// The messages that bring both surfaces up to `state` after an action: the same as
/// [`surface`] without `createSurface`, since the client already has the surfaces.
pub fn updates(state: &State, status: &str) -> Vec<Value> {
    [COMMANDS_URI, TIMELINE_URI].iter().filter_map(|uri| surface(uri, state, status)).flat_map(|messages| messages.into_iter().skip(1)).collect()
}

/// A component id as a UAX #31 identifier: anything but ASCII letters, digits and `_` becomes
/// `_`, and an id that doesn't start with a letter gets one. `timeline.clip.29` → `timeline_clip_29`.
pub fn identifier(id: &str) -> String {
    let mut out: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if !out.starts_with(|c: char| c.is_ascii_alphabetic()) {
        out.insert(0, 'c');
    }
    out
}

/// Map every component id and id reference (`child`, `children`, a list template's
/// `componentId`, `tabs[].child`) through [`identifier`].
fn identifiers(components: Vec<Value>) -> Vec<Value> {
    let map = |v: &mut Value| {
        if let Some(s) = v.as_str() {
            *v = Value::String(identifier(s));
        }
    };
    components
        .into_iter()
        .map(|mut c| {
            map(&mut c["id"]);
            if let Some(o) = c.as_object_mut() {
                if let Some(child) = o.get_mut("child") {
                    map(child);
                }
                match o.get_mut("children") {
                    Some(Value::Array(ids)) => ids.iter_mut().for_each(map),
                    Some(Value::Object(template)) => {
                        if let Some(id) = template.get_mut("componentId") {
                            map(id);
                        }
                    }
                    _ => {}
                }
                if let Some(Value::Array(tabs)) = o.get_mut("tabs") {
                    for tab in tabs {
                        if let Some(child) = tab.get_mut("child") {
                            map(child);
                        }
                    }
                }
            }
            c
        })
        .collect()
}

/// The data-model key of a command's check (`edit.undo` → `edit_undo`).
fn check_key(id: &str) -> String {
    id.replace('.', "_")
}

/// True when a command runs with `{}`: its parameter doc is empty or every key in it is optional
/// (`{"seconds":number?}`). The doc is the registry's `params` text.
fn runs_without_params(command: &Value) -> bool {
    let doc = command["params"].as_str().unwrap_or("");
    let doc = doc.split(" (").next().unwrap_or("").trim();
    let Some(inner) = doc.strip_prefix('{').and_then(|d| d.strip_suffix('}')) else {
        return doc.is_empty();
    };
    let (mut depth, mut part, mut parts) = (0i32, String::new(), Vec::new());
    for c in inner.chars() {
        match c {
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            parts.push(std::mem::take(&mut part));
        } else {
            part.push(c);
        }
    }
    if !part.trim().is_empty() {
        parts.push(part);
    }
    parts.iter().all(|p| p.trim().ends_with('?'))
}

/// `Label (Shortcut)`, as a menu shows it.
fn label(command: &Value) -> String {
    let base = command["label"].as_str().or_else(|| command["id"].as_str()).unwrap_or("").to_string();
    match command["shortcut"].as_str() {
        Some(s) if !s.is_empty() => format!("{base} ({s})"),
        _ => base,
    }
}

/// Why a command can't run now: the engine's reason (`enabled_reason`, storytold/filmcraft#5612;
/// EffectCraft calls it `why`), or a plain sentence when `command.list` gives none.
fn disabled_reason(command: &Value) -> String {
    command["enabled_reason"]
        .as_str()
        .or_else(|| command["why"].as_str())
        .filter(|r| !r.is_empty())
        .map_or_else(|| format!("{} is not available right now", command["label"].as_str().unwrap_or("This command")), str::to_string)
}

/// The commands the palette offers, grouped by menu.
fn palette_groups(state: &State) -> Vec<(&'static str, Vec<&Value>)> {
    PALETTE_MENUS
        .iter()
        .map(|menu| (*menu, state.commands.iter().filter(|c| c["menu"][0].as_str() == Some(menu) && runs_without_params(c)).collect::<Vec<_>>()))
        .filter(|(_, commands)| !commands.is_empty())
        .collect()
}

/// Every command the surfaces show, as A2UI validation results: `{valid: true}`, or
/// `{valid: false, message}` with the reason.
fn checks(state: &State) -> Value {
    let shown = TRANSPORT.iter().chain(EDIT.iter()).filter_map(|id| state.command(id)).chain(palette_groups(state).into_iter().flat_map(|(_, c)| c));
    let mut out = Map::new();
    for c in shown {
        let Some(id) = c["id"].as_str() else { continue };
        let check = if c["enabled"].as_bool() == Some(true) { json!({"valid": true}) } else { json!({"valid": false, "message": disabled_reason(c)}) };
        out.insert(check_key(id), check);
    }
    Value::Object(out)
}

/// A button that runs `command`, with its text, check and accessible name from the registry.
fn command_button(id: &str, command: &Value, variant: &str) -> [Value; 2] {
    let command_id = command["id"].as_str().unwrap_or("");
    let text = label(command);
    [
        json!({
            "id": id, "component": "Button", "child": format!("{id}.label"), "variant": variant,
            "action": {"event": {"name": RUN_EVENT, "context": {"command": command_id, "revision": {"@path": "/revision"}}}},
            "@checks": [{"condition": {"@path": format!("/checks/{}", check_key(command_id))}, "message": disabled_reason(command)}],
            "@accessibility": {"label": text, "description": format!("Runs the FilmCraft command {command_id}")},
        }),
        json!({"id": format!("{id}.label"), "component": "Text", "text": text}),
    ]
}

/// The palette surface: one tab per menu, one button per parameterless command.
fn palette_components(state: &State) -> Vec<Value> {
    let mut tabs = Vec::new();
    let mut components = Vec::new();
    for (menu, commands) in palette_groups(state) {
        let column = format!("palette.{menu}");
        let mut children = Vec::new();
        for c in commands {
            let id = format!("{column}.{}", c["id"].as_str().unwrap_or(""));
            components.extend(command_button(&id, c, "default"));
            children.push(id);
        }
        tabs.push(json!({"title": menu, "child": column}));
        components.push(json!({"id": column, "component": "Column", "children": children}));
    }
    let mut out = vec![
        json!({"id": "root", "component": "Column", "children": ["palette.title", "palette.body", "palette.status"]}),
        json!({"id": "palette.title", "component": "Text", "text": "**Commands**"}),
        json!({"id": "palette.status", "component": "Text", "text": {"@path": "/status"}, "variant": "caption", "@accessibility": {"label": "Status", "live": "polite"}}),
    ];
    // Tabs needs at least one tab; with no command to offer the palette says so.
    out.push(if tabs.is_empty() {
        json!({"id": "palette.body", "component": "Text", "text": "No commands to offer."})
    } else {
        json!({"id": "palette.body", "component": "Tabs", "tabs": tabs})
    });
    out.extend(components);
    out
}

fn commands_model(state: &State, status: &str) -> Value {
    json!({"revision": state.revision, "status": status, "checks": checks(state)})
}

/// The sequence's frame rate and drop-frame flag, from `sequence.inspect`'s settings.
fn rate_of(sequence: &Value) -> (FrameRate, bool) {
    let rate = serde_json::from_value(sequence["settings"]["frame_rate"].clone()).unwrap_or_default();
    (rate, sequence["settings"]["drop_frame"].as_bool().unwrap_or(false))
}

/// One track lane of the data model.
struct Lane<'a> {
    short: String,
    track: &'a Value,
}

/// Video tracks top-down (V2 above V1), then audio tracks (A1, A2, …), as an editor shows them.
fn lanes(sequence: &Value) -> Vec<Lane<'_>> {
    let list = |key: &str| sequence[key].as_array().map(Vec::as_slice).unwrap_or_default();
    let video = list("video").iter().enumerate().rev().map(|(i, track)| Lane { short: format!("V{}", i + 1), track });
    let audio = list("audio").iter().enumerate().map(|(i, track)| Lane { short: format!("A{}", i + 1), track });
    video.chain(audio).collect()
}

fn timeline_model(state: &State, status: &str) -> Value {
    let mut model = json!({"revision": state.revision, "status": status, "checks": checks(state)});
    let Some(q) = &state.sequence else {
        model["sequence"] = json!({"title": "No open sequence", "durationFrames": 0});
        model["tracks"] = json!([]);
        model["selection"] = json!({"clips": [], "text": "Nothing selected"});
        model["playhead"] = json!({"frame": 0, "timecode": ""});
        model["scrub"] = json!({"frame": 0});
        return model;
    };
    let (rate, drop_frame) = rate_of(q);
    let tc = |ticks: i64| format_time(Tick(ticks), rate, drop_frame, TimeDisplay::Timecode, 48_000);
    let selection: Vec<u64> = q["selection"].as_array().map(|s| s.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
    let playhead = q["playhead"].as_i64().unwrap_or(0);
    let duration_frames = q["durationFrames"].as_i64().unwrap_or(0);
    let name = q["name"].as_str().unwrap_or("Sequence");
    let mut selected_names = Vec::new();
    let tracks: Vec<Value> = lanes(q)
        .iter()
        .map(|lane| {
            let clips: Vec<Value> = lane.track["items"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|item| {
                    let id = item["clip"].as_u64().unwrap_or(0);
                    let selected = selection.contains(&id);
                    let clip_name = item["name"].as_str().unwrap_or("Clip");
                    if selected {
                        selected_names.push(format!("{} {clip_name}", lane.short));
                    }
                    json!({
                        "id": id, "name": clip_name, "label": item["label"], "selected": selected,
                        "startFrame": item["startFrame"], "endFrame": item["endFrame"], "startTimecode": tc(item["start"].as_i64().unwrap_or(0)),
                    })
                })
                .collect();
            json!({"short": lane.short, "kind": if lane.short.starts_with('V') { "video" } else { "audio" }, "name": lane.track["name"].as_str().unwrap_or(&lane.short), "locked": lane.track["locked"].as_bool().unwrap_or(false), "clips": clips})
        })
        .collect();
    let playhead_frame = rate.frame_at(Tick(playhead));
    model["sequence"] = json!({"name": name, "durationFrames": duration_frames, "title": format!("**{name}** · {} fps · {}", fps_text(rate), tc(rate.tick_of(duration_frames).0))});
    model["playhead"] = json!({"frame": playhead_frame, "timecode": tc(playhead)});
    model["scrub"] = json!({"frame": playhead_frame});
    model["selection"] = json!({"clips": selection, "text": if selected_names.is_empty() { "Nothing selected".to_string() } else { format!("Selected: {}", selected_names.join(", ")) }});
    model["tracks"] = Value::Array(tracks);
    model
}

fn fps_text(rate: FrameRate) -> String {
    let fps = rate.as_f64();
    if fps.fract() == 0.0 { format!("{fps:.0}") } else { format!("{fps:.3}") }
}

/// The timeline surface: header, transport, edit tools, a ruler with the playhead, one lane per
/// track (clips weighted by their frame counts, since the Basic Catalog has no timeline lane), a
/// playhead slider and the status line.
fn timeline_components(state: &State) -> Vec<Value> {
    let mut c = vec![
        json!({"id": "root", "component": "Column", "children": ["header", "transport", "edit", "lanes", "scrub", "status"]}),
        json!({"id": "header", "component": "Row", "justify": "spaceBetween", "align": "center", "children": ["title", "selection"]}),
        json!({"id": "title", "component": "Text", "text": {"@path": "/sequence/title"}}),
        json!({"id": "selection", "component": "Text", "text": {"@path": "/selection/text"}, "variant": "caption", "@accessibility": {"label": "Selection", "live": "polite"}}),
        json!({"id": "status", "component": "Text", "text": {"@path": "/status"}, "variant": "caption", "@accessibility": {"label": "Status", "live": "polite"}}),
    ];
    for (row, ids, a11y) in [("transport", &TRANSPORT, "Transport"), ("edit", &EDIT, "Edit")] {
        let mut children = Vec::new();
        for command in ids.iter().filter_map(|id| state.command(id)) {
            let id = format!("{row}.{}", command["id"].as_str().unwrap_or(""));
            c.extend(command_button(&id, command, if command["id"] == "sequence.addEdit" { "primary" } else { "default" }));
            children.push(id);
        }
        c.push(json!({"id": row, "component": "Row", "align": "center", "children": children, "@accessibility": {"label": a11y}}));
    }
    let mut lane_ids = vec!["ruler".to_string()];
    if let Some(q) = &state.sequence {
        let total = q["durationFrames"].as_i64().unwrap_or(0).max(1);
        let (rate, _) = rate_of(q);
        let playhead = rate.frame_at(Tick(q["playhead"].as_i64().unwrap_or(0))).clamp(0, total);
        // the ruler: spacers weighted by the frames before and after the playhead
        c.extend([
            json!({"id": "ruler", "component": "Row", "align": "center", "children": ["ruler.name", "ruler.row"]}),
            json!({"id": "ruler.name", "component": "Text", "text": "TC", "variant": "caption"}),
            json!({"id": "ruler.row", "component": "Row", "weight": 1, "children": ["ruler.before", "ruler.head", "ruler.after"]}),
            json!({"id": "ruler.before", "component": "Text", "text": " ", "variant": "caption", "weight": weight(playhead)}),
            json!({"id": "ruler.head", "component": "Text", "text": {"@path": "/playhead/timecode"}, "variant": "caption", "@accessibility": {"label": "Playhead"}}),
            json!({"id": "ruler.after", "component": "Text", "text": " ", "variant": "caption", "weight": weight(total - playhead)}),
        ]);
        for lane in lanes(q) {
            lane_ids.push(format!("lane.{}", lane.short));
            c.extend(lane_components(state, &lane, total));
        }
        c.extend([
            json!({"id": "scrub", "component": "Row", "align": "center", "children": ["scrub.slider", "scrub.go"]}),
            json!({"id": "scrub.slider", "component": "Slider", "label": "Playhead frame", "min": 0, "max": (total - 1).max(1), "value": {"@path": "/scrub/frame"}, "weight": 1}),
        ]);
        c.extend(action_button(
            "scrub.go",
            "Move Playhead",
            "Moves the playhead to the slider's frame (playhead.set)",
            json!({"command": "playhead.set", "frame": {"@path": "/scrub/frame"}}),
            "default",
        ));
    } else {
        c.extend([json!({"id": "ruler", "component": "Text", "text": "No open sequence."}), json!({"id": "scrub", "component": "Text", "text": " "})]);
    }
    c.push(json!({"id": "lanes", "component": "Column", "children": lane_ids, "@accessibility": {"label": "Timeline tracks"}}));
    c
}

/// A weight for a spacer: a Basic Catalog weight must be positive, so an empty span gets a sliver.
fn weight(frames: i64) -> Value {
    if frames > 0 { json!(frames) } else { json!(0.0001) }
}

/// A button whose action runs the command in `context`, which also carries its parameters.
fn action_button(id: &str, text: &str, description: &str, mut context: Value, variant: &str) -> [Value; 2] {
    context["revision"] = json!({"@path": "/revision"});
    [
        json!({"id": id, "component": "Button", "child": format!("{id}.label"), "variant": variant,
            "action": {"event": {"name": RUN_EVENT, "context": context}},
            "@accessibility": {"label": text, "description": description}}),
        json!({"id": format!("{id}.label"), "component": "Text", "text": text}),
    ]
}

/// One track: its name (a button that locks or unlocks it) and its clips, weighted by frames,
/// with spacers for the gaps.
fn lane_components(state: &State, lane: &Lane<'_>, total: i64) -> Vec<Value> {
    let id = format!("lane.{}", lane.short);
    let name = lane.track["name"].as_str().unwrap_or(&lane.short);
    let locked = lane.track["locked"].as_bool().unwrap_or(false);
    let (rate, drop_frame) = state.sequence.as_ref().map(rate_of).unwrap_or_default();
    let mut c = Vec::new();
    let mut children = Vec::new();
    let mut cursor = 0;
    let items = lane.track["items"].as_array().map(Vec::as_slice).unwrap_or_default();
    for (gap, item) in items.iter().enumerate() {
        let (start, end) = (item["startFrame"].as_i64().unwrap_or(0), item["endFrame"].as_i64().unwrap_or(0));
        if start > cursor {
            let gap_id = format!("{id}.gap.{gap}");
            c.push(json!({"id": gap_id, "component": "Text", "text": " ", "variant": "caption", "weight": weight(start - cursor)}));
            children.push(gap_id);
        }
        let clip = item["clip"].as_u64().unwrap_or(0);
        let clip_name = item["name"].as_str().unwrap_or("Clip");
        let at = format_time(Tick(item["start"].as_i64().unwrap_or(0)), rate, drop_frame, TimeDisplay::Timecode, 48_000);
        let selected = state.sequence.as_ref().and_then(|q| q["selection"].as_array()).is_some_and(|s| s.contains(&json!(clip)));
        let clip_id = format!("timeline.clip.{clip}");
        let [mut button, text] = action_button(
            &clip_id,
            clip_name,
            &format!("Clip {clip} on {name}, frames {start} to {end}. Activate to select it."),
            json!({"command": "timeline.select", "clips": [clip]}),
            if selected { "primary" } else { "default" },
        );
        button["weight"] = weight(end - start);
        button["@accessibility"]["label"] = json!(format!("{} {clip_name} at {at}{}", lane.short, if selected { ", selected" } else { "" }));
        c.extend([button, text]);
        children.push(clip_id);
        cursor = end;
    }
    if cursor < total {
        let tail = format!("{id}.tail");
        c.push(json!({"id": tail, "component": "Text", "text": if items.is_empty() { "(empty)" } else { " " }, "variant": "caption", "weight": weight(total - cursor)}));
        children.push(tail);
    }
    let state_word = if locked { "locked" } else { "unlocked" };
    let [mut lock, mut lock_text] = action_button(
        &format!("{id}.name"),
        &lane.short,
        &format!("Activate to {} {name} (timeline.setTrack)", if locked { "unlock" } else { "lock" }),
        json!({"command": "timeline.setTrack", "track": lane.short, "locked": !locked}),
        "borderless",
    );
    lock["@accessibility"]["label"] = json!(format!("{name}, {state_word}"));
    lock_text["text"] = json!(if locked { format!("{} [locked]", lane.short) } else { lane.short.clone() });
    c.extend([
        json!({"id": id, "component": "Row", "align": "center", "children": [format!("{id}.name"), format!("{id}.row")]}),
        lock,
        lock_text,
        json!({"id": format!("{id}.row"), "component": "Row", "weight": 1, "children": children, "@accessibility": {"label": format!("{name} track")}}),
    ]);
    c
}

/// An A2UI action mapped onto a command: what `a2ui_action` runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub command: String,
    pub params: Value,
    /// The project revision the surface showed.
    pub revision: u64,
}

/// Map an A2UI action (`name`, `surfaceId`, resolved `context`) onto a command. Every context key
/// except `command` and `revision` is a parameter of the command. The message of an error says
/// what is wrong, for the person who pressed the control.
pub fn action(name: &str, surface_id: &str, context: &Map<String, Value>) -> Result<Action, String> {
    if surface_id != TIMELINE_SURFACE && surface_id != COMMANDS_SURFACE {
        return Err(format!("FilmCraft has no surface {surface_id}"));
    }
    if name != RUN_EVENT {
        return Err(format!("FilmCraft's surfaces send only {RUN_EVENT}, not {name}"));
    }
    let command = context.get("command").and_then(Value::as_str).filter(|c| !c.is_empty()).ok_or("the action names no command")?;
    let revision = context
        .get("revision")
        .and_then(|r| r.as_u64().or_else(|| r.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f <= u64::MAX as f64).map(|f| f as u64)))
        .ok_or("the action carries no revision; read the surface again")?;
    let params: Map<String, Value> = context.iter().filter(|(k, _)| *k != "command" && *k != "revision").map(|(k, v)| (k.clone(), v.clone())).collect();
    Ok(Action { command: command.to_string(), params: Value::Object(params), revision })
}

/// The message for an action whose revision is not the project's.
pub fn stale_message(seen: u64, now: u64) -> String {
    format!(
        "The project changed since this surface was drawn (revision {now}, the surface showed {seen}), so the command did not run. The surfaces now show the latest state."
    )
}
