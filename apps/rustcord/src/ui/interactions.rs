//! Bot interactions the way Discord's client runs them: the wait after a
//! button or select click (three dots on the button, the message's other
//! controls off), "This interaction failed", and the forms (modals) an app
//! opens in answer, which are filled in and sent back.

use crate::app::RustCord;
use crate::backend::Command;
use crate::style::{icon, icon_font, medium, Theme};
use discord::model::{Component, Id, SelectOption, Upload, UploadData};
use eframe::egui::{self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Frame, Key, Margin, Order, Rect, RichText, Sense, Stroke, Ui};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BRAND: Color32 = Color32::from_rgb(0x58, 0x65, 0xf2);
/// A click that got no answer at all (connection trouble) gives up after this.
const GIVE_UP: Duration = Duration::from_secs(15);

/// A click (or form) sent to an app, not answered yet.
pub struct PendingInteraction {
    pub nonce: String,
    /// The message whose control was used (none for a form).
    pub msg: Option<Id>,
    pub custom_id: String,
    pub at: Instant,
}

/// One input of a form.
pub enum Field {
    Text { custom_id: String, id: Option<u64>, label: String, description: Option<String>, paragraph: bool, placeholder: String, min: usize, max: usize, required: bool, value: String, in_label: bool },
    Select { custom_id: String, id: Option<u64>, label: String, description: Option<String>, placeholder: String, options: Vec<SelectOption>, min: usize, max: usize, required: bool, picked: Vec<String>, open: bool },
    Files(FileField),
    /// Plain text between the inputs.
    Display(String),
}

/// Files for the app (`FILE_UPLOAD`): what may be picked, and what was.
pub struct FileField {
    custom_id: String,
    id: Option<u64>,
    label: String,
    description: Option<String>,
    min: usize,
    max: usize,
    required: bool,
    /// The extensions the app takes (empty: any file), and how the form
    /// names them ("image or .pdf").
    exts: Vec<String>,
    types: Option<String>,
    /// Discord's size cap for the form's files ("20 MB").
    max_size: String,
    files: Vec<PathBuf>,
    /// Why the last files picked weren't taken.
    error: Option<String>,
}

impl FileField {
    fn new(c: &Component, raw: &Value, label: String, description: Option<String>, max_size: String) -> Self {
        let (exts, types) = file_types(&raw["file_types"]);
        let max = c.max_values.unwrap_or(1).clamp(1, 10) as usize;
        Self {
            custom_id: c.custom_id.clone().unwrap_or_default(),
            id: raw["id"].as_u64(),
            label,
            description,
            min: (c.min_values.unwrap_or(1) as usize).min(max),
            max,
            required: c.required.unwrap_or(false),
            exts,
            types,
            max_size,
            files: Vec::new(),
            error: None,
        }
    }

    /// Takes picked or dropped files the way Discord's field does: never
    /// past the limit, and only the types the app asked for.
    fn add(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.files.len() + paths.len() > self.max {
            let n = if self.max == 1 { "1 file".to_string() } else { format!("{} files", self.max) };
            self.error = Some(format!("Too many uploads! You can upload up to {n}."));
            return;
        }
        let allowed = |p: &PathBuf| {
            let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            self.exts.is_empty() || self.exts.iter().any(|e| name.ends_with(&format!(".{e}")))
        };
        if !paths.iter().all(allowed) {
            self.error = Some(format!("Invalid file type. File must be {}.", self.types.as_deref().unwrap_or_default()));
            return;
        }
        self.error = None;
        self.files.extend(paths);
    }

    /// Discord's line under "Drop files here" (web module 257249 `fw`).
    fn subtitle(&self) -> String {
        let (min, max, size) = (self.min, self.max, &self.max_size);
        match &self.types {
            Some(types) if min <= 1 && max == 1 => format!("Upload 1 {types} file under {size}."),
            Some(types) if min <= 1 => format!("Upload up to {max} {types} files under {size}."),
            Some(types) if min == max => format!("Upload {min} {types} files under {size}."),
            Some(types) => format!("Upload {min}\u{2013}{max} {types} files under {size}."),
            None if min > 1 && min == max => format!("Upload {min} files under {size}."),
            None if min > 1 => format!("Upload {min}\u{2013}{max} files under {size}."),
            None if max == 1 => format!("Upload a file under {size}."),
            None => format!("Upload up to {max} files under {size}."),
        }
    }
}

/// An upload field's `file_types` ("image", "video", "audio", ".pdf"…):
/// the extensions they allow, and how Discord names them in the form
/// (web module 424170).
fn file_types(raw: &Value) -> (Vec<String>, Option<String>) {
    const KINDS: [(&str, &[&str]); 3] = [
        ("image", &["png", "gif", "jpg", "jpeg", "jfif", "webp", "avif"]),
        ("video", &["mp4", "mov", "qt", "webm"]),
        ("audio", &["mp3", "m4a", "wav", "ogg", "opus", "flac"]),
    ];
    let types: Vec<&str> = raw.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut dotted: Vec<&str> = types.iter().copied().filter(|t| t.starts_with('.')).collect();
    let mut exts: Vec<String> = dotted.iter().map(|t| t[1..].to_lowercase()).collect();
    let mut names = Vec::new();
    for (kind, list) in KINDS {
        if types.contains(&kind) {
            exts.extend(list.iter().map(|e| e.to_string()));
            names.push(kind);
        }
    }
    dotted.sort_unstable();
    names.extend(dotted);
    let named = match names.as_slice() {
        [] => None,
        [one] => Some(one.to_string()),
        [a, b] => Some(format!("{a} or {b}")),
        [rest @ .., last] => Some(format!("{}, or {last}", rest.join(", "))),
    };
    (exts, named)
}

/// Discord's 24 px FileUpIcon and CircleCheckIcon, white for tinting.
const FILE_UP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="#fff" d="M13.82 21.7c.17.05.14.3-.04.3H6a4 4 0 0 1-4-4V6a4 4 0 0 1 4-4h7.5c.28 0 .5.22.5.5V5a5 5 0 0 0 5 5h2.5c.28 0 .5.22.5.5v2.3a.4.4 0 0 1-.68.27l-.2-.2a3 3 0 0 0-4.24 0l-4 4a3 3 0 0 0 0 4.25c.3.3.6.46.94.58Z"/><path fill="#fff" d="M21.66 8c.03 0 .05-.03.04-.06a3 3 0 0 0-.58-.82l-4.24-4.24a3 3 0 0 0-.82-.58.04.04 0 0 0-.06.04V5a3 3 0 0 0 3 3h2.66ZM18.3 14.3a1 1 0 0 1 1.4 0l4 4a1 1 0 0 1-1.4 1.4L20 17.42V23a1 1 0 1 1-2 0v-5.59l-2.3 2.3a1 1 0 0 1-1.4-1.42l4-4Z"/></svg>"##;
const CIRCLE_CHECK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="#fff" d="M12 23a11 11 0 1 0 0-22 11 11 0 0 0 0 22Zm5.7-13.3a1 1 0 0 0-1.4-1.4L10 14.58l-2.3-2.3a1 1 0 0 0-1.4 1.42l3 3a1 1 0 0 0 1.4 0l7-7Z"/></svg>"##;

