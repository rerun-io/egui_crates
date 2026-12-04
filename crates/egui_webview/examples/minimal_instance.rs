//! The smallest app that shows a page with a [`WebViewInstance`].
//!
//! The app creates the page once and keeps it. It shows the page in [`eframe::App::ui`] and
//! places it in [`eframe::App::output_hook`].
//!
//! With CEF, the app starts without it. Until CEF is installed, the app shows
//! `egui_webview::cef_install_ui` in the page's place, and creates the page once CEF is there.
//!
//! Native:
//!
//! ```sh
//! cargo run -p egui_webview --features cef-download --example minimal_instance
//! ```
//!
//! Web:
//!
//! ```sh
//! cd crates/egui_webview && trunk serve --example minimal_instance
//! ```

mod common;

use egui_webview::{Error, WebViewEvent, WebViewInstance, WebViewSource};

struct App {
    /// What the page shows. Only CEF creates the page later, once it is installed.
    #[cfg_attr(not(feature = "cef"), expect(dead_code))]
    source: WebViewSource,

    /// The page. `None` until CEF is installed.
    webview: Option<WebViewInstance>,

    /// Why the page couldn't be created, if CEF is there and it still failed.
    error: Option<Error>,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(webview) = &mut self.webview {
                let response = webview.ui(ui, ui.available_size());
                for event in response.events {
                    match event {
                        WebViewEvent::LoadFailed { url, error } => {
                            log::error!("Failed to load {url}: {error}");
                        }
                        WebViewEvent::Crashed { reason } => {
                            log::error!("The page crashed: {reason}");
                        }
                        _ => {}
                    }
                }
            } else if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
            } else {
                #[cfg(feature = "cef")]
                ui.vertical_centered(egui_webview::cef_install_ui);
            }
        });
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        if let Some(webview) = &mut self.webview {
            webview.place(ctx, &output.platform_output.embedded_views);
        } else {
            #[cfg(feature = "cef")]
            if self.error.is_none() && egui_webview::cef_status().is_installed() {
                // The install just finished.
                match WebViewInstance::new_cef(ctx, egui::Id::unique("page"), &self.source) {
                    Ok(webview) => self.webview = Some(webview),
                    Err(err) => self.error = Some(err),
                }
                ctx.request_repaint();
            }
        }
    }
}

fn main() -> eframe::Result {
    common::run(
        "egui_webview minimal_instance",
        Box::new(|cc| {
            let source = WebViewSource::Url("https://www.egui.rs".parse()?);
            let webview = match WebViewInstance::new(
                &cc.egui_ctx,
                egui::Id::unique("page"),
                &source,
                cc.embedded_views(),
            ) {
                Ok(webview) => Some(webview),
                Err(Error::CefNotInstalled { .. }) => None,
                Err(err) => return Err(err.into()),
            };
            Ok(Box::new(App {
                source,
                webview,
                error: None,
            }))
        }),
    )
}
