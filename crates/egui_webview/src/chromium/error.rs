//! Why CEF can't start, or can't do what a page asks of it.

use std::path::PathBuf;
use std::sync::Arc;

/// An error from CEF, or from getting CEF to run.
///
/// It is `Clone` because the first failure to start CEF is kept, and every later page reports it.
#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CefError {
    /// A webview was created on another thread than the one that created the
    /// [`crate::Runtime`].
    #[error("CEF: create webviews on the thread that created the `egui_webview::Runtime`")]
    WrongThread,

    /// The app's `main` hasn't shown that it handles being a CEF helper process.
    #[error("CEF: create the `egui_webview::Runtime` with `Runtime::new` first in `main`")]
    NoRuntimeInMain,

    /// CEF has shut down, and can't start again in this process.
    #[error(
        "CEF has shut down, because the `egui_webview::Runtime` was dropped. Keep it until \
         `eframe::run_native` returns"
    )]
    ShutDown,

    /// The path of this process's executable is unknown.
    #[error("CEF: can't find the path of the executable: {0}")]
    CurrentExe(Arc<std::io::Error>),

    /// The executable has no parent directory to look for CEF in.
    #[error("CEF: the executable `{}` has no parent directory", exe.display())]
    NoExeDir {
        /// The path of the executable.
        exe: PathBuf,
    },

    /// CEF's files are in none of the places they can be. See
    /// [`crate::CefInitOptions::cef_dir`] for the places.
    ///
    /// A webview reports this as [`crate::Error::CefNotInstalled`], and tries again once CEF
    /// is installed. As a `CefError`, it only shows up in the log.
    #[error(
        "CEF isn't installed. Looked for `{}` in: {}",
        super::install::LIBRARY,
        display_paths(searched)
    )]
    NotFound {
        /// The folders that were searched.
        searched: Vec<PathBuf>,
    },

    /// The CEF framework is there, but can't be loaded.
    ///
    /// CEF doesn't say why. The usual reason is the one in the message: the downloaded
    /// framework isn't signed by the app's team.
    #[cfg(target_os = "macos")]
    #[error(
        "Failed to load the CEF framework from `{}`. An app with the hardened runtime needs \
         the `com.apple.security.cs.disable-library-validation` entitlement to load a CEF that \
         it downloaded",
        path.display()
    )]
    LoadFramework {
        /// The path of the framework's library.
        path: PathBuf,
    },

    /// The CEF library is there, but can't be loaded.
    #[cfg(any(target_os = "linux", windows))]
    #[error("Failed to load the CEF library `{}`: {err}", path.display())]
    LoadLibrary {
        /// The path of the library.
        path: PathBuf,

        /// Why the system didn't load it.
        err: Arc<libloading::Error>,
    },

    /// The CEF that was found is older than the one this app was built for. Calling into it
    /// would crash.
    #[error(
        "The CEF in `{}` is older than the one this app was built for. Remove it, so that the \
         right one can be installed",
        dir.display()
    )]
    WrongVersion {
        /// The folder with CEF's files.
        dir: PathBuf,
    },

    /// [`crate::CefInitOptions::sandbox`] is set without the `cef-sandbox` feature.
    #[error("CEF: `CefInitOptions::sandbox` needs the `cef-sandbox` feature")]
    SandboxNeedsFeature,

    /// The CEF sandbox isn't supported on Windows.
    #[cfg(windows)]
    #[error("The CEF sandbox isn't supported on Windows")]
    SandboxOnWindows,

    /// On macOS, the CEF sandbox only works in an app bundle with CEF's helper apps.
    #[cfg(target_os = "macos")]
    #[error("The CEF sandbox needs an app bundle with CEF's helper apps on macOS")]
    SandboxNeedsAppBundle,

    /// On macOS, a sandboxed helper process must run from a helper app in the app bundle.
    #[cfg(all(target_os = "macos", feature = "cef-sandbox"))]
    #[error("The CEF sandbox needs the helper to run from a helper app in an app bundle")]
    SandboxedHelperOutsideBundle,

    /// [`crate::CefInitOptions::cache_dir`] can't be made into an absolute path.
    #[error("CEF: the cache directory `{}` isn't a usable path: {err}", dir.display())]
    CacheDir {
        /// The directory that the app asked for.
        dir: PathBuf,

        /// Why it can't be used.
        err: Arc<std::io::Error>,
    },

    /// The temporary directory for an in-memory profile can't be created.
    #[error("CEF: failed to create a temporary cache directory: {0}")]
    TempCacheDir(Arc<std::io::Error>),

    /// `cef::initialize` failed.
    #[error(
        "CEF failed to initialize, with exit code {exit_code}{}",
        cache_dir_hint(cache_dir.as_deref())
    )]
    Initialize {
        /// CEF's exit code, one of `cef_resultcode_t`.
        exit_code: i32,

        /// The cache directory that the app asked for, which only one process can use.
        cache_dir: Option<PathBuf>,
    },

    /// CEF didn't take a task for its UI thread, which is the case once it shuts down.
    #[error("CEF didn't take a task for its UI thread")]
    PostTask,

    /// CEF took a task for its UI thread, but dropped it without running it.
    #[error("CEF dropped a task for its UI thread without running it")]
    TaskDropped,

    /// CEF created no browser for a new page.
    #[error("CEF failed to create a browser")]
    CreateBrowser,

    /// The browser has no main frame, which is the case once it is closed.
    #[error("The CEF browser has no main frame")]
    NoMainFrame,
}

/// `paths`, separated by commas.
fn display_paths(paths: &[PathBuf]) -> String {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    paths.join(", ")
}

/// What to check when CEF fails to initialize with a cache directory.
fn cache_dir_hint(cache_dir: Option<&std::path::Path>) -> String {
    cache_dir.map_or_else(String::new, |dir| {
        format!(
            ". Only one running process can use the cache directory `{}`, so check that no \
             other instance of the app is running",
            dir.display()
        )
    })
}

impl From<CefError> for crate::Error {
    fn from(err: CefError) -> Self {
        Self::backend(err)
    }
}