/// A form an app opened (`INTERACTION_MODAL_CREATE`).
pub struct BotModal {
    /// The interaction the form answers.
    id: String,
    custom_id: String,
    title: String,
    application: Id,
    app_name: String,
    app_icon: Option<String>,
    channel: Id,
    fields: Vec<Field>,
    /// Sent, waiting for the app (the nonce).
    submitting: Option<String>,
    /// The form, waiting for its files to be stored first.
    awaiting_files: Option<Value>,
    error: Option<String>,
    focus: bool,
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn modal_to_html(modal: &BotModal) -> String {
    let mut fields_html = String::new();
    for (i, f) in modal.fields.iter().enumerate() {
        match f {
            Field::Text { custom_id, label, description, paragraph, placeholder, min, max, required, value, .. } => {
                let req = if *required { " <span class='req'>*</span>" } else { "" };
                let desc = description.as_ref().map(|d| format!("<div class='desc'>{}</div>", html_escape(d))).unwrap_or_default();
                let ph = html_escape(placeholder);
                let val = html_escape(value);
                let input = if *paragraph {
                    format!("<textarea name='{id}' id='f{i}' placeholder='{ph}' minlength='{min}' maxlength='{max}' {req_attr}>{val}</textarea>",
                        id=html_escape(custom_id), i=i, ph=ph, min=min, max=max, req_attr=if *required {"required"} else {""}, val=val)
                } else {
                    format!("<input type='text' name='{id}' id='f{i}' placeholder='{ph}' value='{val}' minlength='{min}' maxlength='{max}' {req_attr} />",
                        id=html_escape(custom_id), i=i, ph=ph, val=val, min=min, max=max, req_attr=if *required {"required"} else {""})
                };
                fields_html.push_str(&format!("<div class='field'><label for='f{i}'>{}{req}</label>{desc}{input}</div>", html_escape(label), req=req, desc=desc, input=input, i=i));
            }
            Field::Select { custom_id, label, description, placeholder, options, min, max, required, picked, .. } => {
                let req = if *required { " <span class='req'>*</span>" } else { "" };
                let desc = description.as_ref().map(|d| format!("<div class='desc'>{}</div>", html_escape(d))).unwrap_or_default();
                let multi = *max > 1;
                let mut opts = String::new();
                if !multi {
                    opts.push_str(&format!("<option value='' disabled {}>{}</option>", if picked.is_empty() {"selected"} else {""}, html_escape(placeholder)));
                }
                for o in options {
                    let sel = if picked.contains(&o.value) { " selected" } else { "" };
                    opts.push_str(&format!("<option value='{}'{sel}>{}</option>", html_escape(&o.value), html_escape(&o.label)));
                }
                let mult_attr = if multi { format!(" multiple size='{}'", options.len().clamp(2,6)) } else { String::new() };
                let req_attr = if *required { " required" } else { "" };
                fields_html.push_str(&format!(
                    "<div class='field'><label for='f{i}'>{}{req}</label>{desc}<select name='{name}' id='f{i}' data-min='{min}' data-max='{max}'{mult_attr}{req_attr}>{opts}</select></div>",
                    html_escape(label), req=req, desc=desc, name=html_escape(custom_id), i=i, min=min, max=max, mult_attr=mult_attr, req_attr=req_attr, opts=opts));
            }
            Field::Display(text) => {
                fields_html.push_str(&format!("<div class='display'>{}</div>", html_escape(text)));
            }
            Field::Files(ff) => {
                let req = if ff.required { " <span class='req'>*</span>" } else { "" };
                let desc = ff.description.as_ref().map(|d| format!("<div class='desc'>{}</div>", html_escape(d))).unwrap_or_default();
                let hint = html_escape(&ff.subtitle());
                fields_html.push_str(&format!(
                    "<div class='field'><label>{}{}</label>{}<div class='file-note'>{}</div><div class='file-note small'>File uploads in webview modal are not supported yet; close and use the native fallback if needed.</div></div>",
                    html_escape(&ff.label), req, desc, hint));
            }
        }
    }
    let title = html_escape(&modal.title);
    let app = html_escape(&modal.app_name);
    let icon = modal.app_icon.as_ref().map(|u| format!("<img class='appicon' src='{}' />", html_escape(u))).unwrap_or_default();
    format!(r##"<!doctype html>
<html><head><meta charset="utf-8"><meta name="color-scheme" content="dark">
<style>
  :root {{ --bg:#313338; --bg2:#2b2d31; --bg3:#1e1f22; --text:#dbdee1; --muted:#b5bac1; --header:#f2f3f5; --input:#1e1f22; --border:#3f4147; --brand:#5865f2; --brand-hover:#4752c4; --danger:#f23f43; }}
  * {{ box-sizing:border-box; }}
  html,body {{ margin:0; padding:0; background:transparent; color:var(--text); font: 14px/1.4 gg sans, Noto Sans, Helvetica Neue, Arial, sans-serif; }}
  body {{ display:flex; align-items:center; justify-content:center; min-height:100vh; padding:24px; }}
  .overlay {{ position:fixed; inset:0; background:rgba(0,0,0,.7); }}
  .modal {{ position:relative; width:min(440px, calc(100vw - 32px)); background:var(--bg); border-radius:8px; box-shadow:0 0 0 1px rgba(0,0,0,.2), 0 2px 10px rgba(0,0,0,.3); overflow:hidden; }}
  .header {{ padding:16px 16px 0 16px; }}
  .title-row {{ display:flex; align-items:center; gap:10px; }}
  .appicon {{ width:24px; height:24px; border-radius:6px; flex:0 0 auto; }}
  h1 {{ margin:0; font-size:20px; line-height:24px; color:var(--header); font-weight:700; }}
  .appname {{ margin-top:4px; color:var(--muted); font-size:12px; }}
  .body {{ padding:16px; max-height:min(60vh, 520px); overflow:auto; }}
  .field {{ margin-bottom:16px; }}
  label {{ display:block; margin-bottom:8px; font-size:12px; font-weight:700; text-transform:uppercase; letter-spacing:.02em; color:var(--header); }}
  .req {{ color:var(--danger); }}
  .desc {{ margin:-4px 0 8px 0; color:var(--muted); font-size:12px; line-height:1.33; }}
  input[type=text], textarea, select {{ width:100%; background:var(--input); color:var(--text); border:1px solid transparent; border-radius:4px; padding:10px; font:inherit; outline:none; }}
  input[type=text]:focus, textarea:focus, select:focus {{ border-color:#00a8fc; }}
  textarea {{ min-height:100px; resize:vertical; }}
  select[multiple] {{ padding:6px; }}
  .display {{ margin-bottom:12px; color:var(--text); white-space:pre-wrap; }}
  .file-note {{ color:var(--muted); font-size:12px; padding:10px; background:var(--bg2); border-radius:4px; }}
  .file-note.small {{ margin-top:8px; opacity:.8; }}
  .footer {{ display:flex; justify-content:flex-end; gap:8px; padding:16px; background:var(--bg2); }}
  button {{ appearance:none; border:0; border-radius:3px; padding:10px 16px; font:500 14px/16px gg sans, Noto Sans, Arial, sans-serif; cursor:pointer; }}
  .cancel {{ background:transparent; color:var(--text); }}
  .cancel:hover {{ text-decoration:underline; }}
  .submit {{ background:var(--brand); color:#fff; min-width:96px; }}
  .submit:hover {{ background:var(--brand-hover); }}
  .submit:disabled {{ opacity:.5; cursor:not-allowed; }}
</style></head>
<body>
  <div class="overlay" onclick="cancel()"></div>
  <form class="modal" id="form" onsubmit="return doSubmit(event)">
    <div class="header">
      <div class="title-row">{icon}<h1>{title}</h1></div>
      <div class="appname">{app}</div>
    </div>
    <div class="body">{fields}</div>
    <div class="footer">
      <button type="button" class="cancel" onclick="cancel()">Cancel</button>
      <button type="submit" class="submit" id="submitBtn">Submit</button>
    </div>
  </form>
<script>
function cancel(){{ window.ipc.postMessage('cancel'); }}
function doSubmit(e){{
  e.preventDefault();
  const data = {{}};
  const form = document.getElementById('form');
  for (const el of form.elements) {{
    if (!el.name) continue;
    if (el.tagName === 'SELECT' && el.multiple) {{
      data[el.name] = Array.from(el.selectedOptions).map(o=>o.value);
    }} else if (el.tagName === 'SELECT') {{
      data[el.name] = el.value;
    }} else {{
      data[el.name] = el.value;
    }}
  }}
  document.getElementById('submitBtn').disabled = true;
  window.ipc.postMessage('submit:' + JSON.stringify(data));
  return false;
}}
document.addEventListener('keydown', (e)=>{{ if(e.key==='Escape') cancel(); }});
</script>
</body></html>"##, icon=icon, title=title, app=app, fields=fields_html)
}

fn apply_modal_submit(modal: &mut BotModal, values: &serde_json::Value) {
    let Some(map) = values.as_object() else { return };
    for field in &mut modal.fields {
        match field {
            Field::Text { custom_id, value, .. } => {
                if let Some(v) = map.get(custom_id).and_then(|v| v.as_str()) {
                    *value = v.to_string();
                }
            }
            Field::Select { custom_id, picked, max, .. } => {
                if let Some(v) = map.get(custom_id) {
                    if let Some(arr) = v.as_array() {
                        *picked = arr.iter().filter_map(|x| x.as_str().map(str::to_string)).take(*max).collect();
                    } else if let Some(s) = v.as_str() {
                        if s.is_empty() { picked.clear(); } else { *picked = vec![s.to_string()]; }
                    }
                }
            }
            Field::Files(_) | Field::Display(_) => {}
        }
    }
}

fn modal_has_file_fields(modal: &BotModal) -> bool {
    modal.fields.iter().any(|f| matches!(f, Field::Files(_)))
}

fn new_nonce() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    Id::from_timestamp_ms(now).0.to_string()
}

fn strong(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(crate::style::BOLD.into()))
}

/// Discord's three pulsing dots (a button or form waiting for its app).
pub fn loading_dots(ui: &Ui, center: egui::Pos2, color: Color32) {
    let time = ui.input(|i| i.time);
    for k in 0..3 {
        let phase = ((time / 1.4 - k as f64 * 0.14).rem_euclid(1.0)) as f32;
        // Up and back down over the first 60 % of the cycle.
        let pulse = if phase < 0.6 { (phase / 0.6 * std::f32::consts::PI).sin() } else { 0.0 };
        let c = pos2(center.x + (k as f32 - 1.0) * 9.0, center.y);
        ui.painter().circle_filled(c, 2.5 + pulse * 0.8, color.gamma_multiply(0.35 + 0.65 * pulse));
    }
    if super::animating() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
}

impl RustCord {
    /// Is this message waiting for its app? `Some(true)` for the control
    /// that was used, `Some(false)` for the message's other controls.
    pub(super) fn interaction_state(&self, msg: Id, custom_id: Option<&str>) -> Option<bool> {
        let p = self.interaction.as_ref().filter(|p| p.msg == Some(msg))?;
        Some(custom_id == Some(p.custom_id.as_str()))
    }

    fn interaction_base(&self, channel: Id, application: Id, nonce: &str) -> Option<Value> {
        let session_id = self.store.session_id.clone()?;
        let guild = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        Some(json!({
            "nonce": nonce,
            "guild_id": guild.map(|g| g.to_string()),
            "channel_id": channel.to_string(),
            "application_id": application.to_string(),
            "session_id": session_id,
        }))
    }

    /// Click a bot's button or pick from its select menu (`values`): an
    /// interaction of type 3, like the official client sends.
    pub(super) fn start_interaction(&mut self, channel: Id, msg: Id, component_type: u8, custom_id: String, values: Option<Vec<String>>) {
        self.open_select = None;
        // One at a time, as in Discord (the controls are off meanwhile).
        if self.interaction.is_some() {
            return;
        }
        let Some(m) = self.store.message(channel, msg) else { return };
        let (application, flags) = (m.application_id.unwrap_or(m.author.id), m.flags);
        let nonce = new_nonce();
        let Some(mut body) = self.interaction_base(channel, application, &nonce) else {
            self.toast(crate::i18n::tr("Not connected yet, try again in a moment."), true);
            return;
        };
        let mut data = json!({ "component_type": component_type, "custom_id": custom_id });
        if let Some(v) = values {
            data["type"] = json!(component_type);
            data["values"] = json!(v);
        }
        body["type"] = json!(3);
        body["message_flags"] = json!(flags);
        body["message_id"] = json!(msg.to_string());
        body["data"] = data;
        self.interaction_failed = None;
        self.interaction = Some(PendingInteraction { nonce: nonce.clone(), msg: Some(msg), custom_id, at: Instant::now() });
        self.api(&format!("interact:{nonce}"), reqwest::Method::POST, "/interactions", Some(body));
    }

    /// The app answered (`ok`) or failed to. True when `nonce` was one of
    /// RustCord's (a button, select or form; slash commands report on their own).
    pub fn interaction_done(&mut self, nonce: &str, ok: bool) -> bool {
        let mut ours = false;
        // An autocomplete answer (interaction type 8) is not a failure when
        // the app chooses to show nothing.
        if let Some(d) = self.compose.command.as_mut() {
            if d.suggest.as_ref().is_some_and(|s| s.nonce.as_deref() == Some(nonce)) {
                if let Some(s) = &mut d.suggest {
                    if !ok {
                        s.rows.clear();
                    }
                }
                return true;
            }
        }
        if self.interaction.as_ref().is_some_and(|p| p.nonce == nonce) {
            let p = self.interaction.take();
            if !ok {
                self.interaction_failed = p.and_then(|p| p.msg);
            }
            ours = true;
        }
        if self.bot_modal.as_ref().is_some_and(|m| m.submitting.as_deref() == Some(nonce)) {
            if ok {
                self.bot_modal = None;
            } else if let Some(m) = &mut self.bot_modal {
                m.submitting = None;
                m.error = Some(crate::i18n::tr("Something went wrong. Try again.").into());
            }
            ours = true;
        }
        ours
    }

    /// `INTERACTION_CREATE`: the app's answer to one of RustCord's
    /// interactions. Autocomplete suggestions (type 8) fill the focused
    /// option's list; anything else is just an acknowledgement.
    pub fn interaction_create(&mut self, d: &Value) {
        let nonce = d["nonce"].as_str().unwrap_or_default();
        let Some(data) = d["data"].as_object() else { return };
        let choices = data.get("choices").and_then(|c| c.as_array()).cloned().unwrap_or_default();
        let Some(cmd) = self.compose.command.as_mut() else { return };
        let Some(s) = cmd.suggest.as_mut() else { return };
        if s.nonce.as_deref() != Some(nonce) {
            return;
        }
        s.rows = choices
            .iter()
            .filter_map(|c| {
                let name = c["name"].as_str().unwrap_or_default();
                if name.is_empty() {
                    return None;
                }
                // A choice's value may be a string or a number.
                let value = match &c["value"] {
                    Value::String(v) => v.clone(),
                    v if !v.is_null() => v.to_string().trim_matches('"').to_string(),
                    _ => name.to_string(),
                };
                Some((name.to_string(), value))
            })
            .collect();
        s.sel = 0;
    }

    /// Asks the app for autocomplete on the command's focused option, once the
    /// value has settled (Discord asks as you type; a short wait keeps one
    /// request per pause instead of one per key).
    pub(super) fn command_suggest_tick(&mut self) {
        let Some(d) = self.compose.command.as_mut() else { return };
        let Some(field) = self.compose.command_focus.clone() else { return };
        let value = d.values.iter().find(|(n, _)| *n == field).map(|(_, v)| v.clone()).unwrap_or_default();
        match d.suggest.as_mut() {
            Some(s) if s.option == field => {
                // Already asked for this exact value (request in flight or done).
                if s.asked == value && s.nonce.is_some() {
                    return;
                }
                // Initial empty focus: ask immediately (no debounce needed).
                let initial = s.asked.is_empty() && value.is_empty() && s.nonce.is_none() && s.rows.is_empty();
                if !initial {
                    if s.asked == value {
                        return;
                    }
                    if s.at.elapsed() < std::time::Duration::from_millis(300) {
                        self.ctx.request_repaint_after(std::time::Duration::from_millis(300) - s.at.elapsed());
                        return;
                    }
                }
            }
            _ => {
                d.suggest = Some(crate::features::Suggest { option: field.clone(), asked: String::new(), at: std::time::Instant::now(), nonce: None, rows: Vec::new(), sel: 0, nav: 0, pick: false });
                // fall through to ask on next tick once elapsed is 0; but we want fast first ask
            }
        }
        let (Some(session_id), Some(app)) = (self.store.session_id.clone(), d.cmd["application_id"].as_str().and_then(|a| a.parse::<u64>().ok()).map(Id)) else { return };
        let guild = self.store.channels.get(&d.channel).and_then(|c| c.guild_id);
        let nonce = new_nonce();
        let filled: Vec<(String, String)> = d.values.clone();
        if let Some(s) = &mut d.suggest {
            s.asked = value.clone();
            s.nonce = Some(nonce.clone());
            s.at = std::time::Instant::now();
            s.rows.clear();
            s.sel = 0;
        }
        let body = json!({
            "type": 4,
            "nonce": nonce,
            "guild_id": guild.map(|g| g.to_string()),
            "channel_id": d.channel.to_string(),
            "application_id": app.to_string(),
            "session_id": session_id,
            "data": {
                "version": d.cmd["version"],
                "id": d.cmd["id"],
                "name": d.cmd["name"],
                "type": d.cmd["type"].as_u64().unwrap_or(1),
                "options": filled.iter().filter(|(n, v)| !v.is_empty() && *n != field).map(|(n, v)| json!({ "type": 3, "name": n, "value": v })).collect::<Vec<_>>(),
                "guild_id": d.cmd["guild_id"].as_str().map(|g| json!(g)),
                "application_command": d.cmd,
                "focused_option": json!({ "type": 3, "name": field, "value": value }),
                "option": json!({ "type": 3, "name": field, "value": value }),
                "query": value,
                "subcommand": d.path.last().map(|n| json!(n)),
                "path": d.path,
            },
        });
        self.api(&format!("interact:{nonce}"), reqwest::Method::POST, "/interactions", Some(body));
    }

    /// `INTERACTION_MODAL_CREATE`: an app answered with a form.
    pub fn open_bot_modal(&mut self, d: &Value) {
        let Some(channel) = Id::from_value(&d["channel_id"]) else { return };
        // The click that led here is answered.
        if let Some(nonce) = d["nonce"].as_str() {
            self.interaction_done(nonce, true);
        }
        let app = &d["application"];
        let Some(application) = Id::from_value(&app["id"]) else { return };
        let comps: Vec<Component> = serde_json::from_value(d["components"].clone()).unwrap_or_default();
        let raw = d["components"].as_array().cloned().unwrap_or_default();
        let id_of = |v: &Value| v["id"].as_u64();
        let mut fields = Vec::new();
        for (c, v) in comps.iter().zip(&raw) {
            match c.kind {
                // The classic form: one text input per action row.
                1 => {
                    for (child, cv) in c.components.iter().zip(v["components"].as_array().into_iter().flatten()) {
                        if child.kind == 4 {
                            fields.push(text_field(child, id_of(cv), child.label.clone().unwrap_or_default(), None, false));
                        }
                    }
                }
                // A label around a text input or a select.
                18 => {
                    let (label, description) = (c.label.clone().unwrap_or_default(), c.description.clone());
                    match c.component.as_deref() {
                        Some(child) if child.kind == 4 => fields.push(text_field(child, id_of(&v["component"]), label, description, true)),
                        Some(child) if child.kind == 3 => fields.push(Field::Select {
                            custom_id: child.custom_id.clone().unwrap_or_default(),
                            id: id_of(&v["component"]),
                            label,
                            description,
                            placeholder: child.placeholder.clone().unwrap_or_else(|| crate::i18n::tr("Make a selection").into()),
                            options: child.options.clone(),
                            min: child.min_values.unwrap_or(1) as usize,
                            max: child.max_values.unwrap_or(1).max(1) as usize,
                            required: child.required.unwrap_or(false),
                            picked: child.options.iter().filter(|o| o.default).map(|o| o.value.clone()).collect(),
                            open: false,
                        }),
                        Some(child) if child.kind == 19 => fields.push(Field::Files(FileField::new(child, &v["component"], label, description, self.form_file_cap(channel)))),
                        _ => {}
                    }
                }
                10 => fields.push(Field::Display(c.content.clone().unwrap_or_default())),
                _ => {}
            }
        }
        let app_icon = app["icon"].as_str().map(|h| format!("https://cdn.discordapp.com/app-icons/{application}/{h}.png?size=64"));
        self.bot_modal = Some(BotModal {
            id: d["id"].as_str().unwrap_or_default().to_string(),
            custom_id: d["custom_id"].as_str().unwrap_or_default().to_string(),
            title: d["title"].as_str().unwrap_or(crate::i18n::tr("Form")).to_string(),
            application,
            app_name: app["name"].as_str().unwrap_or(crate::i18n::tr("this app")).to_string(),
            app_icon,
            channel,
            fields,
            submitting: None,
            awaiting_files: None,
            error: None,
            focus: true,
        });
    }

    /// The open form, and each frame the check for a click nobody answered.
    /// The modal is rendered by an in-app webview (see `manage_bot_modal_view`);
    /// the egui version is kept only as a fallback when the webview can't open.
    pub fn bot_modal_ui(&mut self, ctx: &egui::Context) {
        if self.interaction.as_ref().is_some_and(|p| p.at.elapsed() > GIVE_UP) {
            let nonce = self.interaction.as_ref().map(|p| p.nonce.clone()).unwrap_or_default();
            self.interaction_done(&nonce, false);
        }
        let Some(mut modal) = self.bot_modal.take() else { return };
        self.send_with_stored_files(&mut modal);

        // Webview owns the UI; just keep the modal state alive.
        if self.bot_modal_view.is_some() {
            self.bot_modal = Some(modal);
            return;
        }

        let t = self.theme.clone();
        let busy = modal.submitting.is_some();
        // Files dropped on the window go to the form's first file field
        // with room (the composer behind the form doesn't take them).
        let drop_to = modal.fields.iter().position(|f| matches!(f, Field::Files(ff) if ff.files.len() < ff.max)).filter(|_| !busy);
        let dragging = drop_to.filter(|_| ctx.input(|i| !i.raw.hovered_files.is_empty()));
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if let Some(Field::Files(ff)) = drop_to.and_then(|i| modal.fields.get_mut(i)) {
            ff.add(dropped);
        }
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let mut submit = false;
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("bot_modal_dim")).order(Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (_, r) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(178));
            close |= r.clicked();
        });
        egui::Area::new(egui::Id::new("bot_modal")).order(Order::Foreground).anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0)).show(ctx, |ui| {
            ui.ctx().move_to_top(ui.layer_id());
            Frame::none()
                .fill(t.bg_secondary)
                .rounding(12.0)
                .stroke(Stroke::new(1.0_f32, t.border_subtle))
                .shadow(egui::epaint::Shadow { offset: vec2(0.0, 12.0), blur: 24.0, spread: 0.0, color: Color32::from_black_alpha(61) })
                .inner_margin(Margin { left: 24.0, right: 24.0, top: 24.0, bottom: 24.0 })
                .show(ui, |ui| {
                    let w = 432.0;
                    ui.set_width(w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    // Header: the app's icon, the title, close.
                    let (head, _) = ui.allocate_exact_size(vec2(w, 32.0), Sense::hover());
                    let mut x = head.left();
                    if let Some(url) = &modal.app_icon {
                        egui::Image::new(url.as_str()).rounding(12.0).paint_at(ui, Rect::from_min_size(pos2(x, head.center().y - 12.0), vec2(24.0, 24.0)));
                        x += 36.0;
                    }
                    let p = ui.painter_at(Rect::from_min_max(pos2(x, head.top()), pos2(head.right() - 44.0, head.bottom())));
                    super::paint_text_emoji(ui, &p, pos2(x, head.center().y), &modal.title, strong(24.0), t.header_primary);
                    let xr = Rect::from_center_size(pos2(head.right() - 4.0, head.top() + 4.0), vec2(40.0, 40.0));
                    let xb = ui.interact(xr, egui::Id::new("bot_modal_close"), Sense::click());
                    if xb.hovered() {
                        ui.painter().rect_filled(xr, 8.0, t.bg_hover);
                    }
                    ui.painter().text(xr.center(), Align2::CENTER_CENTER, icon::CLOSE, icon_font(16.0), if xb.hovered() { t.header_primary } else { t.interactive_normal });
                    close |= xb.on_hover_cursor(CursorIcon::PointingHand).clicked();
                    ui.add_space(24.0);

                    egui::ScrollArea::vertical().max_height((screen.height() - 280.0).max(160.0)).show(ui, |ui| {
                        ui.set_width(w);
                        warning(ui, &t, &modal.app_name);
                        let mut focus = std::mem::take(&mut modal.focus);
                        for (i, f) in modal.fields.iter_mut().enumerate() {
                            ui.add_space(if i == 0 { 16.0 } else { 24.0 });
                            submit |= field_ui(ui, &t, i, f, &mut focus, busy, dragging == Some(i));
                        }
                        if let Some(e) = &modal.error {
                            ui.add_space(12.0);
                            ui.label(RichText::new(e).size(14.0).color(t.danger));
                        }
                    });

                    // Footer: two equal buttons.
                    ui.add_space(24.0);
                    let ready = modal.fields.iter().all(field_ready);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let bw = (w - 8.0) / 2.0;
                        let (r, b) = ui.allocate_exact_size(vec2(bw, 40.0), Sense::click());
                        ui.painter().rect(r, 8.0, crate::style::rgba(151, 151, 159, if b.hovered() { 51 } else { 31 }), Stroke::new(1.0_f32, crate::style::overlay(0.04)));
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, crate::i18n::tr("Cancel"), medium(16.0), Color32::from_rgb(251, 251, 251));
                        close |= b.on_hover_cursor(CursorIcon::PointingHand).clicked();
                        let on = ready && !busy;
                        let (r, b) = ui.allocate_exact_size(vec2(bw, 40.0), if on { Sense::click() } else { Sense::hover() });
                        let fill = if b.hovered() && on { Color32::from_rgb(0x47, 0x52, 0xc4) } else { BRAND };
                        ui.painter().rect(r, 8.0, fill.gamma_multiply(if on || busy { 1.0 } else { 0.5 }), Stroke::new(1.0_f32, crate::style::rgba(255, 255, 255, 20)));
                        if busy {
                            loading_dots(ui, r.center(), Color32::WHITE);
                        } else {
                            ui.painter().text(r.center(), Align2::CENTER_CENTER, crate::i18n::tr("Submit"), medium(16.0), Color32::WHITE.gamma_multiply(if on { 1.0 } else { 0.6 }));
                        }
                        submit |= b.on_hover_cursor(if on { CursorIcon::PointingHand } else { CursorIcon::NotAllowed }).clicked();
                        submit &= on;
                    });
                });
        });
        if submit {
            self.submit_bot_modal(&mut modal);
        }
        // A form being sent stays up until the app has answered.
        if !close || busy {
            self.bot_modal = Some(modal);
        }
    }

    /// Create/manage the in-app webview that renders the bot modal. Falls back
    /// to the egui modal if the webview can't be created (or modal has file
    /// fields, which the webview doesn't bridge yet).
    pub fn manage_bot_modal_view(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let Some(modal) = self.bot_modal.as_ref() else {
            self.bot_modal_view = None;
            self.bot_modal_rect = None;
            return;
        };
        // File-upload modals need native file picking; keep egui fallback.
        if modal_has_file_fields(modal) || modal.submitting.is_some() || modal.awaiting_files.is_some() {
            self.bot_modal_view = None;
            return;
        }

        let screen = ctx.screen_rect();
        let w = 480.0_f32.min(screen.width() - 32.0).max(320.0);
        let h = 560.0_f32.min(screen.height() - 48.0).max(280.0);
        let rect = egui::Rect::from_center_size(screen.center(), egui::vec2(w, h));
        self.bot_modal_rect = Some(rect);
        let ppp = ctx.pixels_per_point();

        if self.bot_modal_view.is_none() {
            let html = modal_to_html(modal);
            match crate::modal_view::ModalView::open(frame, ctx, rect, ppp, html) {
                Ok(v) => {
                    self.bot_modal_view = Some(v);
                }
                Err(e) => {
                    log::warn!("bot modal webview: {e}");
                    // leave bot_modal_view None so egui fallback renders
                    return;
                }
            }
        }

        if let Some(v) = &self.bot_modal_view {
            v.set_bounds(rect, ppp);
            v.set_visible(true);
            while let Some(msg) = v.poll() {
                if msg == "cancel" {
                    self.bot_modal = None;
                    self.bot_modal_view = None;
                    return;
                } else if let Some(payload) = msg.strip_prefix("submit:") {
                    if let Ok(values) = serde_json::from_str::<serde_json::Value>(payload) {
                        if let Some(mut modal) = self.bot_modal.take() {
                            apply_modal_submit(&mut modal, &values);
                            self.submit_bot_modal(&mut modal);
                            // Keep modal around while submitting (submit_bot_modal sets submitting).
                            if modal.submitting.is_some() || modal.awaiting_files.is_some() {
                                self.bot_modal = Some(modal);
                                // switch to egui fallback for the submitting state / file phase
                                self.bot_modal_view = None;
                            } else if modal.error.is_some() {
                                // Reopen webview next frame with error shown? For now show egui fallback.
                                self.bot_modal = Some(modal);
                                self.bot_modal_view = None;
                            } else {
                                self.bot_modal = None;
                                self.bot_modal_view = None;
                            }
                        }
                    }
                    return;
                }
            }
        }
    }

    fn submit_bot_modal(&mut self, modal: &mut BotModal) {
        let nonce = new_nonce();
        let Some(mut body) = self.interaction_base(modal.channel, modal.application, &nonce) else {
            modal.error = Some(crate::i18n::tr("Not connected yet, try again in a moment.").into());
            return;
        };
        let with_id = |mut v: Value, id: &Option<u64>| {
            if let Some(id) = id {
                v["id"] = json!(id);
            }
            v
        };
        // Discord's client stores the files first; each file field then names
        // its files by their place in the form's `attachments`.
        let mut uploads = Vec::new();
        let components: Vec<Value> = modal
            .fields
            .iter()
            .filter_map(|f| match f {
                // An unanswered input goes out as null, like Discord web's.
                Field::Text { custom_id, id, value, in_label, .. } => {
                    let value = (!value.is_empty()).then_some(value);
                    let input = with_id(json!({ "type": 4, "custom_id": custom_id, "value": value }), id);
                    Some(if *in_label { json!({ "type": 18, "component": input }) } else { json!({ "type": 1, "components": [input] }) })
                }
                Field::Select { custom_id, id, picked, .. } => {
                    let values = (!picked.is_empty()).then_some(picked);
                    Some(json!({ "type": 18, "component": with_id(json!({ "type": 3, "custom_id": custom_id, "values": values }), id) }))
                }
                Field::Files(f) => {
                    let first = uploads.len();
                    uploads.extend(f.files.iter().map(|p| Upload {
                        filename: p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into()),
                        data: UploadData::Disk(p.clone()),
                    }));
                    let values: Vec<usize> = (first..uploads.len()).collect();
                    Some(json!({ "type": 18, "component": with_id(json!({ "type": 19, "custom_id": f.custom_id, "values": values }), &f.id) }))
                }
                Field::Display(_) => None,
            })
            .collect();
        body["type"] = json!(5);
        body["data"] = json!({ "id": modal.id, "custom_id": modal.custom_id, "components": components });
        modal.error = None;
        modal.submitting = Some(nonce.clone());
        if uploads.is_empty() {
            self.api(&format!("interact:{nonce}"), reqwest::Method::POST, "/interactions", Some(body));
            return;
        }
        let tag = format!("formfiles:{nonce}");
        self.api_results.remove(&tag);
        self.api_pending.insert(tag.clone());
        self.backend.send(Command::StoreFiles { tag, channel: modal.channel, uploads });
        modal.awaiting_files = Some(body);
    }

    /// The form's files are stored: send it, naming them (or say why they
    /// couldn't be).
    fn send_with_stored_files(&mut self, modal: &mut BotModal) {
        let Some(nonce) = modal.submitting.clone().filter(|_| modal.awaiting_files.is_some()) else { return };
        let Some(stored) = self.api_results.remove(&format!("formfiles:{nonce}")) else { return };
        let Some(mut body) = modal.awaiting_files.take() else { return };
        match stored {
            Ok(attachments) => {
                body["data"]["attachments"] = attachments;
                self.api(&format!("interact:{nonce}"), reqwest::Method::POST, "/interactions", Some(body));
            }
            Err(e) => {
                modal.submitting = None;
                modal.error = Some(e);
            }
        }
    }

    /// Discord's size cap for a form's files (web module 453771 `o2`, and
    /// 20 MB at least): the larger of your Nitro's and the server's boost
    /// limit.
    fn form_file_cap(&self, channel: Id) -> String {
        const MB: u64 = 1024 * 1024;
        let mine = match self.store.me.as_ref().and_then(|u| u.premium_type) {
            Some(2) => 500 * MB,
            Some(1 | 3) => 50 * MB,
            _ => 10 * MB,
        };
        let features = self.store.channels.get(&channel).and_then(|c| c.guild_id).and_then(|g| self.store.guilds.get(&g)).and_then(|g| g.guild.features.as_ref());
        let has = |f: &str| features.is_some_and(|l| l.iter().any(|x| x == f));
        let server = if has("MAX_FILE_SIZE_100_MB") {
            100 * MB
        } else if has("MAX_FILE_SIZE_50_MB") {
            50 * MB
        } else {
            10 * MB
        };
        let mb = mine.max(server).max(20 * MB).div_ceil(MB);
        if mb < 1024 {
            format!("{mb} MB")
        } else {
            format!("{} GB", (mb as f64 / 1024.0 * 10.0).round() / 10.0)
        }
    }
}

