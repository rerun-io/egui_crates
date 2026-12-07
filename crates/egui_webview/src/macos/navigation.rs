//! Reports failed loads and crashes of the page, which wry has no callbacks for.
//!
//! wry sets its own `WKNavigationDelegate` on the `WKWebView`. [`NavigationDelegate`] takes its
//! place, handles the failures, and forwards every message to wry's delegate.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{NSError, NSInteger, NSString, NSURL, ns_string};
use objc2_web_kit::{WKNavigation, WKNavigationDelegate, WKWebView};

use crate::wry_page::SendEvent;
use crate::{PageCrashError, PageCrashKind, PageLoadError, PageLoadErrorKind, WebViewEvent};

/// `NSURLErrorCancelled`: a load stopped because another one replaced it.
const NS_URL_ERROR_CANCELLED: NSInteger = -999;

/// `WebKitErrorFrameLoadInterruptedByPolicyChange`: a load stopped because it became a
/// download, or because a delegate decided not to load it.
const WEB_KIT_ERROR_FRAME_LOAD_INTERRUPTED: NSInteger = 102;

/// The state of a [`NavigationDelegate`].
pub struct Ivars {
    /// wry's delegate, which also gets every message.
    wry: Option<Retained<ProtocolObject<dyn WKNavigationDelegate>>>,

    /// Reports the failed loads and crashes as [`WebViewEvent`]s.
    send_event: SendEvent,
}

impl std::fmt::Debug for Ivars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ivars")
            .field("wry", &self.wry)
            .finish_non_exhaustive()
    }
}

