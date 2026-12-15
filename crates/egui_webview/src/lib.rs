//! Web pages as [egui](https://www.egui.rs/) widgets.
//!
//! ## Example
//! Create the page once, show it in `ui`, and place it in `output_hook`:
//!
//! ```no_run
//! use egui_webview::{WebViewInstance, WebViewSource};
//!
//! struct MyApp {
//!     webview: WebViewInstance,
//! }
//!
//! impl eframe::App for MyApp {
//!     fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
//!         egui::CentralPanel::default().show(ui, |ui| {
//!             self.webview.ui(ui, ui.available_size());
//!         });
//!     }
//!
//!     fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
//!         self.webview.place(ctx, &output.platform_output.embedded_views);
//!     }
//! }
//!
//! fn main() -> eframe::Result {
//!     let _runtime = egui_webview::Runtime::new(); // Must come first, see `Runtime`.
//!
//!     eframe::run_native(
//!         "My app",
//!         eframe::NativeOptions::default(),
//!         Box::new(|cc| {
//!             let source = WebViewSource::Url("https://www.egui.rs".parse()?);
//!             let webview = WebViewInstance::new(
//!                 &cc.egui_ctx,
//!                 egui::Id::unique("page"),
//!                 &source,
//!                 cc.embedded_views(),
//!             )?;
//!             Ok(Box::new(MyApp { webview }))
//!         }),
//!     )
//! }
//! ```
//!
//! ## How it works
//!
//! The app creates a [`WebViewInstance`] once, keeps it, calls [`WebViewInstance::ui`] in every
//! pass in which the page should be shown, and [`WebViewInstance::place`] from
//! [`eframe::App::output_hook`].
//!
//! A [`WebViewInstance`] shows its page through a [`Backend`], in one of two ways:
//!
//! - Off-screen rendering (CEF, with the `cef` feature): the page renders into a texture that
//!   egui paints like any other image, and the widget forwards egui's input to the page.
//! - An embedded view (`WKWebView` on macOS and `WebView2` on Windows with the `system-webview`
//!   feature, an `<iframe>` on the web): the page lies below egui's surface. Its rect is an
//!   [`egui::EmbeddedView`], which clears the rect to transparent so the page shows through.
//!   After every pass of the root viewport, [`WebViewInstance::place`] moves the page to where
//!   egui put that rect, which egui reports as an [`egui::EmbeddedViewOutput`]. egui layers
//!   above the page (windows, popups, …) paint over it, and the output tells the backend where
//!   egui takes the pointer input.
//!
//! Tab and Shift-Tab move the keyboard focus between egui widgets and the page's elements; see
//! [`WebViewInstance::ui`].
//!
//! A [`WebViewInstance`] isn't `Send`. If the code that shows the page can't keep one, use
//! [`WebView`]. It shows a page with one call, and the pages live in a [`WebViews`] that the app
//! owns.
//!
//! With the CEF, macOS, and Windows backends, a page that asks for a new window opens nothing,
//! and the app gets a [`WebViewEvent::NewWindowRequested`] instead.
//!
//! Create a [`Runtime`] first in `main`, and keep it until `eframe::run_native` has returned.
//!
//! ## CEF
//!
//! - Process-wide options, such as a persistent profile directory, go in `CefInitOptions`, passed
//!   to `Runtime::with_cef_options`. By default, nothing persists.
//! - CEF is loaded when the first webview needs it. The app starts without CEF's files, which
//!   are over 1 GiB. `cef_status` says whether they are on the machine, and
//!   `CefInitOptions::cef_dir` says where they go. With a `cef-download` feature,
//!   `cef_install` downloads them there. Ask the user first.
//! - CEF's helper processes run without Chromium's sandbox, unless `CefInitOptions::sandbox` is
//!   `true`, which needs the `cef-sandbox` feature. Without the sandbox, only show pages you
//!   trust.
//! - On Linux and Windows, CEF runs its message loop on a thread of its own. On macOS it runs in
//!   egui's passes, so egui repaints at least every 100 ms there while a CEF webview exists.
//!
//! ## Feature flags
#![doc = document_features::document_features!()]

use std::sync::Arc;

mod backend;
#[cfg(cef_backend)]
mod chromium;
mod code;
mod error_page;
mod instance;
#[cfg(all(wry_backend, target_os = "macos"))]
mod macos;
mod mailbox;
mod page_error;
mod page_status;
mod runtime;
mod style;
mod trust;
#[cfg(target_arch = "wasm32")]
mod web;
mod web_error;
mod webviews;
#[cfg(all(wry_backend, target_os = "windows"))]
mod win32;
#[cfg(wry_backend)]
mod wry_page;