fn text_field(c: &Component, id: Option<u64>, label: String, description: Option<String>, in_label: bool) -> Field {
    Field::Text {
        custom_id: c.custom_id.clone().unwrap_or_default(),
        id,
        label,
        description,
        paragraph: c.style == Some(2),
        placeholder: c.placeholder.clone().unwrap_or_default(),
        min: c.min_length.unwrap_or(0) as usize,
        max: c.max_length.unwrap_or(4000).clamp(1, 4000) as usize,
        // Discord sends `required: true` for required inputs; a missing one is
        // optional (Discord web reads it as `required ?? false`), so an empty
        // optional field doesn't hold the form back (#49).
        required: c.required.unwrap_or(false),
        value: c.value.clone().unwrap_or_default(),
        in_label,
    }
}

/// Can the form be sent as far as this input goes?
fn field_ready(f: &Field) -> bool {
    match f {
        Field::Text { min, required, value, .. } => {
            let n = value.chars().count();
            if n == 0 {
                !*required
            } else {
                n >= *min
            }
        }
        Field::Select { min, required, picked, .. } => {
            if picked.is_empty() {
                !*required
            } else {
                picked.len() >= *min
            }
        }
        Field::Files(f) => {
            if f.files.is_empty() {
                !f.required
            } else {
                (f.min..=f.max).contains(&f.files.len())
            }
        }
        Field::Display(_) => true,
    }
}

