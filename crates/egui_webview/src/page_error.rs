//! Why a page failed to load, and why its process ended.

/// Why a page failed to load. See [`crate::WebViewEvent::LoadFailed`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub struct PageLoadError {
    /// What went wrong. It means the same for every engine.
    pub kind: PageLoadErrorKind,

    /// The engine's own description of the failure, for people to read. Its form depends on
    /// the engine. Empty if the engine has none.
    ///
    /// For CEF, it is the name and the number of a Chromium network error, such as
    /// `ERR_NAME_NOT_RESOLVED (-105)`. On macOS, it is the domain, the code, and the
    /// description of an `NSError`. On Windows, it is the name and the number of a `WebView2`
    /// error status, such as `HOST_NAME_NOT_RESOLVED (13)`.
    pub message: String,
}

/// What went wrong when a page failed to load. See [`PageLoadError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PageLoadErrorKind {
    /// The server's certificate is not valid, for example because it expired.
    Certificate,

    /// The connection to the server failed, or the server closed it.
    ConnectionFailed,

    /// The server's host name has no address, for example because of a typo in the URL.
    NameNotResolved,

    /// The device has no network connection.
    Offline,

    /// The server took too long to answer.
    TimedOut,

    /// Any other failure. See [`PageLoadError::message`].
    Other,
}

impl PageLoadErrorKind {
    fn what_went_wrong(self) -> &'static str {
        match self {
            Self::Certificate => "The server's certificate is not valid",
            Self::ConnectionFailed => "The connection to the server failed",
            Self::NameNotResolved => "Could not find the server's address",
            Self::Offline => "There is no network connection",
            Self::TimedOut => "The server took too long to answer",
            Self::Other => "The page failed to load",
        }
    }
}

/// Why the process that runs a page ended. See [`crate::WebViewEvent::Crashed`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub struct PageCrashError {
    /// How the process ended.
    pub kind: PageCrashKind,

    /// The engine's own description of how the process ended, for people to read, such as
    /// `SIGSEGV (code 11)`. Its form depends on the engine. Empty if the engine has none, as
    /// `WebKit` on macOS doesn't.
    pub message: String,
}

/// How the process that runs a page ended. See [`PageCrashError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PageCrashKind {
    /// The process exited with an error code.
    AbnormalExit,

    /// The process crashed, for example with a segmentation fault.
    Crashed,

    /// On Windows, the OS ended the process because its code failed an integrity check.
    IntegrityFailure,

    /// Something killed the process, such as a signal or the user in a task manager.
    Killed,

    /// The process never started.
    LaunchFailed,

    /// The process ran out of memory. Some platforms report [`Self::Crashed`] instead.
    OutOfMemory,

    /// The engine gave a reason that this crate doesn't know.
    Other,
}

impl PageCrashKind {
    /// What the process did, to complete "The page's process …".
    fn what_happened(self) -> &'static str {
        match self {
            Self::AbnormalExit => "exited with an error",
            Self::Crashed => "crashed",
            Self::IntegrityFailure => "failed a code integrity check",
            Self::Killed => "was killed",
            Self::LaunchFailed => "failed to start",
            Self::OutOfMemory => "ran out of memory",
            Self::Other => "ended",
        }
    }
}

impl std::fmt::Display for PageLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { kind, message } = self;
        f.write_str(kind.what_went_wrong())?;
        write_message(f, message)
    }
}

impl std::fmt::Display for PageCrashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { kind, message } = self;
        write!(f, "The page's process {}", kind.what_happened())?;
        write_message(f, message)
    }
}

/// Writes the engine's `message` after the summary of an error, if the engine has one.
fn write_message(f: &mut std::fmt::Formatter<'_>, message: &str) -> std::fmt::Result {
    if message.is_empty() {
        Ok(())
    } else {
        write!(f, ": {message}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_add_the_engines_message() {
        let mut load = PageLoadError {
            kind: PageLoadErrorKind::NameNotResolved,
            message: String::new(),
        };
        assert_eq!(load.to_string(), "Could not find the server's address");
        load.message = "ERR_NAME_NOT_RESOLVED (-105)".to_owned();
        assert_eq!(
            load.to_string(),
            "Could not find the server's address: ERR_NAME_NOT_RESOLVED (-105)"
        );

        let mut crash = PageCrashError {
            kind: PageCrashKind::Crashed,
            message: String::new(),
        };
        assert_eq!(crash.to_string(), "The page's process crashed");
        crash.message = "SIGSEGV (code 11)".to_owned();
        assert_eq!(
            crash.to_string(),
            "The page's process crashed: SIGSEGV (code 11)"
        );
    }
}
