//! The app that the browser tests in `browser_tests/` drive with real keys and clicks.
//!
//! It shows a page between two buttons. In every pass it reports its state to the tests as
//! `window.eguiWebviewTest`.
//!
//! ```sh
//! cd crates/egui_webview/browser_tests && npm ci && npx playwright test
//! ```

mod common;

use egui::vec2;
use egui_webview::{WebViewEvent, WebViewInstance, WebViewSource};

/// Two text fields and a button that posts `clicked`.
const PAGE: &str = r#"<input id="a" style="display: block; margin: 8px">
<input id="b" style="display: block; margin: 8px">
<button id="send" style="margin: 8px" onclick="window.ipc.postMessage('clicked')">Send</button>"#;

struct App {
    webview: WebViewInstance,

    /// The messages received from the page.
    messages: Vec<String>,

    /// The text that egui got as [`egui::Event::Text`].
    egui_text: String,
}

impl App {
    /// Sets `window.eguiWebviewTest` to the state that the tests read:
    ///
    /// * `eguiFocus`: the widget with egui's keyboard focus: `before`, `page`, `after`, or
    ///   `elsewhere`.
    /// * `messages`: [`Self::messages`].
    /// * `eguiText`: [`Self::egui_text`].
    #[cfg(target_arch = "wasm32")]
    fn report(&self, egui_focus: &str) -> Result<(), eframe::wasm_bindgen::JsValue> {
        use eframe::wasm_bindgen::JsValue;

        let Self {
            webview: _,
            messages,
            egui_text,
        } = self;
        let messages: js_sys::Array = messages.iter().map(JsValue::from).collect();
        let fields = [
            ("eguiFocus", JsValue::from(egui_focus)),
            ("messages", messages.into()),
            ("eguiText", JsValue::from(egui_text.as_str())),
        ];
        let state = js_sys::Object::new();
        for (name, value) in fields {
            js_sys::Reflect::set(&state, &name.into(), &value)?;
        }
        let window = web_sys::window().ok_or("No window")?;
        js_sys::Reflect::set(&window, &"eguiWebviewTest".into(), &state)?;
        Ok(())
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let (before, page, after) = egui::CentralPanel::default()
            .show(ui, |ui| {
                let before = ui.button("Before");
                let page = self.webview.ui(ui, vec2(300.0, 150.0));
                let after = ui.button("After");
                (before, page, after)
            })
            .inner;

        for event in page.events {
            #[cfg(target_arch = "wasm32")]
            if let WebViewEvent::PortMessage { port, message } = &event {
                self.webview.post_on_port(*port, message);
            }
            if let WebViewEvent::Message(message) = event {
                self.messages.push(message);
            }
        }
        ui.input(|input| {
            for event in &input.events {
                if let egui::Event::Text(text) = event {
                    self.egui_text.push_str(text);
                }
            }
        });

        let egui_focus = match ui.memory(|memory| memory.focused()) {
            Some(id) if id == before.id => "before",
            Some(id) if id == page.response.id => "page",
            Some(id) if id == after.id => "after",
            _ => "elsewhere",
        };
        cfg_select! {
            target_arch = "wasm32" => {
                if let Err(err) = self.report(egui_focus) {
                    log::error!("Failed to report the state to the tests: {err:?}");
                }
            }
            _ => {
                ui.label(format!("egui focus: {egui_focus}"));
            }
        }
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        self.webview
            .place(ctx, &output.platform_output.embedded_views);
    }
}

fn main() -> eframe::Result {
    common::run(
        "egui_webview browser_test",
        Box::new(|cc| {
            let webview = WebViewInstance::new(
                &cc.egui_ctx,
                egui::Id::unique("page"),
                &WebViewSource::Html(PAGE.to_owned()),
                cc.embedded_views(),
            )?;
            Ok(Box::new(App {
                webview,
                messages: Vec::new(),
                egui_text: String::new(),
            }))
        }),
    )
}
