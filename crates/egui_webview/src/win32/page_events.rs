//! Reports how the loads of a page end, and when the process of the page fails.
//!
//! wry reports every load that ends as finished, also one that failed.

use std::rc::Rc;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET, COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED,
    COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE,
    COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
    COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
    COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED,
    COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE, COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT,
    COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR,
    COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED,
    COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED, ICoreWebView2,
    ICoreWebView2NavigationCompletedEventArgs, ICoreWebView2NavigationCompletedEventArgs2,
};
use webview2_com::{NavigationCompletedEventHandler, ProcessFailedEventHandler, take_pwstr};
use windows::core::{BOOL, Interface as _, PWSTR};

use crate::wry_page::SendEvent;
use crate::{WebViewEvent, reported_url};

/// The names of the statuses with which `WebView2` ends a failed load.
const WEB_ERROR_STATUS_NAMES: &[(COREWEBVIEW2_WEB_ERROR_STATUS, &str)] = &[
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT,
        "CANNOT_CONNECT",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
        "CERTIFICATE_COMMON_NAME_IS_INCORRECT",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED,
        "CERTIFICATE_EXPIRED",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID,
        "CERTIFICATE_IS_INVALID",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED,
        "CERTIFICATE_REVOKED",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS,
        "CLIENT_CERTIFICATE_CONTAINS_ERRORS",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
        "CONNECTION_ABORTED",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET,
        "CONNECTION_RESET",
    ),
    (COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED, "DISCONNECTED"),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE,
        "ERROR_HTTP_INVALID_SERVER_RESPONSE",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
        "HOST_NAME_NOT_RESOLVED",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED,
        "REDIRECT_FAILED",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE,
        "SERVER_UNREACHABLE",
    ),
    (COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT, "TIMEOUT"),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR,
        "UNEXPECTED_ERROR",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED,
        "VALID_AUTHENTICATION_CREDENTIALS_REQUIRED",
    ),
    (
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED,
        "VALID_PROXY_AUTHENTICATION_REQUIRED",
    ),
];

/// Makes `webview` report [`WebViewEvent::Loaded`], [`WebViewEvent::LoadFailed`], and
/// [`WebViewEvent::Crashed`] to `send_event`.
///
/// # Errors
/// If `WebView2` doesn't take the event handlers.
pub fn install(webview: &ICoreWebView2, send_event: &SendEvent) -> windows::core::Result<()> {
    let mut token = 0;
    // SAFETY: `webview` is a live `ICoreWebView2`, and `token` is a valid out-pointer for each
    // call. The webview keeps its own reference to each handler.
    unsafe {
        webview.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new({
                let send_event = Rc::clone(send_event);
                move |webview, args| {
                    if let (Some(webview), Some(args)) = (webview, args)
                        && let Some(event) = load_end(&webview, &args)?
                    {
                        send_event(event);
                    }
                    Ok(())
                }
            })),
            &raw mut token,
        )?;
        webview.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new({
                let send_event = Rc::clone(send_event);
                move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    args.ProcessFailedKind(&raw mut kind)?;
                    if let Some(reason) = crash_reason(kind) {
                        log::warn!("egui_webview: {reason}");
                        send_event(WebViewEvent::Crashed {
                            reason: reason.to_owned(),
                        });
                    }
                    Ok(())
                }
            })),
            &raw mut token,
        )?;
    }
    Ok(())
}

/// The event for a load of the main frame that ended, if the app should hear of it.
fn load_end(
    webview: &ICoreWebView2,
    args: &ICoreWebView2NavigationCompletedEventArgs,
) -> windows::core::Result<Option<WebViewEvent>> {
    let mut source = PWSTR::null();
    // SAFETY: `source` is a valid out-pointer. `take_pwstr` frees the string that the call
    // allocates.
    let source = unsafe {
        webview.Source(&raw mut source)?;
        take_pwstr(source)
    };
    let Some(url) = reported_url(&source) else {
        return Ok(None);
    };

    let mut is_success = BOOL::default();
    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
    let mut http_status = 0;
    // SAFETY: Each argument is a valid out-pointer of the type that the call writes.
    unsafe {
        args.IsSuccess(&raw mut is_success)?;
        args.WebErrorStatus(&raw mut status)?;
        // An older `WebView2` Runtime doesn't tell the HTTP status.
        if let Ok(args) = args.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
            args.HttpStatusCode(&raw mut http_status)?;
        }
    }

    // `WebView2` counts an HTTP error status, such as 404, as a failure. The server did answer
    // with a page, so it is a loaded page here, as in the other backends.
    let server_answered = 400 <= http_status;
    Ok(if is_success.as_bool() || server_answered {
        Some(WebViewEvent::Loaded { url })
    } else if status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
        // A load is canceled when another one replaces it, or when it becomes a download.
        None
    } else {
        let error = web_error_status_name(status);
        log::debug!("egui_webview: failed to load {url}: {error}");
        Some(WebViewEvent::LoadFailed { url, error })
    })
}

fn web_error_status_name(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> String {
    WEB_ERROR_STATUS_NAMES
        .iter()
        .find(|(known, _)| *known == status)
        .map_or_else(
            || format!("WebView2 error status {}", status.0),
            |(_, name)| (*name).to_owned(),
        )
}

/// Why the page is gone, if the failed process took the page with it.
fn crash_reason(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> Option<&'static str> {
    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
        Some("The WebView2 browser process ended. The webview must be created again")
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
        Some("The WebView2 process of the page ended")
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE {
        log::warn!("egui_webview: the WebView2 process of the page doesn't respond");
        None
    } else {
        // `WebView2` starts these again, or only a frame of the page is gone.
        log::warn!("egui_webview: a WebView2 helper process ended ({kind:?})");
        None
    }
}