pub use backend::{Backend, EmbeddedWidget, PageWidget};
#[cfg(cef_backend)]
pub use chromium::{
    CefError, CefInitOptions, CefInstallError, CefInstallStatus, CefLogSeverity, CefOptions,
    CefProcess, run_subprocess as run_cef_subprocess, status as cef_status,
};
#[cfg(cef_download)]
pub use chromium::{download_size as cef_download_size, install as cef_install};
pub use code::{Css, JavaScript};
pub use instance::{WebBackend, WebViewInstance, WebViewResponse};
pub use page_error::{PageCrashError, PageCrashKind, PageLoadError, PageLoadErrorKind};
pub use page_status::PageStatus;
pub use runtime::Runtime;
pub use style::PageStyle;
pub use trust::PageTrust;
pub use web_error::WebError;
#[cfg(cef_backend)]
pub use webviews::cef_install_ui;
pub use webviews::{WebView, WebViews};
#[cfg(wry_backend)]
pub use wry_page::WryError;

/// What only one platform needs.
pub mod platform {
    /// What an app needs for the `WebView2` backend on Windows.
    #[cfg(all(wry_backend, target_os = "windows"))]
    pub mod win32 {
        pub use crate::win32::apply_wgpu_configuration;
    }
}

pub use url::{self, Url};

/// Whether this build has a backend that can show pages.
///
/// That is the `<iframe>` backend on the web, the `WKWebView` backend on macOS and the
/// `WebView2` backend on Windows with the `system-webview` feature, and CEF on Linux, macOS, and
/// Windows with the `cef` feature.
/// Without a backend, [`WebViewInstance::new`] returns an error.
pub const fn is_supported() -> bool {
    cfg!(any(cef_backend, platform_backend))
}

/// How to add the backend that [`Error::Unsupported`] lacks, if a feature of this crate can.
const MISSING_BACKEND_HINT: &str = cfg_select! {
    feature = "cef" => { "" }
    all(any(target_os = "macos", target_os = "windows"), not(feature = "system-webview")) => {
        ". Enable its `system-webview` or `cef` feature"
    }
    any(target_os = "linux", target_os = "macos", target_os = "windows") => {
        ". Enable its `cef` feature"
    }
    _ => { "" }
};

/// What should the webview load?
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebViewSource {
    /// An HTML document, given as its source text.
    Html(String),

    /// The URL of a page.
    Url(Url),
}

impl WebViewSource {
    /// Returns the HTML source if this is [`Self::Html`].
    pub fn html(&self) -> Option<&str> {
        match self {
            Self::Html(html) => Some(html),
            Self::Url(_) => None,
        }
    }
}

impl From<Url> for WebViewSource {
    fn from(url: Url) -> Self {
        Self::Url(url)
    }
}

/// Events returned by the webview.
#[derive(Clone, Debug)]
pub enum WebViewEvent {
    /// A page started loading.
    Loading {
        /// The URL of the page. For a page given as [`WebViewSource::Html`], this is
        /// `about:srcdoc` on the web, and a `data:` URL elsewhere.
        url: Url,
    },

    /// A page finished loading.
    Loaded {
        /// The URL of the page, as in [`Self::Loading`].
        url: Url,
    },

    /// A page failed to load, for example because its server can't be reached.
    ///
    /// No [`Self::Loaded`] follows. A page that the server answers with an HTTP error status,
    /// such as 404, still counts as loaded.
    ///
    /// The webview shows an error page in the page's place, with a button that loads the URL
    /// again. See [`WebViewInstance::set_error_page_on_failure`].
    ///
    /// Only the CEF, macOS, and Windows backends send this. On the web, the browser doesn't tell
    /// the app whether an `<iframe>` loaded its page, so a failed load is reported as
    /// [`Self::Loaded`]. That includes a page that refuses to be shown in an `<iframe>`.
    LoadFailed {
        /// The URL that failed to load.
        url: Url,

        /// Why it failed.
        error: PageLoadError,
    },

    /// The process that runs the page ended, for example because it crashed or ran out of
    /// memory.
    ///
    /// The page is gone until something loads a page again, such as
    /// [`WebViewInstance::reload`]. The webview shows an error page in the page's place, with
    /// a button that reloads it. See [`WebViewInstance::set_error_page_on_failure`].
    ///
    /// The web backend doesn't send this.
    Crashed {
        /// Why the process ended.
        error: PageCrashError,
    },

    /// The page asked for a new window, with `window.open` or a link with `target="_blank"`.
    ///
    /// The webview opens no window and doesn't navigate. The app decides what to do, for example
    /// load the URL with [`WebViewInstance::load_url`] or open it in the system browser.
    ///
    /// Only the CEF, macOS, and Windows backends send this. On the web, the browser handles new
    /// windows itself.
    NewWindowRequested {
        /// The URL that the page wants to open.
        url: Url,

        /// Whether the page asked in response to a user action, such as a click. A page that
        /// asks without one is often showing an unwanted popup.
        ///
        /// Always `true` on macOS, where `WebKit` blocks the requests without a user action.
        user_gesture: bool,
    },

