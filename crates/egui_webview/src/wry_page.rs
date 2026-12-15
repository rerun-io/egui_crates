//! A wry webview and the events it reports, shared by the backends built on wry.

mod error;
mod ipc;

pub use error::WryError;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use egui::Context;
use raw_window_handle::HasWindowHandle;

use crate::{CommandKind, Error, JavaScript, Url, WebViewEvent, WebViewSource, reported_url};

/// Reports a [`WebViewEvent`] of the page, and wakes egui to pick it up.
pub type SendEvent = Rc<dyn Fn(WebViewEvent)>;

/// A wry webview, together with the [`WebViewEvent`]s it reported since the last
/// [`Self::take_events`].
///
/// The backend that owns it adds the placement and focus handling around it.
pub struct WryPage {
    _ipc: ipc::Ipc,

    /// The wry webview that shows the page.
    pub webview: wry::WebView,

    /// The events reported since the last [`Self::take_events`].
    events: Rc<RefCell<Vec<WebViewEvent>>>,

    /// Adds to [`Self::take_events`]. Give it to code that learns of events outside of wry.
    pub send_event: SendEvent,

    /// The page zoom last set with [`Self::set_zoom`].
    zoom: Cell<f32>,
}

impl std::fmt::Debug for WryPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WryPage")
            .field("events", &self.events)
            .field("zoom", &self.zoom)
            .finish_non_exhaustive()
    }
}

impl WryPage {
    /// Creates a webview that loads `source`, as a child of `parent`.
    ///
    /// On Windows, the webview starts hidden, since it is a child window that would otherwise
    /// show at its default bounds until the first placement.
    ///
    /// # Errors
    /// If `source` is a URL that the platform's webview can't parse, or if wry fails to create
    /// the webview.
    pub fn new(
        ctx: &Context,
        source: &WebViewSource,
        parent: &impl HasWindowHandle,
    ) -> Result<Self, Error> {
        profiling::function_scope!();
        let events = Rc::new(RefCell::new(Vec::new()));
        let send_event: SendEvent = Rc::new({
            let (ctx, events) = (ctx.clone(), Rc::clone(&events));
            move |event| {
                events.borrow_mut().push(event);
                ctx.request_repaint();
            }
        });
        let on_message: ipc::OnMessage = Rc::new({
            let send_event = Rc::clone(&send_event);
            move |text| send_event(WebViewEvent::Message(text))
        });
        let builder = wry::WebViewBuilder::new()
            // Otherwise wry activates the app (macOS) or focuses the page (Windows) when it
            // creates the webview.
            .with_focused(false)
            .with_visible(cfg!(not(target_os = "windows")))
            .with_on_page_load_handler({
                let send_event = Rc::clone(&send_event);
                move |event, url| {
                    let Some(url) = reported_url(&url) else {
                        return;
                    };
                    match event {
                        wry::PageLoadEvent::Started => send_event(WebViewEvent::Loading { url }),
                        // On Windows, wry also reports a failed load as finished. The backend
                        // tells them apart, and sends the event.
                        wry::PageLoadEvent::Finished if cfg!(target_os = "windows") => {}
                        wry::PageLoadEvent::Finished => send_event(WebViewEvent::Loaded { url }),
                    }
                }
            });
        // On Windows, wry doesn't tell whether a user action asked for the new window, so the
        // backend reports the new windows itself. Without a handler, wry opens none there.
        let builder = if cfg!(target_os = "windows") {
            builder
        } else {
            builder.with_new_window_req_handler({
                let send_event = Rc::clone(&send_event);
                move |url, _features| {
                    if let Some(url) = new_window_url(&url) {
                        // The macOS backend makes `WebKit` block the requests that no user
                        // action asked for.
                        send_event(WebViewEvent::NewWindowRequested {
                            url,
                            user_gesture: true,
                        });
                    }
                    wry::NewWindowResponse::Deny
                }
            })
        };
        let webview = {
            profiling::scope!("build_as_child");
            ipc::prepare(builder, &on_message)
                .build_as_child(parent)
                .map_err(WryError::from_build)?
        };
        let ipc = ipc::Ipc::new(&webview, on_message);
        let page = Self {
            _ipc: ipc,
            webview,
            events,
            send_event,
            zoom: Cell::new(1.0),
        };
        page.load(source)?;
        Ok(page)
    }