/// Discord's notice at the top of every app form.
fn warning(ui: &mut Ui, t: &Theme, app: &str) {
    Frame::none()
        .fill(crate::style::rgba(240, 178, 50, 20))
        .stroke(Stroke::new(1.0_f32, crate::style::rgba(240, 178, 50, 82)))
        .rounding(8.0)
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // A warning triangle.
                let (r, _) = ui.allocate_exact_size(vec2(24.0, 18.0), Sense::hover());
                let c = pos2(r.left() + 8.0, r.center().y);
                let tri = vec![pos2(c.x, c.y - 7.0), pos2(c.x + 8.0, c.y + 6.5), pos2(c.x - 8.0, c.y + 6.5)];
                ui.painter().add(egui::Shape::convex_polygon(tri, Color32::from_rgb(240, 178, 50), Stroke::NONE));
                ui.painter().text(pos2(c.x, c.y + 1.5), Align2::CENTER_CENTER, "!", strong(10.0), Color32::from_rgb(40, 30, 0));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    let text = |s: &str| RichText::new(s).size(14.0).line_height(Some(18.0)).color(t.header_primary);
                    ui.label(text(crate::i18n::tr("This form will be submitted to ")));
                    ui.label(text(app).family(egui::FontFamily::Name(crate::style::BOLD.into())));
                    ui.label(text(crate::i18n::tr(". Do not share passwords or other sensitive information.")));
                });
            });
        });
}

