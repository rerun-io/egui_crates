//! Why a page failed to load, and why its process ended.

/// Why a page failed to load. See [`crate::WebViewEvent::LoadFailed`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}: {name} (code {code})", kind.what_went_wrong())]
pub struct PageLoadError {
    /// What went wrong. Unlike [`Self::code`], it means the same for every engine.
    pub kind: PageLoadErrorKind,

    /// The engine's code for the failure. Its meaning depends on the engine.
    ///
    /// For CEF, it is one of Chromium's network error codes, such as `-105`. On macOS, it is
    /// the code of an `NSError`, in the domain that [`Self::name`] starts with.
    pub code: i32,

    /// The engine's name for [`Self::code`], such as `ERR_NAME_NOT_RESOLVED`.
    ///
    /// On macOS, it is the domain and the description of the `NSError`.
    pub name: String,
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

    /// Any other failure. See [`PageLoadError::name`].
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

    /// The exit code of the process, or the signal or the exception that ended it.
    ///
    /// `0` if the engine doesn't say, as `WebKit` on macOS doesn't.
    pub code: i32,

    /// The engine's name for [`Self::code`], such as `SIGSEGV`. Empty if it has none.
    pub name: String,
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

impl std::fmt::Display for PageCrashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { kind, code, name } = self;
        write!(f, "The page's process {}", kind.what_happened())?;
        match (name.is_empty(), *code) {
            (true, 0) => Ok(()),
            (true, code) => write!(f, " (code {code})"),
            (false, code) => write!(f, ": {name} (code {code})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_their_code() {
        let load = PageLoadError {
            kind: PageLoadErrorKind::NameNotResolved,
            code: -105,
            name: "ERR_NAME_NOT_RESOLVED".to_owned(),
        };
        assert_eq!(
            load.to_string(),
            "Could not find the server's address: ERR_NAME_NOT_RESOLVED (code -105)"
        );

        let unknown = PageCrashError {
            kind: PageCrashKind::Other,
            code: 0,
            name: String::new(),
        };
        assert_eq!(unknown.to_string(), "The page's process ended");

        let mut crash = PageCrashError {
            kind: PageCrashKind::OutOfMemory,
            code: 9,
            name: String::new(),
        };
        assert_eq!(
            crash.to_string(),
            "The page's process ran out of memory (code 9)"
        );
        crash.name = "SIGKILL".to_owned();
        assert_eq!(
            crash.to_string(),
            "The page's process ran out of memory: SIGKILL (code 9)"
        );
    }
}
