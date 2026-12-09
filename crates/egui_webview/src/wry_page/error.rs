//! Why a backend built on wry can't show a page.

/// An error from a backend built on [wry](https://github.com/tauri-apps/wry), such as the
/// `WKWebView` backend on macOS.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WryError {
    /// A webview was created on another thread than the main thread.
    #[error("egui_webview: create webviews on the main thread")]
    NotMainThread,

    /// The window handle of [`eframe::EmbeddedViews`] can't be read.
    #[error("egui_webview: can't get the window handle: {0}")]
    WindowHandle(#[from] raw_window_handle::HandleError),

    /// egui doesn't render with Metal, so the page would cover egui instead of lying below it.
    #[error(
        "egui_webview: egui doesn't render with Metal, so the page would cover egui. Use \
         eframe's wgpu renderer: set `NativeOptions::renderer` to `eframe::Renderer::Wgpu`"
    )]
    NotMetal,

    /// The webview can't parse the URL, though the `url` crate can.
    #[error("egui_webview: WebKit can't parse the URL {url}")]
    InvalidUrl {
        /// The URL that wasn't loaded.
        url: crate::Url,
    },

    /// wry reported an error.
    #[error("egui_webview: wry failed: {0}")]
    Wry(#[from] wry::Error),
}

impl From<WryError> for crate::Error {
    fn from(err: WryError) -> Self {
        Self::backend(err)
    }
}