    /// Loads `source` in place of the current page.
    ///
    /// # Errors
    /// If `source` is a URL that the platform's webview can't parse, or if wry fails to load it.
    pub fn load(&self, source: &WebViewSource) -> Result<(), Error> {
        profiling::function_scope!();
        check_url(source)?;
        match source {
            // `load_html` makes a history entry that `WebKit` can't go back to.
            WebViewSource::Html(html) => {
                self.webview.load_url(&crate::backend::html_data_url(html))
            }
            WebViewSource::Url(url) => self.webview.load_url(url.as_str()),
        }
        .map_err(|err| WryError::from(err).into())
    }

    /// Runs `script` in the page, without waiting for its result.
    ///
    /// # Errors
    /// If wry fails to give the script to the page.
    pub fn evaluate_script(&self, script: &JavaScript) -> Result<(), Error> {
        profiling::function_scope!();
        let JavaScript(script) = script;
        self.webview
            .evaluate_script(script)
            .map_err(|err| WryError::from(err).into())
    }

    /// Zooms the page by `zoom`, so that it scales together with egui's
    /// [`Context::zoom_factor`].
    pub fn set_zoom(&self, zoom: f32) {
        if self.zoom.get() != zoom {
            self.zoom.set(zoom);
            self.report_wry(CommandKind::Internal, self.webview.zoom(zoom.into()));
        }
    }

    /// Reloads the current page.
    pub fn reload(&self) {
        self.report_wry(CommandKind::Reload, self.webview.reload());
    }

    /// Goes back one entry in the page's history.
    pub fn back(&self) {
        self.report_wry(CommandKind::Back, self.webview.go_back());
    }

    /// Goes forward one entry in the page's history.
    pub fn forward(&self) {
        self.report_wry(CommandKind::Forward, self.webview.go_forward());
    }

    /// Whether the page's history has an entry to go back to. `true` if wry can't tell.
    pub fn can_go_back(&self) -> bool {
        self.webview.can_go_back().unwrap_or(true)
    }

    /// Whether the page's history has an entry to go forward to. `true` if wry can't tell.
    pub fn can_go_forward(&self) -> bool {
        self.webview.can_go_forward().unwrap_or(true)
    }

    /// Reports the error of a call to the page, if any, as a [`WebViewEvent::CommandFailed`].
    pub fn report(&self, command: CommandKind, result: Result<(), Error>) {
        if let Err(error) = result {
            (self.send_event)(WebViewEvent::CommandFailed { command, error });
        }
    }

    /// Reports the error of a call to wry, if any, as a [`WebViewEvent::CommandFailed`].
    fn report_wry(&self, command: CommandKind, result: wry::Result<()>) {
        self.report(command, result.map_err(|err| WryError::from(err).into()));
    }

    /// Returns the events that the page reported since the last call.
    pub fn take_events(&self) -> Vec<WebViewEvent> {
        self.events.take()
    }
}

/// Parses the URL of a new window that the page asks for.
pub fn new_window_url(url: &str) -> Option<Url> {
    // `window.open()` without a URL asks for an empty page.
    reported_url(if url.is_empty() { "about:blank" } else { url })
}

/// Returns an error for a URL that the platform's webview can't parse.
///
/// On macOS, wry panics on a URL that `NSURL` can't parse. `NSURL` and the `url` crate follow
/// different standards, so a parsed [`crate::Url`] isn't enough. Elsewhere this always succeeds.
#[cfg_attr(not(target_os = "macos"), expect(clippy::unnecessary_wraps))]
fn check_url(source: &WebViewSource) -> Result<(), Error> {
    cfg_select! {
        target_os = "macos" => {
            use objc2_foundation::{NSString, NSURL};

            if let WebViewSource::Url(url) = source
                && NSURL::URLWithString(&NSString::from_str(url.as_str())).is_none()
            {
                return Err(WryError::InvalidUrl { url: url.clone() }.into());
            }
            Ok(())
        }
        _ => {
            _ = source;
            Ok(())
        }
    }
}