/// One input with its label. True when Enter asked to send the form.
/// `dropping`: files are dragged over the window, for this field.
fn field_ui(ui: &mut Ui, t: &Theme, index: usize, f: &mut Field, focus: &mut bool, busy: bool, dropping: bool) -> bool {
    let label_row = |ui: &mut Ui, label: &str, description: &Option<String>, required: bool| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new(label).font(medium(16.0)).color(t.header_primary));
            if required {
                ui.label(RichText::new("*").font(medium(16.0)).color(t.danger));
            }
        });
        if let Some(d) = description.as_ref().filter(|d| !d.is_empty()) {
            ui.add_space(4.0);
            ui.label(RichText::new(d).size(14.0).color(t.text_muted));
        }
        ui.add_space(8.0);
    };
    match f {
        Field::Display(text) => {
            ui.label(RichText::new(text.as_str()).size(16.0).color(t.text_normal));
            false
        }
        Field::Files(f) => {
            label_row(ui, &f.label, &f.description, f.required);
            files_ui(ui, t, index, f, busy, dropping);
            false
        }
        Field::Text { label, description, paragraph, placeholder, max, required, value, .. } => {
            label_row(ui, label, description, *required);
            let id = egui::Id::new(("bot_modal_field", index));
            let focused = ui.memory(|m| m.has_focus(id));
            let out = Frame::none()
                .fill(Color32::from_black_alpha(31))
                .stroke(Stroke::new(1.0_f32, if focused { BRAND } else { crate::style::overlay(0.2) }))
                .rounding(8.0)
                .inner_margin(Margin::symmetric(12.0, 9.0))
                .show(ui, |ui| {
                    let edit = if *paragraph { egui::TextEdit::multiline(value).desired_rows(4) } else { egui::TextEdit::singleline(value) };
                    ui.add_enabled(
                        !busy,
                        edit.id(id).frame(false).desired_width(f32::INFINITY).font(FontId::proportional(16.0)).text_color(t.text_normal).hint_text(RichText::new(placeholder.as_str()).color(t.text_muted)).char_limit(*max),
                    )
                });
            if std::mem::take(focus) {
                out.inner.request_focus();
            }
            // Enter sends from a one-line input.
            !*paragraph && out.inner.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
        }
        Field::Select { label, description, placeholder, options, max, required, picked, open, .. } => {
            label_row(ui, label, description, *required);
            let shown: Vec<&str> = options.iter().filter(|o| picked.contains(&o.value)).map(|o| o.label.as_str()).collect();
            let text = if shown.is_empty() { placeholder.clone() } else { shown.join(", ") };
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), if busy { Sense::hover() } else { Sense::click() });
            ui.painter().rect(rect, 8.0, Color32::from_black_alpha(31), Stroke::new(1.0_f32, if *open { BRAND } else { crate::style::overlay(0.2) }));
            let p = ui.painter_at(rect.shrink2(vec2(12.0, 0.0)));
            super::paint_text_emoji(ui, &p, pos2(rect.left() + 12.0, rect.center().y), &text, medium(16.0), if shown.is_empty() { t.text_muted } else { t.text_normal });
            ui.painter().text(pos2(rect.right() - 17.0, rect.center().y), Align2::CENTER_CENTER, icon::CHEVRON_DOWN, icon_font(11.0), t.interactive_normal);
            if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                *open = !*open;
            }
            if *open {
                ui.add_space(4.0);
                Frame::none().fill(t.bg_floating).stroke(Stroke::new(1.0_f32, t.border_subtle)).rounding(8.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical().id_salt(("bot_modal_options", index)).max_height(200.0).show(ui, |ui| {
                        for o in options.iter() {
                            let on = picked.contains(&o.value);
                            let (r, b) = ui.allocate_exact_size(vec2(ui.available_width(), if o.description.is_some() { 56.0 } else { 40.0 }), Sense::click());
                            if b.hovered() || on {
                                ui.painter().rect_filled(r.shrink(2.0), 6.0, t.bg_hover);
                            }
                            let p = ui.painter_at(r.shrink2(vec2(8.0, 0.0)));
                            let y = if o.description.is_some() { r.top() + 17.0 } else { r.center().y };
                            super::paint_text_emoji(ui, &p, pos2(r.left() + 10.0, y), &o.label, strong(14.0), t.header_primary);
                            if let Some(d) = &o.description {
                                super::paint_text_emoji(ui, &p, pos2(r.left() + 10.0, r.top() + 39.0), d, FontId::proportional(14.0), t.text_muted);
                            }
                            if on {
                                ui.painter().text(pos2(r.right() - 18.0, r.center().y), Align2::CENTER_CENTER, icon::CHECK, icon_font(12.0), BRAND);
                            }
                            if b.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                if on {
                                    picked.retain(|v| v != &o.value);
                                } else if *max <= 1 {
                                    *picked = vec![o.value.clone()];
                                    *open = false;
                                } else if picked.len() < *max {
                                    picked.push(o.value.clone());
                                }
                            }
                        }
                    });
                });
            }
            false
        }
    }
}