    /// A string that the page sent with `window.ipc.postMessage(text)`.
    ///
    /// On the web, a page loaded from a URL has no `window.ipc`. It sends messages with
    /// `window.parent.postMessage(text, "*")` instead, and only string messages are reported.
    Message(String),

    /// Something that the page was asked to do failed, such as [`WebViewInstance::back`] on the
    /// web for a cross-origin page.
    ///
    /// The calls that ask the page to do something report their failures here, and return
    /// nothing: the methods of [`WebViewInstance`] and the commands of [`WebView`]. So does the
    /// button of the error page. A load that the engine starts, but that fails later, is a
    /// [`Self::LoadFailed`] instead.
    CommandFailed {
        /// What the page was asked to do.
        command: CommandKind,

        /// Why it failed.
        error: Error,
    },
}

/// What the page was asked to do. See [`WebViewEvent::CommandFailed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandKind {
    /// [`WebViewInstance::back`], or [`WebView::back`].
    Back,

    /// [`WebViewInstance::evaluate_script`], or [`WebView::evaluate_script`].
    EvaluateScript,

    /// [`WebViewInstance::forward`], or [`WebView::forward`].
    Forward,

    /// [`WebViewInstance::load`], [`WebView::load`], a new source of a [`WebView`], or the
    /// "Try again" button of the error page.
    Load,

    /// [`WebViewInstance::reload`], [`WebView::reload`], or the "Reload" button of the error
    /// page.
    Reload,

    /// [`WebViewInstance::set_trust`], or a new trust of a [`WebView`].
    SetTrust,

    /// Work that the webview does by itself, such as placing the page, moving the focus, or
    /// giving the page egui's style, theme, or zoom.
    Internal,
}

/// Parses a URL that a backend's engine reported for a [`WebViewEvent`].
///
/// Engines report valid URLs, so this only logs a warning for one that doesn't parse.
#[cfg(any(cef_backend, platform_backend))]
pub(crate) fn reported_url(url: &str) -> Option<Url> {
    Url::parse(url)
        .inspect_err(|err| {
            log::warn!("egui_webview: the engine reported an invalid URL {url:?}: {err}");
        })
        .ok()
}

/// An error from creating or using a [`WebViewInstance`].
///
/// It is cheap to clone.
#[derive(Clone, Debug, thiserror::Error)]
pub enum Error {
    /// No [`Runtime`] is running on this thread. Never happens on the web.
    #[error(
        "No running egui_webview::Runtime. Create one with `egui_webview::Runtime::new()` first \
         in `main`, and keep it until `eframe::run_native` returns"
    )]
    NoRuntime,

    /// This build lacks the backend that the page needs.
    ///
    /// On Linux, the backend is CEF, which needs the `cef` feature. See [`is_supported`]. On
    /// macOS and Windows, this happens when the build has neither the `system-webview` nor the
    /// `cef` feature, or when the `EGUI_WEBVIEW_BACKEND` environment variable asks for CEF in a
    /// build without the `cef` feature.
    #[error(
        "This build of `egui_webview` lacks the backend that the page needs{MISSING_BACKEND_HINT}"
    )]
    Unsupported,

    /// CEF's files aren't on this machine. See `CefInitOptions::cef_dir` for where they go,
    /// and `cef_status`.
    ///
    /// Only the CEF backend returns this.
    #[error(
        "CEF (Chromium) isn't installed. Install it with `egui_webview::cef_install`, or put \
         it where `CefInitOptions::cef_dir` says. Searched: {searched:?}"
    )]
    CefNotInstalled {
        /// The folders that were searched for CEF's files, in that order.
        searched: Vec<std::path::PathBuf>,
    },

    /// The window of [`eframe::EmbeddedViews`] is not one that the backend can show a page in.
    #[error("egui_webview can't show a page in this window: {0}")]
    UnsupportedWindow(&'static str),

    /// The backend reported an error. For the CEF backend, it is a `CefError`, for the
    /// `WKWebView` backend on macOS and the `WebView2` backend on Windows a `WryError`, and on
    /// the web a [`WebError`].
    #[error(transparent)]
    Backend(Arc<dyn std::error::Error + Send + Sync>),

    /// On the web, only a page with [`PageTrust::Full`] can be loaded from a URL that is
    /// neither `http` nor `https`.
    #[error("Only http and https URLs can be loaded: {url}")]
    UnsupportedScheme {
        /// The URL that wasn't loaded.
        url: Url,
    },
}

impl Error {
    /// Wraps `err` in [`Self::Backend`].
    pub fn backend(err: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Backend(Arc::new(err))
    }
}
