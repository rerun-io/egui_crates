//! What the page of a webview is doing now.

use crate::{PageCrashError, PageLoadError, Url, WebViewEvent};

/// What the page of a webview is doing now. See [`crate::WebViewResponse::status`].
///
/// It follows the page's [`WebViewEvent`]s, so it is only as good as what the backend reports.
/// On the web, for example, a failed load is [`Self::Loaded`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PageStatus {
    /// No document has started to load.
    ///
    /// This is the status of a new page, and of a [`crate::WebView`] that has no page.
    #[default]
    Starting,

    /// A document is loading. See [`WebViewEvent::Loading`].
    Loading {
        /// The URL of the document.
        url: Url,
    },

    /// A document finished loading. See [`WebViewEvent::Loaded`].
    Loaded {
        /// The URL of the document.
        url: Url,
    },

    /// The latest load failed, so the page has no document. See [`WebViewEvent::LoadFailed`].
    LoadFailed {
        /// The URL that failed to load.
        url: Url,

        /// Why it failed.
        error: PageLoadError,
    },

    /// The process that runs the page ended, and the page is gone. See
    /// [`WebViewEvent::Crashed`].
    Crashed {
        /// Why the process ended.
        error: PageCrashError,
    },
}

impl PageStatus {
    /// Follows `event`.
    pub(crate) fn update(&mut self, event: &WebViewEvent) {
        match event {
            WebViewEvent::Loading { url } => *self = Self::Loading { url: url.clone() },
            WebViewEvent::Loaded { url } => *self = Self::Loaded { url: url.clone() },
            WebViewEvent::LoadFailed { url, error } => {
                *self = Self::LoadFailed {
                    url: url.clone(),
                    error: error.clone(),
                };
            }
            WebViewEvent::Crashed { error } => {
                *self = Self::Crashed {
                    error: error.clone(),
                };
            }
            WebViewEvent::NewWindowRequested { .. }
            | WebViewEvent::Message(_)
            | WebViewEvent::CommandFailed { .. } => {}
            #[cfg(target_arch = "wasm32")]
            WebViewEvent::PortMessage { .. } => {}
        }
    }
}
