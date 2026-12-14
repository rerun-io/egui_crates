//! Reports how the loads of a page end, when the process of the page fails, and the new
//! windows that the page asks for.
//!
//! wry reports every load that ends as finished, also one that failed.

use std::rc::Rc;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
    COREWEBVIEW2_PROCESS_FAILED_REASON, COREWEBVIEW2_PROCESS_FAILED_REASON_CRASHED,
    COREWEBVIEW2_PROCESS_FAILED_REASON_LAUNCH_FAILED,
    COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY,
    COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED, COREWEBVIEW2_WEB_ERROR_STATUS,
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
    ICoreWebView2NewWindowRequestedEventArgs, ICoreWebView2ProcessFailedEventArgs,
    ICoreWebView2ProcessFailedEventArgs2,
};
use webview2_com::{
    NavigationCompletedEventHandler, NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    take_pwstr,
};
use windows::core::{BOOL, Interface as _, PWSTR};

use crate::wry_page::{SendEvent, new_window_url};
use crate::{
    PageCrashError, PageCrashKind, PageLoadError, PageLoadErrorKind, Url, WebViewEvent,
    reported_url,
};

/// The prefix of the names of the `COREWEBVIEW2_WEB_ERROR_STATUS_*` constants.
const WEB_ERROR_STATUS_PREFIX: &str = "COREWEBVIEW2_WEB_ERROR_STATUS_";

/// Pairs each `COREWEBVIEW2_WEB_ERROR_STATUS_*` constant with its name and a
/// [`PageLoadErrorKind`].
macro_rules! web_error_statuses {
    ($($status:ident => $kind:ident,)+) => {
        &[$(($status, stringify!($status), PageLoadErrorKind::$kind),)+]
    };
}

/// A status with which `WebView2` ends a failed load, the name of its constant, and what went
/// wrong.
type WebErrorStatus = (
    COREWEBVIEW2_WEB_ERROR_STATUS,
    &'static str,
    PageLoadErrorKind,
);

/// The statuses with which `WebView2` ends a failed load.
const WEB_ERROR_STATUSES: &[WebErrorStatus] = web_error_statuses![
    COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT => ConnectionFailed,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT => Certificate,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED => Certificate,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID => Certificate,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED => Certificate,
    COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS => Other,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED => ConnectionFailed,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET => ConnectionFailed,
    COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED => Offline,
    COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE => Other,
    COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => NameNotResolved,
    COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED => Other,
    COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE => ConnectionFailed,
    COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => TimedOut,
    COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR => Other,
    COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED => Other,
    COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED => Other,
];

/// Makes `webview` report [`WebViewEvent::Loaded`], [`WebViewEvent::LoadFailed`],
/// [`WebViewEvent::Crashed`], and [`WebViewEvent::NewWindowRequested`] to `send_event`.
///
/// wry could report the new windows, but it doesn't tell whether a user action asked for them.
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
                    if let (Some(webview), Some(args)) = (webview, args) {
                        send_or_log(&send_event, load_end(&webview, &args), "the end of a load");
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
                    if let Some(args) = args {
                        let event = crash_error(&args)
                            .map(|error| error.map(|error| WebViewEvent::Crashed { error }));
                        send_or_log(&send_event, event, "a crash");
                    }
                    Ok(())
                }
            })),
            &raw mut token,
        )?;
        webview.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new({
                let send_event = Rc::clone(send_event);
                move |_, args| {
                    if let Some(args) = args {
                        send_or_log(&send_event, new_window_request(&args), "a new window");
                    }
                    Ok(())
                }
            })),
            &raw mut token,
        )?;
    }
    Ok(())
}

/// Sends the event that a handler read from `WebView2`, or logs why it couldn't read it.
///
/// `WebView2` drops the error that a handler returns, so the app would never hear of the event,
/// and nobody would hear why.
fn send_or_log(
    send_event: &SendEvent,
    event: windows::core::Result<Option<WebViewEvent>>,
    what: &str,
) {
    match event {
        Ok(Some(event)) => send_event(event),
        Ok(None) => {}
        Err(err) => log::warn!("egui_webview: can't read {what} from WebView2: {err}"),
    }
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

    Ok(load_end_event(
        url,
        is_success.as_bool(),
        status,
        http_status,
    ))
}

/// The event for a load of `url` that ended, if the app should hear of it.
///
/// `http_status` is 0 if `WebView2` doesn't tell it.
fn load_end_event(
    url: Url,
    is_success: bool,
    status: COREWEBVIEW2_WEB_ERROR_STATUS,
    http_status: i32,
) -> Option<WebViewEvent> {
    // `WebView2` counts an HTTP error status, such as 404, as a failure. The server did answer
    // with a page, so it is a loaded page here, as in the other backends.
    let server_answered = 400 <= http_status;
    if is_success || server_answered {
        Some(WebViewEvent::Loaded { url })
    } else if status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
        // A load is canceled when another one replaces it, or when it becomes a download.
        None
    } else {
        let error = load_error(status);
        Some(WebViewEvent::LoadFailed { url, error })
    }
}

