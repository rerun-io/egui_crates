//! The end of the page's render process, reported as [`WebViewEvent::Crashed`].

use std::sync::Arc;

// The `wrap_*` macros call `add_ref` from this trait.
use cef::rc::Rc as _;
use cef::{
    Browser, CefString, ImplRequestHandler, RequestHandler, TerminationStatus, WrapRequestHandler,
    wrap_request_handler,
};

use crate::chromium::context::Context;
use crate::{PageCrashError, PageCrashKind, WebViewEvent};

wrap_request_handler! {
    pub struct EguiRequestHandler {
        context: Arc<Context>,
    }

    impl RequestHandler {
        /// The render process is gone, and with it the page. The browser stays blank until it
        /// loads a page again.
        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            status: TerminationStatus,
            error_code: ::std::os::raw::c_int,
            error_string: Option<&CefString>,
        ) {
            let kind = match status {
                TerminationStatus::ABNORMAL_TERMINATION => PageCrashKind::AbnormalExit,
                TerminationStatus::PROCESS_CRASHED => PageCrashKind::Crashed,
                TerminationStatus::INTEGRITY_FAILURE => PageCrashKind::IntegrityFailure,
                TerminationStatus::PROCESS_WAS_KILLED => PageCrashKind::Killed,
                TerminationStatus::LAUNCH_FAILED => PageCrashKind::LaunchFailed,
                TerminationStatus::PROCESS_OOM => PageCrashKind::OutOfMemory,
                _ => PageCrashKind::Other,
            };
            let message = match error_string.map(ToString::to_string) {
                Some(name) if !name.is_empty() => format!("{name} (code {error_code})"),
                _ => format!("code {error_code}"),
            };
            let error = PageCrashError { kind, message };
            self.context.send(WebViewEvent::Crashed { error });
        }
    }
}
