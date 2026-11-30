//! [`PageTrust`]: how much the app trusts a page.

#[cfg(any(target_arch = "wasm32", test))]
use crate::{Error, Url};

/// How much the app trusts a page.
///
/// Set it with [`crate::WebViewInstance::set_trust`] or [`crate::WebView::trust`]. It applies
/// to every source of the page, and to every page that the page navigates to.
///
/// Only the web backend uses this. There, a page is an `<iframe>` in the app's own document,
/// and a page that the browser doesn't isolate can read the app's data and act as the app.
/// Natively, the engine keeps every page apart from the app, whatever the trust.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageTrust {
    /// For a page from anywhere, such as a URL that a user typed or HTML that came with a file.
    ///
    /// The page runs in a sandbox, with an origin that it shares with no other page. To the
    /// app it is a cross-origin page, even if its URL has the app's origin.
    ///
    /// The page has no cookies and no storage, so a user can't sign in to it. It can't
    /// navigate the app's window, show dialogs, or download files.
    ///
    /// Only `http` and `https` URLs can be loaded.
    #[default]
    Isolated,

    /// For the URL of another site that should work as it does in a browser tab.
    ///
    /// The page runs in the sandbox of [`Self::Isolated`], but keeps the origin of its URL.
    /// So it has its cookies and storage, and a user can sign in to it.
    ///
    /// A page with the app's origin can remove its sandbox and act as the app, as with
    /// [`Self::Full`]. That includes HTML, which has the app's origin, and a page that
    /// redirects or navigates to the app's origin. So don't use this if anyone else can put a
    /// page on the app's origin.
    ///
    /// Only `http` and `https` URLs can be loaded.
    OwnOrigin,

    /// For a page that the app chose itself, such as its own documentation.
    ///
    /// The page runs without a sandbox. If it has the app's origin, it can read and change
    /// everything the app can, and the app can run scripts in it. Any URL can be loaded.
    Full,
}

/// The `sandbox` attribute of the `<iframe>` of an isolated page.
///
/// Without `allow-same-origin`, the page gets an opaque origin. Without the other flags, it
/// can't navigate the app's window, show dialogs, or download files, and the windows it opens
/// are in the same sandbox.
#[cfg(any(target_arch = "wasm32", test))]
const ISOLATED_SANDBOX: &str = "allow-scripts allow-forms allow-popups";

/// [`ISOLATED_SANDBOX`], for a page that keeps its origin.
#[cfg(any(target_arch = "wasm32", test))]
const OWN_ORIGIN_SANDBOX: &str = "allow-scripts allow-forms allow-popups allow-same-origin";

#[cfg(any(target_arch = "wasm32", test))]
impl PageTrust {
    /// The `sandbox` attribute of the `<iframe>` of a page with this trust, or `None` for an
    /// `<iframe>` without a sandbox.
    pub(crate) fn sandbox(self) -> Option<&'static str> {
        match self {
            Self::Isolated => Some(ISOLATED_SANDBOX),
            Self::OwnOrigin => Some(OWN_ORIGIN_SANDBOX),
            Self::Full => None,
        }
    }

    /// Checks that a page with this trust may load `url`.
    ///
    /// # Errors
    /// [`Error::UnsupportedScheme`]. See the variants of [`Self`].
    pub(crate) fn check(self, url: &Url) -> Result<(), Error> {
        // In an `<iframe>` that keeps its origin, a `javascript:` URL runs in a document with
        // the app's origin, and so does a `blob:` URL that the app created. `Isolated` refuses
        // them too, so that both kinds of sandboxed page load the same URLs.
        if self == Self::Full || matches!(url.scheme(), "http" | "https") {
            Ok(())
        } else {
            Err(Error::UnsupportedScheme { url: url.clone() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(trust: PageTrust, url: &str) -> Result<(), Error> {
        let url = Url::parse(url).unwrap_or_else(|err| panic!("Invalid URL {url:?}: {err}"));
        trust.check(&url)
    }

    #[test]
    fn only_full_trust_has_no_sandbox() {
        for trust in [PageTrust::Isolated, PageTrust::OwnOrigin] {
            let sandbox = trust.sandbox().unwrap_or_default();
            assert!(
                sandbox.split(' ').any(|flag| flag == "allow-scripts"),
                "{trust:?} pages must run scripts, got {sandbox:?}"
            );
            assert!(
                !sandbox.contains("allow-top-navigation"),
                "{trust:?} pages must not navigate the app's window, got {sandbox:?}"
            );
        }
        assert_eq!(PageTrust::Full.sandbox(), None);
    }

    #[test]
    fn only_own_origin_keeps_the_origin_in_the_sandbox() {
        let keeps_origin = |trust: PageTrust| {
            trust
                .sandbox()
                .is_some_and(|sandbox| sandbox.split(' ').any(|flag| flag == "allow-same-origin"))
        };
        assert!(!keeps_origin(PageTrust::Isolated));
        assert!(keeps_origin(PageTrust::OwnOrigin));
    }

    #[test]
    fn sandboxed_pages_only_load_http_and_https() {
        for trust in [PageTrust::Isolated, PageTrust::OwnOrigin] {
            for url in ["https://other.example/", "http://other.example/"] {
                assert!(check(trust, url).is_ok(), "{trust:?} must load {url:?}");
            }
            for url in [
                "javascript:alert(1)",
                "blob:https://app.example/1234",
                "data:text/html,<p>hi",
                "about:blank",
                "file:///etc/passwd",
            ] {
                assert!(
                    matches!(check(trust, url), Err(Error::UnsupportedScheme { .. })),
                    "{trust:?} must refuse {url:?}"
                );
            }
        }
    }

    #[test]
    fn full_trust_loads_any_url() {
        assert!(check(PageTrust::Full, "blob:https://app.example/1234").is_ok());
    }
}
