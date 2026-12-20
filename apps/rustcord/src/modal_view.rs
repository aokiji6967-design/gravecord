//! Bot modal/form rendered in an in-app webview (WebKitGTK/wry), so Discord-
//! style forms look and behave like the web client. The webview is a child of
//! the main window (not a separate OS window). It posts `submit:<json>` or
//! `cancel` over IPC.

use eframe::egui;
use std::sync::mpsc::{channel, Receiver};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::raw_window_handle::HasWindowHandle;
use wry::{WebView, WebViewBuilder};

pub struct ModalView {
    view: WebView,
    events: Receiver<String>,
}

fn bounds(rect: egui::Rect, pixels_per_point: f32) -> wry::Rect {
    wry::Rect {
        position: PhysicalPosition::new((rect.left() * pixels_per_point) as i32, (rect.top() * pixels_per_point) as i32).into(),
        size: PhysicalSize::new((rect.width() * pixels_per_point).max(1.0) as u32, (rect.height() * pixels_per_point).max(1.0) as u32).into(),
    }
}

impl ModalView {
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

    pub fn poll(&self) -> Option<String> {
        self.events.try_recv().ok()
    }
}