define_class!(
    /// The navigation delegate of the `WKWebView`, in place of wry's.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EguiWebViewNavigationDelegate"]
    #[ivars = Ivars]
    #[derive(Debug)]
    pub struct NavigationDelegate;

    impl NavigationDelegate {
        /// `WebKit` asks which optional methods the delegate has: ours, and wry's.
        #[unsafe(method(respondsToSelector:))]
        fn responds_to_selector(&self, selector: Sel) -> bool {
            // SAFETY: `NSObject` has `respondsToSelector:`.
            let ours: bool = unsafe { msg_send![super(self), respondsToSelector: selector] };
            ours || self.wry_responding_to(selector).is_some()
        }

        /// Sends the messages that only wry's delegate has to wry's delegate.
        #[unsafe(method(forwardingTargetForSelector:))]
        fn forwarding_target(&self, _selector: Sel) -> *mut AnyObject {
            self.ivars()
                .wry
                .as_ref()
                .map_or(std::ptr::null_mut(), |wry| {
                    Retained::as_ptr(wry).cast::<AnyObject>().cast_mut()
                })
        }
    }

    unsafe impl NSObjectProtocol for NavigationDelegate {}

    unsafe impl WKNavigationDelegate for NavigationDelegate {
        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_provisional_navigation(
            &self,
            web_view: &WKWebView,
            navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            if let Some(wry) = self.wry_responding_to(sel!(webView:didFailProvisionalNavigation:withError:)) {
                // SAFETY: wry's delegate has the method, and gets WebKit's own arguments.
                unsafe { wry.webView_didFailProvisionalNavigation_withError(web_view, navigation, error) };
            }
            self.load_failed(web_view, error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail_navigation(
            &self,
            web_view: &WKWebView,
            navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            if let Some(wry) = self.wry_responding_to(sel!(webView:didFailNavigation:withError:)) {
                // SAFETY: wry's delegate has the method, and gets WebKit's own arguments.
                unsafe { wry.webView_didFailNavigation_withError(web_view, navigation, error) };
            }
            self.load_failed(web_view, error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn web_content_process_did_terminate(&self, web_view: &WKWebView) {
            if let Some(wry) = self.wry_responding_to(sel!(webViewWebContentProcessDidTerminate:)) {
                // SAFETY: wry's delegate has the method, and gets WebKit's own argument.
                unsafe { wry.webViewWebContentProcessDidTerminate(web_view) };
            }
            // `WebKit` doesn't say why the process ended.
            let error = PageCrashError {
                kind: PageCrashKind::Other,
                code: None,
                name: String::new(),
            };
            (self.ivars().send_event)(WebViewEvent::Crashed { error });
        }
    }
);

impl NavigationDelegate {
    /// Makes a new delegate the navigation delegate of `web_view`, in place of wry's.
    ///
    /// `web_view` only holds a weak reference to its delegate, so keep the returned one for as
    /// long as `web_view` lives.
    pub fn install(
        mtm: MainThreadMarker,
        web_view: &WKWebView,
        send_event: SendEvent,
    ) -> Retained<Self> {
        // SAFETY: Reading and setting the delegate on the main thread, as `mtm` proves.
        unsafe {
            let wry = web_view.navigationDelegate();
            let this = Self::alloc(mtm).set_ivars(Ivars { wry, send_event });
            let this: Retained<Self> = msg_send![super(this), init];
            web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*this)));
            this
        }
    }

    /// wry's delegate, if it has the method of `selector`.
    fn wry_responding_to(
        &self,
        selector: Sel,
    ) -> Option<&ProtocolObject<dyn WKNavigationDelegate>> {
        self.ivars()
            .wry
            .as_deref()
            .filter(|wry| wry.respondsToSelector(selector))
    }

    /// Reports `error` as [`WebViewEvent::LoadFailed`], unless it only means that the load
    /// stopped on purpose.
    fn load_failed(&self, web_view: &WKWebView, error: &NSError) {
        let domain = error.domain();
        let code = error.code();
        let stopped_on_purpose = (*domain == *ns_string!("NSURLErrorDomain")
            && code == NS_URL_ERROR_CANCELLED)
            || (*domain == *ns_string!("WebKitErrorDomain")
                && code == WEB_KIT_ERROR_FRAME_LOAD_INTERRUPTED);
        if stopped_on_purpose {
            return;
        }

        let Some(url) = failing_url(web_view, error).and_then(|url| crate::reported_url(&url))
        else {
            return;
        };
        let kind = if *domain == *ns_string!("NSURLErrorDomain") {
            load_error_kind(code)
        } else {
            PageLoadErrorKind::Other
        };
        let error = PageLoadError {
            kind,
            #[expect(clippy::cast_possible_truncation)] // The codes of `NSError` fit in `i32`.
            code: code as i32,
            name: format!("{domain}: {}", error.localizedDescription()),
        };
        (self.ivars().send_event)(WebViewEvent::LoadFailed { url, error });
    }
}

/// What went wrong, from the code of an `NSError` in `NSURLErrorDomain`.
///
/// See `NSURLError.h` in Apple's Foundation.
fn load_error_kind(code: NSInteger) -> PageLoadErrorKind {
    match code {
        // `NSURLErrorTimedOut`
        -1001 => PageLoadErrorKind::TimedOut,
        // `NSURLErrorCannotFindHost`, `NSURLErrorDNSLookupFailed`
        -1003 | -1006 => PageLoadErrorKind::NameNotResolved,
        // `NSURLErrorCannotConnectToHost`, `NSURLErrorNetworkConnectionLost`,
        // `NSURLErrorSecureConnectionFailed`
        -1004 | -1005 | -1200 => PageLoadErrorKind::ConnectionFailed,
        // `NSURLErrorNotConnectedToInternet`, `NSURLErrorDataNotAllowed`
        -1009 | -1020 => PageLoadErrorKind::Offline,
        // `NSURLErrorServerCertificateHasBadDate` to `NSURLErrorServerCertificateNotYetValid`
        -1204..=-1201 => PageLoadErrorKind::Certificate,
        _ => PageLoadErrorKind::Other,
    }
}

/// The URL that failed to load: the one in `error`, or else the current URL of `web_view`.
fn failing_url(web_view: &WKWebView, error: &NSError) -> Option<String> {
    // `userInfo` maps `NSString` keys to objects, whose class is checked before use.
    let user_info = error.userInfo();
    if let Some(url) = user_info
        .objectForKey(ns_string!("NSErrorFailingURLKey"))
        .and_then(|url| url.downcast::<NSURL>().ok())
        .and_then(|url| url.absoluteString())
    {
        return Some(url.to_string());
    }
    if let Some(url) = user_info
        .objectForKey(ns_string!("NSErrorFailingURLStringKey"))
        .and_then(|url| url.downcast::<NSString>().ok())
    {
        return Some(url.to_string());
    }
    // SAFETY: `URL` returns the web view's current URL, or nil.
    let url = unsafe { web_view.URL() }?;
    Some(url.absoluteString()?.to_string())
}