/// Blocks the new window that the page asks for, and returns the event that reports it, if the
/// app should hear of it.
fn new_window_request(
    args: &ICoreWebView2NewWindowRequestedEventArgs,
) -> windows::core::Result<Option<WebViewEvent>> {
    let mut uri = PWSTR::null();
    let mut is_user_initiated = BOOL::default();
    // SAFETY: Each argument is a valid out-pointer of the type that the call writes.
    // `take_pwstr` frees the string that `Uri` allocates.
    let uri = unsafe {
        // wry blocks the window too, but don't depend on the order of the handlers.
        args.SetHandled(true)?;
        args.IsUserInitiated(&raw mut is_user_initiated)?;
        args.Uri(&raw mut uri)?;
        take_pwstr(uri)
    };
    Ok(
        new_window_url(&uri).map(|url| WebViewEvent::NewWindowRequested {
            url,
            user_gesture: is_user_initiated.as_bool(),
        }),
    )
}

/// Why a load failed, from the status with which `WebView2` ended it.
fn load_error(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> PageLoadError {
    let code = status.0;
    match WEB_ERROR_STATUSES
        .iter()
        .find(|(known, _, _)| *known == status)
    {
        Some((_, name, kind)) => {
            let name = name.strip_prefix(WEB_ERROR_STATUS_PREFIX).unwrap_or(name);
            PageLoadError {
                kind: *kind,
                message: format!("{name} ({code})"),
            }
        }
        None => PageLoadError {
            kind: PageLoadErrorKind::Other,
            message: format!("WebView2 error status {code}"),
        },
    }
}

/// Why the page is gone, if the failed process took the page with it.
///
/// # Errors
/// If `WebView2` can't tell which process failed, or why.
fn crash_error(
    args: &ICoreWebView2ProcessFailedEventArgs,
) -> windows::core::Result<Option<PageCrashError>> {
    let mut process = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
    // SAFETY: `process` is a valid out-pointer.
    unsafe { args.ProcessFailedKind(&raw mut process)? };
    let is_browser_process = match process {
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => true,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => false,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
            log::warn!("egui_webview: the WebView2 process of the page doesn't respond");
            return Ok(None);
        }
        _ => {
            // `WebView2` starts these again, or only a frame of the page is gone.
            log::warn!("egui_webview: a WebView2 helper process ended ({process:?})");
            return Ok(None);
        }
    };

    // An older `WebView2` Runtime doesn't tell why the process ended.
    let (kind, exit_code) = match args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
        Ok(args) => {
            let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
            let mut exit_code = 0;
            // SAFETY: Each argument is a valid out-pointer of the type that the call writes.
            unsafe {
                args.Reason(&raw mut reason)?;
                args.ExitCode(&raw mut exit_code)?;
            }
            (crash_kind(reason), Some(exit_code))
        }
        Err(_) => (PageCrashKind::Other, None),
    };

    let exit_code = exit_code.map(|code| format!("exit code {code}"));
    // The page can't load again without the browser process, which only a new webview starts.
    let message = if is_browser_process {
        let process = "the WebView2 browser process";
        let process =
            exit_code.map_or_else(|| process.to_owned(), |code| format!("{process}, {code}"));
        format!("{process}. Create the webview again")
    } else {
        exit_code.unwrap_or_default()
    };
    Ok(Some(PageCrashError { kind, message }))
}

/// How the process ended, from the reason that `WebView2` gives.
fn crash_kind(reason: COREWEBVIEW2_PROCESS_FAILED_REASON) -> PageCrashKind {
    match reason {
        COREWEBVIEW2_PROCESS_FAILED_REASON_CRASHED => PageCrashKind::Crashed,
        COREWEBVIEW2_PROCESS_FAILED_REASON_LAUNCH_FAILED => PageCrashKind::LaunchFailed,
        COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY => PageCrashKind::OutOfMemory,
        COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED => PageCrashKind::Killed,
        _ => PageCrashKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;

    use super::*;

    fn url() -> Url {
        Url::parse("https://example.com/").expect("valid URL")
    }

    #[test]
    fn an_http_error_status_is_a_loaded_page() {
        let status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
        for http_status in [400, 404, 500] {
            let event = load_end_event(url(), false, status, http_status);
            assert!(
                matches!(event, Some(WebViewEvent::Loaded { .. })),
                "{http_status}: {event:?}"
            );
        }
        // 0 is an older runtime that doesn't tell the status.
        for http_status in [0, 302, 399] {
            let event = load_end_event(url(), false, status, http_status);
            assert!(
                matches!(event, Some(WebViewEvent::LoadFailed { .. })),
                "{http_status}: {event:?}"
            );
        }
    }

    #[test]
    fn a_canceled_load_is_not_reported() {
        let canceled = COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED;
        assert!(load_end_event(url(), false, canceled, 0).is_none());
        // A page that the server sent is still reported.
        let event = load_end_event(url(), false, canceled, 404);
        assert!(
            matches!(event, Some(WebViewEvent::Loaded { .. })),
            "{event:?}"
        );
    }

    #[test]
    fn load_errors_have_the_name_of_the_status() {
        let status = COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED;
        assert_eq!(
            load_error(status),
            PageLoadError {
                kind: PageLoadErrorKind::NameNotResolved,
                message: format!("HOST_NAME_NOT_RESOLVED ({})", status.0),
            }
        );
        assert_eq!(
            load_error(COREWEBVIEW2_WEB_ERROR_STATUS(-1)),
            PageLoadError {
                kind: PageLoadErrorKind::Other,
                message: "WebView2 error status -1".to_owned(),
            }
        );
    }

    #[test]
    fn crash_kinds() {
        assert_eq!(
            crash_kind(COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED),
            PageCrashKind::Killed
        );
        assert_eq!(
            crash_kind(COREWEBVIEW2_PROCESS_FAILED_REASON(-1)),
            PageCrashKind::Other
        );
    }
}
