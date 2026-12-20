//! Slash command picker rendered in an in-app webview (WebKitGTK/wry), so the
//! command list looks and behaves like Discord's real picker. The webview is a
//! child of the main window. It posts `pick:<json>`, `filter:<app>`,
//! `dismiss` over IPC.

use eframe::egui;
use std::sync::mpsc::{channel, Receiver};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::raw_window_handle::HasWindowHandle;
use wry::{WebView, WebViewBuilder};

pub struct SlashView {
    view: WebView,
    events: Receiver<String>,
}

fn bounds(rect: egui::Rect, pixels_per_point: f32) -> wry::Rect {
    wry::Rect {
        position: PhysicalPosition::new((rect.left() * pixels_per_point) as i32, (rect.top() * pixels_per_point) as i32).into(),
        size: PhysicalSize::new((rect.width() * pixels_per_point).max(1.0) as u32, (rect.height() * pixels_per_point).max(1.0) as u32).into(),
    }
}

impl SlashView {
    pub fn open(parent: &impl HasWindowHandle, ctx: &egui::Context, rect: egui::Rect, pixels_per_point: f32, html: String) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        crate::linux::web_pages_available()?;
        let (tx, events) = channel::<String>();
        let ipc_ctx = ctx.clone();
        let view = WebViewBuilder::new()
            .with_html(html)
            .with_incognito(true)
            .with_devtools(false)
            .with_transparent(true)
            .with_background_color((0, 0, 0, 0))
            .with_bounds(bounds(rect, pixels_per_point))
            .with_ipc_handler(move |msg| {
                let _ = tx.send(msg.body().to_string());
                ipc_ctx.request_repaint();
            })
            .build_as_child(parent)
            .map_err(|e| e.to_string())?;
        let _ = view.set_visible(true);
        Ok(Self { view, events })
    }

    pub fn set_bounds(&self, rect: egui::Rect, pixels_per_point: f32) {
        let _ = self.view.set_bounds(bounds(rect, pixels_per_point));
    }

    pub fn set_visible(&self, visible: bool) {
        let _ = self.view.set_visible(visible);
    }

    pub fn eval(&self, js: &str) {
        let _ = self.view.evaluate_script(js);
    }

    pub fn poll(&self) -> Option<String> {
        self.events.try_recv().ok()
    }
}

