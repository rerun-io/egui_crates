//! Why a page failed to load, and why its process ended.

/// Why a page failed to load. See [`crate::WebViewEvent::LoadFailed`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{name} ({code})")]
pub struct PageLoadError {
    /// The engine's code for the failure.
    ///
    /// For CEF, it is one of Chromium's network error codes, such as `-105`. On macOS, it is
    /// the code of an `NSError`, in the domain that [`Self::name`] starts with.
    pub code: i32,

    /// The engine's name for the failure, such as `ERR_NAME_NOT_RESOLVED`.
    ///
    /// On macOS, it is the domain and the description of the `NSError`.
    pub name: String,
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
            code: -105,
            name: "ERR_NAME_NOT_RESOLVED".to_owned(),
        };
        assert_eq!(load.to_string(), "ERR_NAME_NOT_RESOLVED (-105)");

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
