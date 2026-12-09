//! Why CEF can't start, or can't do what a page asks of it.

use std::path::PathBuf;
use std::sync::Arc;

use crate::Url;

/// The bytes in a mebibyte (MiB).
const MIB: u64 = 1024 * 1024;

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
    /// is installed. As a `CefError`, it only shows up in the log of a helper process.
    #[error(
        "CEF isn't installed. Looked for `{}` in: {}",
        cef::sys::LIBRARY_PATH,
        display_paths(searched)
    )]
    NotFound {
        /// The folders that were searched.
        searched: Vec<PathBuf>,
    },

    /// The CEF library is there, but can't be loaded.
    ///
    /// A CEF of another version than the one this app was built for isn't an error. It is
    /// skipped, as if it wasn't there.
    #[error("{}{}", .0, load_hint(.0))]
    LoadLibrary(Arc<cef::sys::LoadError>),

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

/// Why `cef_install` failed. [`crate::CefInstallStatus::InstallFailed`] has it.
///
/// It is `Clone` because the app reads the status in every frame.
#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CefInstallError {
    /// There is no [`crate::Runtime`], whose options say where to install CEF.
    #[error(
        "CEF can't be installed without an `egui_webview::Runtime`. Create it with \
         `Runtime::new` first in `main`"
    )]
    NoRuntime,

    /// The app set no folder to install CEF in.
    #[error("Set `CefInitOptions::cef_dir` to the folder that CEF should be installed in")]
    NoCefDir,

    /// The build has the `cef-download-rustls-no-provider` feature, which brings no TLS
    /// `CryptoProvider`, and the app installed none.
    #[error(
        "CEF can't be downloaded without a TLS crypto provider. Install one with \
         `rustls::crypto::CryptoProvider::install_default` first in `main`"
    )]
    NoTlsProvider,

    /// The thread that installs CEF couldn't be started.
    #[error("Failed to start the thread that installs CEF: {0}")]
    Spawn(Arc<std::io::Error>),

    /// The thread that installs CEF ended without a result, so it panicked.
    #[error("The CEF install stopped unexpectedly. Try again")]
    Stopped,

    /// A file or folder of the install couldn't be created, written, renamed or removed.
    #[error("Failed to {action} `{}`: {err}", path.display())]
    Io {
        /// What was tried, as in "failed to {action}".
        action: &'static str,

        /// The file or folder.
        path: PathBuf,

        /// Why it failed.
        err: Arc<std::io::Error>,
    },

    /// The `CEF_DOWNLOAD_URL` environment variable isn't a URL.
    #[error("The environment variable `CEF_DOWNLOAD_URL` isn't a URL: {err}. Value: {value:?}")]
    DownloadUrlEnv {
        /// The value of the environment variable.
        value: String,

        /// Why it isn't a URL.
        err: url::ParseError,
    },

    /// The server didn't answer, or the connection broke.
    #[error("Failed to download CEF: {err}. URL: {url}")]
    Download {
        /// The URL of the archive.
        url: Url,

        /// Why it failed.
        err: Arc<dyn std::error::Error + Send + Sync>,
    },

    /// The server closed the connection before the whole archive had arrived.
    #[error(
        "The CEF download stopped after {} of {} MiB. Try again. URL: {url}",
        downloaded / MIB,
        total / MIB
    )]
    CutOff {
        /// The URL of the archive.
        url: Url,

        /// How many bytes arrived.
        downloaded: u64,

        /// The size of the archive in bytes.
        total: u64,
    },

    /// The archive isn't the one that this crate was built with.
    ///
    /// The SHA-1 of that archive is `cef::sys::ARCHIVE_SHA1`.
    #[error(
        "The CEF download is corrupt, or another file: its SHA-1 is {sha1}, expected {}. URL: \
         {url}",
        cef::sys::ARCHIVE_SHA1
    )]
    WrongSha1 {
        /// The URL of the archive.
        url: Url,

        /// The SHA-1 of what was downloaded.
        sha1: String,
    },

    /// The archive couldn't be read or unpacked.
    #[error("Failed to unpack CEF: {}", chain(.0.as_ref()))]
    Unpack(Arc<std::io::Error>),
}

/// `err` and what caused it. The `tar` crate keeps the cause, such as a full disk, out of
/// its own message.
fn chain(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(err) = source {
        text = format!("{text}: {err}");
        source = err.source();
    }
    text
}

/// `paths`, separated by commas.
fn display_paths(paths: &[PathBuf]) -> String {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    paths.join(", ")
}

/// What to do about a CEF that can't be loaded.
fn load_hint(err: &cef::sys::LoadError) -> &'static str {
    // CEF doesn't say why it can't load the framework. The usual reason is that the downloaded
    // framework isn't signed by the app's team.
    if cfg!(target_os = "macos") && matches!(err, cef::sys::LoadError::Library { .. }) {
        ". An app with the hardened runtime needs the \
         `com.apple.security.cs.disable-library-validation` entitlement to load a CEF that it \
         downloaded"
    } else {
        ""
    }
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
