//! Why a backend built on wry can't show a page.

/// An error from a backend built on [wry](https://github.com/tauri-apps/wry): the `WKWebView`
/// backend on macOS, and the `WebView2` backend on Windows.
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

    /// The `WebView2` Runtime, which shows the pages, isn't installed.
    ///
    /// Windows 11 has it. On Windows 10, the app's installer may have to install it.
    #[cfg(target_os = "windows")]
    #[error(
        "egui_webview: the WebView2 Runtime isn't installed. Get it from \
         https://developer.microsoft.com/microsoft-edge/webview2/"
    )]
    NoWebView2Runtime,

    /// `WebView2` reported an error.
    #[cfg(target_os = "windows")]
    #[error("egui_webview: WebView2 failed: {0}")]
    WebView2(#[from] windows::core::Error),

    /// Windows failed to set the window region of the page, which says where the page gets the
    /// mouse input.
    #[cfg(target_os = "windows")]
    #[error("egui_webview: Windows failed to set where the page gets the mouse input")]
    WindowRegion,

    /// wry reported an error.
    #[error("egui_webview: wry failed: {0}")]
    Wry(#[from] wry::Error),
}

impl WryError {
    /// The error for a webview that wry failed to create.
    pub(super) fn from_build(err: wry::Error) -> Self {
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;

            // `WebView2` reports a missing runtime as a file that it can't find.
            if let wry::Error::WebView2Error(webview2_com::Error::WindowsError(windows_err)) = &err
                && windows_err.code() == ERROR_FILE_NOT_FOUND.to_hresult()
            {
                return Self::NoWebView2Runtime;
            }
        }
        Self::Wry(err)
    }
}

impl From<WryError> for crate::Error {
    fn from(err: WryError) -> Self {
        Self::backend(err)
    }
}