/// Discord's file field (web module 713235): a box to drop files on or
/// browse for them, with the picked files in two columns under it. A field
/// for one file shows just that file once picked.
fn files_ui(ui: &mut Ui, t: &Theme, index: usize, f: &mut FileField, busy: bool, dropping: bool) {
    let mut remove = None;
    if f.max == 1 && f.files.len() == 1 {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::hover());
        if file_chip(ui, t, r, egui::Id::new(("bot_modal_file", index, 0)), &f.files[0], true, busy) {
            remove = Some(0);
        }
    } else {
        let border = if f.error.is_some() { t.danger } else { crate::style::overlay(0.2) };
        Frame::none()
            .fill(if dropping { t.bg_floating } else { Color32::from_black_alpha(31) })
            .stroke(Stroke::new(1.0_f32, border))
            .rounding(8.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let w = ui.available_width();
                ui.add_space(24.0);
                let line = |ui: &mut Ui, text: &str, font: FontId, color: Color32| {
                    let g = ui.painter().layout(text.to_string(), font, color, w - 24.0);
                    let (r, _) = ui.allocate_exact_size(vec2(w, g.size().y), Sense::hover());
                    ui.painter().galley(pos2(r.center().x - g.size().x / 2.0, r.top()), g, color);
                };
                let svg_icon = |ui: &mut Ui, name: &str, svg: &'static [u8]| {
                    let (r, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
                    egui::Image::from_bytes(format!("bytes://{name}.svg"), svg).tint(t.header_primary).paint_at(ui, Rect::from_center_size(r.center(), vec2(20.0, 20.0)));
                    ui.add_space(8.0);
                };
                if dropping {
                    svg_icon(ui, "file-up", FILE_UP_SVG);
                    line(ui, "Drop here to upload", FontId::proportional(16.0), t.header_primary);
                    ui.add_space(24.0);
                } else if f.files.len() >= f.max {
                    svg_icon(ui, "circle-check", CIRCLE_CHECK_SVG);
                    line(ui, "File upload limit reached", FontId::proportional(16.0), t.header_primary);
                    ui.add_space(8.0);
                    line(ui, "Remove some files to upload new ones.", FontId::proportional(12.0), t.text_muted);
                    ui.add_space(24.0);
                } else {
                    svg_icon(ui, "file-up", FILE_UP_SVG);
                    // "Drop files here or browse", "browse" opening the file dialog.
                    let font = FontId::proportional(16.0);
                    let lead = ui.painter().layout_no_wrap(format!("Drop {} here or ", if f.max == 1 { "file" } else { "files" }), font.clone(), t.text_muted);
                    let link = ui.painter().layout_no_wrap("browse".into(), font, t.text_link);
                    let (r, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
                    let x = r.center().x - (lead.size().x + link.size().x) / 2.0;
                    let link_rect = Rect::from_min_size(pos2(x + lead.size().x, r.top()), link.size());
                    let browse = ui.interact(link_rect, egui::Id::new(("bot_modal_browse", index)), if busy { Sense::hover() } else { Sense::click() });
                    if browse.hovered() && !busy {
                        ui.painter().hline(link_rect.x_range(), link_rect.bottom() - 1.0, Stroke::new(1.0_f32, t.text_link));
                    }
                    ui.painter().galley(pos2(x, r.top()), lead, t.text_muted);
                    ui.painter().galley(link_rect.min, link, t.text_link);
                    if browse.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        let mut dialog = rfd::FileDialog::new().set_title(if f.max == 1 { "Upload File" } else { "Upload Files" });
                        if !f.exts.is_empty() {
                            dialog = dialog.add_filter(f.types.as_deref().unwrap_or("Files"), &f.exts);
                        }
                        let picked = if f.max == 1 { dialog.pick_file().map(|p| vec![p]) } else { dialog.pick_files() };
                        f.add(picked.unwrap_or_default());
                    }
                    ui.add_space(8.0);
                    line(ui, &f.subtitle(), FontId::proportional(12.0), t.text_muted);
                    ui.add_space(24.0);
                }
                if !f.files.is_empty() {
                    // Two columns, 8 px apart, 12 px in from the box.
                    let col = (w - 24.0 - 8.0) / 2.0;
                    let rows = f.files.len().div_ceil(2);
                    let (area, _) = ui.allocate_exact_size(vec2(w, rows as f32 * 50.0 - 8.0 + 12.0), Sense::hover());
                    for (k, path) in f.files.iter().enumerate() {
                        let min = pos2(area.left() + 12.0 + (k % 2) as f32 * (col + 8.0), area.top() + (k / 2) as f32 * 50.0);
                        if file_chip(ui, t, Rect::from_min_size(min, vec2(col, 42.0)), egui::Id::new(("bot_modal_file", index, k)), path, false, busy) {
                            remove = Some(k);
                        }
                    }
                }
            });
    }
    if let Some(k) = remove {
        f.files.remove(k);
        f.error = None;
    }
    if let Some(e) = &f.error {
        ui.add_space(8.0);
        ui.label(RichText::new(e).size(14.0).color(t.danger));
    }
}