/// Discord-styled slash command picker HTML. Each row carries its index in
/// `data-i`, and picking posts `pick:<index>` back over IPC.
pub fn picker_html(rows: &[(String, String, String, String)], apps: &[(String, Option<String>)], filter: Option<&str>, loading: bool, error: Option<&str>) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;");
    let mut rail = String::new();
    for (app, icon) in apps {
        let active = filter == Some(app.as_str());
        let img = match icon {
            Some(u) => format!("<img src='{}' />", esc(u)),
            None => format!("<span class='letter'>{}</span>", esc(app).chars().next().map(|c| c.to_string()).unwrap_or_default()),
        };
        rail.push_str(&format!("<div class='app{}' title='{name}' data-app=\"{name}\">{img}</div>", if active { " active" } else { "" }, name = esc(app), img = img));
    }
    let mut list = String::new();
    let mut last_app = String::new();
    for (i, (app, label, desc, icon)) in rows.iter().enumerate() {
        if *app != last_app {
            last_app = app.clone();
            list.push_str(&format!("<div class='group'>{}</div>", esc(app)));
        }
        let ic = match icon {
            Some(u) if !u.is_empty() => format!("<img src='{}' />", esc(u)),
            _ => "<span class='letter'>/<span>".to_string(),
        };
        list.push_str(&format!(
            "<div class='row' data-i='{i}'><span class='ic'>{ic}</span><span class='txt'><span class='name'>{label}</span><span class='desc'>{desc}</span></span></div>",
            i = i, ic = ic, label = esc(label), desc = esc(desc)
        ));
    }
    if rows.is_empty() {
        let msg = if loading { "Loading commands…".to_string() } else if let Some(e) = error { format!("Couldn't load commands: {}", esc(e)) } else { "No commands match that".to_string() };
        list.push_str(&format!("<div class='empty'>{msg}</div>"));
    }
    format!(r##"<!doctype html>
<html><head><meta charset="utf-8"><meta name="color-scheme" content="dark">
<style>
  :root {{ --bg:#2b2d31; --text:#dbdee1; --muted:#b5bac1; --header:#f2f3f5; --hover:#35373c; --rail:#1e1f22; --brand:#5865f2; }}
  * {{ box-sizing:border-box; }}
  html,body {{ margin:0; padding:0; background:transparent; color:var(--text); font:14px/1.3 gg sans, Noto Sans, Helvetica Neue, Arial, sans-serif; overflow:hidden; }}
  .box {{ display:flex; height:100vh; background:var(--bg); border-radius:8px; overflow:hidden; box-shadow:0 0 0 1px rgba(0,0,0,.25); }}
  .rail {{ width:52px; flex:0 0 52px; background:var(--rail); padding:8px 0; overflow-y:auto; }}
  .app {{ width:36px; height:36px; margin:2px auto; border-radius:8px; display:flex; align-items:center; justify-content:center; cursor:pointer; opacity:.7; }}
  .app:hover {{ background:rgba(255,255,255,.08); opacity:1; }}
  .app.active {{ background:rgba(255,255,255,.14); opacity:1; }}
  .app img {{ width:24px; height:24px; border-radius:6px; }}
  .app .letter {{ font-weight:700; font-size:15px; }}
  .list {{ flex:1; overflow-y:auto; padding:8px; }}
  .group {{ padding:8px 8px 4px; font-size:12px; font-weight:700; color:var(--muted); text-transform:uppercase; letter-spacing:.02em; }}
  .row {{ display:flex; gap:10px; align-items:center; padding:7px 8px; border-radius:6px; cursor:pointer; }}
  .row:hover, .row.sel {{ background:var(--hover); }}
  .ic {{ width:24px; height:24px; flex:0 0 24px; display:flex; align-items:center; justify-content:center; border-radius:6px; background:rgba(255,255,255,.08); overflow:hidden; }}
  .ic img {{ width:24px; height:24px; border-radius:6px; }}
  .ic .letter {{ font-weight:700; font-size:13px; }}
  .txt {{ display:flex; flex-direction:column; min-width:0; }}
  .name {{ color:var(--header); font-weight:600; white-space:nowrap; overflow:hidden; text-overflow:ellipsis; }}
  .desc {{ color:var(--muted); font-size:12.5px; white-space:nowrap; overflow:hidden; text-overflow:ellipsis; }}
  .empty {{ padding:20px; color:var(--muted); }}
</style></head>
<body>
  <div class="box">
    <div class="rail">{rail}</div>
    <div class="list" id="list">{list}</div>
  </div>
<script>
function send(m){{ window.ipc.postMessage(m); }}
document.querySelectorAll('.row').forEach(function(r){{ r.addEventListener('click', function(){{ send('pick:' + r.dataset.i); }}); }});
document.querySelectorAll('.app').forEach(function(a){{ a.addEventListener('click', function(){{ send('filter:' + a.dataset.app); }}); }});
document.addEventListener('keydown', function(e){{ if (e.key === 'Escape') send('dismiss'); }});
document.addEventListener('wheel', function(e){{ document.getElementById('list').scrollBy({{top: e.deltaY}}); }});
var sel = 0;
var rows = Array.prototype.slice.call(document.querySelectorAll('.row'));
function paint(){{ rows.forEach(function(r, i){{ r.classList.toggle('sel', i === sel); }}); if (rows[sel]) rows[sel].scrollIntoView({{block:'nearest'}}); }}
function move(d){{ if (!rows.length) return; sel = (sel + d + rows.length) % rows.length; paint(); }}
function pick(){{ if (rows[sel]) send('pick:' + rows[sel].dataset.i); }}
window.addEventListener('keydown', function(e){{
  if (e.key === 'ArrowDown') {{ move(1); e.preventDefault(); }}
  else if (e.key === 'ArrowUp') {{ move(-1); e.preventDefault(); }}
  else if (e.key === 'Enter' || e.key === 'Tab') {{ pick(); e.preventDefault(); }}
}});
paint();
</script>
</body></html>"##, rail=rail, list=list)
}