/// A picked file: its icon and name, with a remove button over its corner
/// while hovered. `large`: a one-file field's. True when removed.
fn file_chip(ui: &mut Ui, t: &Theme, r: Rect, id: egui::Id, path: &std::path::Path, large: bool, busy: bool) -> bool {
    ui.painter().rect(r, 8.0, t.bg_floating, Stroke::new(1.0_f32, t.border_subtle));
    let icon_size = if large { 32.0 } else { 24.0 };
    let icon_rect = Rect::from_min_size(pos2(r.left() + 9.0, r.center().y - icon_size / 2.0), vec2(icon_size, icon_size));
    ui.painter().text(icon_rect.center(), Align2::CENTER_CENTER, icon::FILE, icon_font(icon_size * 0.8), t.interactive_normal);
    let font = medium(if large { 16.0 } else { 12.0 });
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Unknown file".into());
    let x = icon_rect.right() + 12.0;
    let name = super::elide_text_emoji(ui, &name, &font, r.right() - 9.0 - x);
    super::paint_text_emoji(ui, &ui.painter_at(r), pos2(x, r.center().y), &name, font, t.header_primary);
    // Discord's mini popover: a trash button, 6 px out past the corner.
    let pop = Rect::from_min_size(pos2(r.right() - 22.0, r.top() - 6.0), vec2(28.0, 28.0));
    if busy || !ui.rect_contains_pointer(r.union(pop)) {
        return false;
    }
    let b = ui.interact(pop, id, Sense::click());
    ui.painter().rect(pop, 8.0, t.surface_high, Stroke::new(1.0_f32, t.border_subtle));
    if b.hovered() {
        ui.painter().rect_filled(pop.shrink(2.0), 6.0, t.bg_hover);
    }
    ui.painter().text(pop.center(), Align2::CENTER_CENTER, icon::DELETE, icon_font(16.0), if b.hovered() { t.danger } else { t.interactive_normal });
    b.on_hover_text(crate::i18n::tr("Remove")).on_hover_cursor(CursorIcon::PointingHand).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(v: Value) -> Field {
        let c: Component = serde_json::from_value(v).unwrap();
        text_field(&c, None, String::new(), None, true)
    }

    #[test]
    fn fields_without_required_are_optional() {
        // #49: Discord's client lets these be left empty.
        assert!(field_ready(&input(json!({ "type": 4, "custom_id": "url", "style": 1 }))));
        assert!(field_ready(&input(json!({ "type": 4, "custom_id": "url", "required": false }))));
        assert!(field_ready(&input(json!({ "type": 4, "custom_id": "a", "min_length": 5 }))));
        assert!(!field_ready(&input(json!({ "type": 4, "custom_id": "text", "required": true }))));
    }

    fn files(v: Value) -> FileField {
        let c: Component = serde_json::from_value(v.clone()).unwrap();
        FileField::new(&c, &v, String::new(), None, "20 MB".into())
    }

    #[test]
    fn file_fields_take_what_discord_takes() {
        let mut f = files(json!({ "type": 19, "custom_id": "f", "max_values": 2, "file_types": [".PDF", "image"] }));
        assert_eq!(f.types.as_deref(), Some("image or .PDF"));
        assert_eq!(f.subtitle(), "Upload up to 2 image or .PDF files under 20 MB.");
        f.add(vec!["notes.txt".into()]);
        assert!(f.files.is_empty() && f.error.is_some());
        f.add(vec!["a.pdf".into(), "b.PNG".into()]);
        assert_eq!(f.files.len(), 2);
        f.add(vec!["c.png".into()]);
        assert_eq!((f.files.len(), f.error.as_deref()), (2, Some("Too many uploads! You can upload up to 2 files.")));
        assert!(field_ready(&Field::Files(f)));
    }

    #[test]
    fn file_field_limits() {
        // Optional and empty is fine; fewer than `min_values` isn't.
        let mut f = files(json!({ "type": 19, "custom_id": "f", "min_values": 2, "max_values": 4 }));
        assert_eq!(f.subtitle(), "Upload 2\u{2013}4 files under 20 MB.");
        assert!(f.types.is_none() && field_ready(&Field::Files(files(json!({ "type": 19, "custom_id": "f", "min_values": 2, "max_values": 4 })))));
        f.add(vec!["a.bin".into()]);
        assert!(!field_ready(&Field::Files(f)));
        let one = files(json!({ "type": 19, "custom_id": "f", "required": true }));
        assert_eq!(one.subtitle(), "Upload a file under 20 MB.");
        assert!(!field_ready(&Field::Files(one)));
        let kinds = files(json!({ "type": 19, "custom_id": "f", "file_types": ["audio", "video", ".zip", ".7z"] }));
        assert_eq!(kinds.types.as_deref(), Some("video, audio, .7z, or .zip"));
    }
}
