//! CEF's process-wide initialization, the entry point of its helper processes, and its message
//! loop.
//!
//! On Linux and Windows, CEF runs its message loop on a thread of its own. See [`THREADED`]. On
//! macOS it can't, so egui's passes pump it there.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak, mpsc};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

// The `wrap_*` macros call `add_ref` from this trait.
use cef::rc::Rc as _;
use cef::{
    App, Browser, BrowserProcessHandler, CefString, ImplApp, ImplBrowserProcessHandler,
    ImplCommandLine as _, ImplFrame as _, ImplRenderProcessHandler, ImplTask, RenderProcessHandler,
    Task, WrapApp, WrapBrowserProcessHandler, WrapRenderProcessHandler, WrapTask, sys, wrap_app,
    wrap_browser_process_handler, wrap_render_process_handler, wrap_task,
};
use cef::{
    ImplDomnode as _, ImplListValue as _, ImplProcessMessage as _, ImplV8Context as _,
    ImplV8Handler, ImplV8Value as _, V8Handler, V8Value, WrapV8Handler, wrap_v8_handler,
};
use egui::Ui;
use tempfile::TempDir;

use super::context::Context;
use super::error::CefError;
#[cfg(feature = "cef-download")]
use super::error::CefInstallError;
use super::install::{self, CefInstallStatus};
use crate::{Error, Runtime, Url, runtime::Engine};

/// The name of the process message that brings the text of a page's
/// `window.ipc.postMessage(text)` from the render process to the browser process.
pub const IPC_MESSAGE: &str = "egui_webview_ipc";

/// The name of the process message that tells the browser process whether the element that
/// gained focus in a frame is editable. Its one argument is that bool.
pub const FOCUSED_NODE_MESSAGE: &str = "egui_webview_focused_node";

/// Whether CEF runs its message loop on a thread of its own, its UI thread.
///
/// CEF can do that on Linux and Windows. Then nothing has to pump CEF, and a page keeps running
/// while egui's thread is busy. CEF's handlers run on that thread, at the same time as egui's
/// pass. Calls into CEF from egui's thread come back at once, and take effect later.
///
/// On Linux, CEF's thread also runs `GLib`'s main loop, which Chromium needs to talk to the X11
/// or Wayland server. So a page can share the clipboard without help from us.
///
/// On macOS, CEF must run on the main thread, which is egui's. So egui's passes pump it. See
/// [`CefPlugin`].
pub const THREADED: bool = cfg!(any(target_os = "linux", target_os = "windows"));

/// The longest time between two calls to `cef::do_message_loop_work` while a webview exists and
/// egui pumps CEF.
///
/// With an external message pump, CEF schedules its work through
/// `on_schedule_message_pump_work`, but it can also have work pending that it didn't schedule.
pub const MAX_PUMP_DELAY: Duration = Duration::from_millis(100);

/// How long [`shutdown`] waits for the browsers to close.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Where CEF is in its life, which happens once per process.
#[expect(clippy::disallowed_types)] // egui's `Mutex` has no `const` constructor for a `static`.
static STATE: std::sync::Mutex<State> = std::sync::Mutex::new(State::Unchecked);

/// Whether the last owner timed out waiting for an asynchronous browser close.
static SHUTDOWN_PENDING: AtomicBool = AtomicBool::new(false);

/// Whether CEF is initialized and not shut down, so that egui's passes may pump its message loop.
static RUNNING: AtomicBool = AtomicBool::new(false);

/// The number of browsers that CEF created and hasn't closed yet.
static OPEN_BROWSERS: AtomicUsize = AtomicUsize::new(0);

/// The live pages, whose egui contexts [`wake`] repaints when CEF schedules work.
///
/// Weak, so that an egui context isn't kept alive after its last page is gone.
#[expect(clippy::disallowed_types)] // egui's `Mutex` has no `const` constructor for a `static`.
static PAGES: std::sync::Mutex<Vec<Weak<Context>>> = std::sync::Mutex::new(Vec::new());

/// The least severe messages that CEF (Chromium) writes to its log. See
/// [`CefInitOptions::log_severity`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum CefLogSeverity {
    /// Everything, also verbose messages.
    Verbose,

    /// Informational messages, and the levels above.
    Info,

    /// Warnings and errors.
    Warning,

    /// Errors. Chromium also logs some that an app can do nothing about, such as a failed DNS
    /// lookup of a server that a page asked for.
    #[default]
    Error,

    /// Only messages about crashes.
    Fatal,

    /// Nothing.
    Disable,
}

impl CefLogSeverity {
    fn to_cef(self) -> sys::cef_log_severity_t {
        use sys::cef_log_severity_t as Cef;
        match self {
            Self::Verbose => Cef::LOGSEVERITY_VERBOSE,
            Self::Info => Cef::LOGSEVERITY_INFO,
            Self::Warning => Cef::LOGSEVERITY_WARNING,
            Self::Error => Cef::LOGSEVERITY_ERROR,
            Self::Fatal => Cef::LOGSEVERITY_FATAL,
            Self::Disable => Cef::LOGSEVERITY_DISABLE,
        }
    }
}

/// Options for CEF that apply to the whole process. Pass them to [`Runtime::with_cef_options`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CefInitOptions {
    /// The directory of the browser profile: cookies, `localStorage`, the HTTP cache, and so on.
    ///
    /// With `Some`, the profile persists in this directory across restarts of the app. Only one
    /// running process can use a directory at a time.
    ///
    /// With `None`, the default, the profile lives in memory and nothing persists. CEF still
    /// needs a directory for some files. It gets a new one in the system's temporary directory,
    /// which is deleted when CEF shuts down.
    pub cache_dir: Option<PathBuf>,

    /// Whether CEF's helper processes run in Chromium's sandbox. The default is `false`.
    ///
    /// Without the sandbox, a page that exploits a bug in Chromium runs with the rights of the
    /// app's user. `true` needs the `cef-sandbox` feature. On Linux, it also needs unprivileged
    /// user namespaces or CEF's SUID `chrome-sandbox`. On macOS, the app must run from an app
    /// bundle with CEF's helper apps. Windows isn't supported. Where the sandbox can't work, CEF
    /// fails to start.
    pub sandbox: bool,

    /// The folder for CEF's files.
    ///
    /// The default is `egui_webview/cef` in the platform's cache folder: `~/.cache` on Linux,
    /// `~/Library/Caches` on macOS, and `%LOCALAPPDATA%` on Windows. Every app that keeps the
    /// default shares it, so CEF is only downloaded once for all of them. Each CEF version has
    /// its own subfolder, so apps with different versions don't get in each other's way.
    ///
    /// CEF is loaded when the first webview needs it, so the app starts without it. We look
    /// for it in these places:
    ///
    /// 1. `<cef_dir>/<CEF version>/cef_<os>_<arch>`, such as
    ///    `<cef_dir>/158.0.6/cef_linux_x86_64`. `cef_install` puts CEF there. It is also the
    ///    layout that the `cef` crate uses for `CEF_PATH` at build time.
    /// 2. `cef_dir` itself.
    /// 3. Next to the executable, or in the app bundle on macOS.
    /// 4. Where the `CEF_PATH` environment variable says, as a help for development.
    ///
    /// A place with a CEF of another version than the one this crate was built with is
    /// skipped. If that place is the first one, `cef_install` replaces the CEF in it.
    ///
    /// The CEF that the build downloads isn't searched for, so an app finds CEF where it would
    /// on a user's machine. But on Windows, and on Linux if `CEF_PATH` has a CEF at build
    /// time, the `cef` crate copies CEF's files into `target/<profile>`. A binary that runs
    /// from there finds them next to itself.
    ///
    /// `cef_install` needs this folder. With `None`, there is nowhere to install CEF.
    ///
    /// If CEF is in none of them, creating a webview fails with
    /// [`Error::CefNotInstalled`], and [`crate::cef_status`] is [`CefInstallStatus::NotInstalled`].
    pub cef_dir: Option<PathBuf>,

    /// The URL of the folder that `cef_install` downloads CEF from, such as
    /// `https://cdn.example.com/cef`. With `None`, the default, it is CEF's build server,
    /// `https://cef-builds.spotifycdn.com`.
    ///
    /// Use it to serve CEF from a server of your own. An app that you ship then doesn't
    /// depend on how long CEF's build server keeps a build.
    ///
    /// The archive is downloaded from `<download_url>/<archive name>`. The name is the one
    /// on CEF's build server, such as `cef_binary_158.0.6+…_linux64_minimal.tar.bz2`.
    ///
    /// Copy the file from CEF's build server as it is. Its SHA-1 is checked against the one
    /// that this crate was built with, so a file that was packed again is rejected.
    ///
    /// The `CEF_DOWNLOAD_URL` environment variable wins over this, so that whoever runs the
    /// app can still pick a mirror.
    pub download_url: Option<Url>,

    /// The least severe messages that CEF (Chromium) writes to stderr, from every one of its
    /// processes.
    ///
    /// The default is [`CefLogSeverity::Error`]. Raise it to [`CefLogSeverity::Fatal`] to hide
    /// the errors that the app can do nothing about, or lower it to find out why a page
    /// misbehaves.
    pub log_severity: CefLogSeverity,
}

impl Default for CefInitOptions {
    fn default() -> Self {
        Self {
            cache_dir: None,
            sandbox: false,
            cef_dir: dirs::cache_dir().map(|dir| dir.join("egui_webview").join("cef")),
            download_url: None,
            log_severity: CefLogSeverity::default(),
        }
    }
}

/// What [`crate::run_cef_subprocess`] found this process to be.
#[must_use]
#[derive(Debug)]
pub enum CefProcess {
    /// Chromium started this process as a CEF helper process, which has finished. Exit with
    /// `exit_code`.
    Helper {
        /// The exit code of the helper process.
        exit_code: i32,
    },

    /// This is the app's own process. Start the app, and keep the runtime until
    /// `eframe::run_native` returns.
    App(Runtime),
}

/// Where CEF is in its life.
enum State {
    /// [`run_subprocess`] hasn't run yet.
    Unchecked,

    /// CEF starts with these options when the first page needs it.
    Ready {
        options: CefInitOptions,

        /// CEF starts on the thread that created the [`Runtime`].
        thread: ThreadId,
    },

    Running {
        /// CEF shuts down on the thread that initialized it.
        thread: ThreadId,

        /// The cache directory that [`shutdown`] deletes, if it was made for this process.
        temp_dir: Option<TempDir>,
    },

    /// CEF failed to start, and can't be started again.
    Failed(CefError),

    /// CEF has shut down, and can't be started again.
    ShutDown,
}

/// Runs this process as a CEF helper process and exits, if Chromium started it as one. Otherwise
/// it returns the [`Runtime`]. See [`Runtime::with_cef_options`].
pub fn init(options: CefInitOptions) -> Runtime {
    match run_subprocess(options) {
        CefProcess::Helper { exit_code } => {
            #[expect(clippy::exit)] // A helper process has nothing of the app to unwind.
            std::process::exit(exit_code);
        }
        CefProcess::App(runtime) => runtime,
    }
}

/// Runs this process as a CEF helper process, if Chromium started it as one, and returns its exit
/// code. Otherwise it keeps `options` for when the first webview starts CEF.
///
/// This is [`Runtime::with_cef_options`] without the exit. Call it at the start of `main`:
///
/// ```no_run
/// let _runtime = match egui_webview::run_cef_subprocess(Default::default()) {
///     egui_webview::CefProcess::Helper { exit_code } => std::process::exit(exit_code),
///     egui_webview::CefProcess::App(runtime) => runtime,
/// };
/// // … run the app
/// ```
pub fn run_subprocess(options: CefInitOptions) -> CefProcess {
    let mut state = lock_state();
    if !matches!(*state, State::Unchecked) {
        drop(state); // `Runtime::start` may panic.
        return CefProcess::App(Runtime::start());
    }
    // The app itself doesn't load CEF here. That waits until the first webview needs it.
    if is_helper() {
        let exit_code = run_helper(&options).unwrap_or_else(|err| {
            log::error!("egui_webview: a CEF helper process failed to start: {err}");
            1
        });
        return CefProcess::Helper { exit_code };
    }

    *state = State::Ready {
        options,
        thread: std::thread::current().id(),
    };
    drop(state); // `Runtime::start` may panic.
    CefProcess::App(Runtime::start())
}

/// Runs this process as a CEF helper process, and returns its exit code.
fn run_helper(options: &CefInitOptions) -> Result<i32, CefError> {
    let args = cef::args::Args::new();
    // macOS helpers must enter the sandbox before loading the CEF framework.
    #[cfg(all(target_os = "macos", feature = "cef-sandbox"))]
    let _sandbox = helper_sandbox(options, &args)?;

    // The app loaded CEF before it started this helper, so the helper finds it in the same
    // place.
    load_library(options)?;
    let mut app = EguiApp::new(options.cache_dir.is_none());
    let exit_code = cef::execute_process(
        Some(args.as_main_args()),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    // CEF returns -1 for the browser process, which a process with `--type` never is.
    Ok(exit_code.max(0))
}

/// Whether Chromium launched this executable as a helper.
///
/// This is the test that `cef::execute_process` does itself: a process with a `--type` switch
/// is a helper, and one without is the browser process. See `CefMainRunner::RunAsHelperProcess`:
/// <https://github.com/chromiumembedded/cef/blob/8078/libcef/browser/main_runner.cc#L198-L202>
///
/// So an app can't take a `--type=…` argument of its own, with or without this function.
fn is_helper() -> bool {
    std::env::args_os().any(|arg| arg.as_encoded_bytes().starts_with(b"--type="))
}

/// Starts the sandbox in a helper process on macOS, if `options` ask for it. The sandbox lasts
/// until it is dropped.
#[cfg(all(target_os = "macos", feature = "cef-sandbox"))]
fn helper_sandbox(
    options: &CefInitOptions,
    args: &cef::args::Args,
) -> Result<Option<cef::sandbox::Sandbox>, CefError> {
    if !options.sandbox {
        return Ok(None);
    }
    // The path that `cef::sandbox::Sandbox::new` loads, which panics if it is missing.
    let exe = current_exe()?;
    let library = exe.parent().map(|dir| {
        dir.join("../../../Chromium Embedded Framework.framework/Libraries/libcef_sandbox.dylib")
    });
    if !library.is_some_and(|library| library.exists()) {
        return Err(CefError::SandboxedHelperOutsideBundle);
    }
    let mut sandbox = cef::sandbox::Sandbox::new();
    sandbox.initialize(args.as_main_args());
    Ok(Some(sandbox))
}

fn lock_state() -> std::sync::MutexGuard<'static, State> {
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Loads the CEF library, and selects the CEF API version that these bindings were generated
/// for. Both come before every other CEF call, and happen once per process.
///
/// Returns the folder with CEF's files.
fn load_library(options: &CefInitOptions) -> Result<&'static Path, CefError> {
    static CEF_DIR: OnceLock<PathBuf> = OnceLock::new();
    if let Some(dir) = CEF_DIR.get() {
        return Ok(dir);
    }
    let exe = current_exe()?;
    let dir = loop {
        let dir = install::find(options, &exe)?;
        // SAFETY: loading a library runs its start-up code. We trust the CEF that the app points
        // us at as much as one linked at build time.
        #[expect(unsafe_code)]
        let loaded = unsafe { sys::load_library(&dir.join(sys::LIBRARY_PATH)) };
        match loaded {
            Ok(()) => break dir,
            // A later place may have the right CEF. If none has, the app can install it.
            Err(err @ sys::LoadError::Version { .. }) => {
                log::warn!("egui_webview: skipping a CEF that this build can't use: {err}");
                install::reject(dir);
            }
            Err(err @ (sys::LoadError::Library { .. } | sys::LoadError::Function { .. })) => {
                return Err(CefError::LoadLibrary(Arc::new(err)));
            }
        }
    };
    // `load_library` checked that this is the CEF the bindings were made for, so it knows
    // their API version.
    _ = cef::api_hash(sys::CEF_API_VERSION_LAST, 0);
    Ok(CEF_DIR.get_or_init(|| dir))
}

/// Initializes CEF once per process, and has `ctx` run CEF's message loop work at the start of
/// each of its passes.
///
/// # Errors
/// [`Error::NoRuntime`] if no [`Runtime`] runs on this thread.
///
/// [`Error::CefNotInstalled`] if CEF's files aren't on this machine. A later call looks for
/// them again, so it works once the app has installed CEF.
///
/// [`Error::Backend`] with a [`CefError`] if CEF runs, or is to start, on another thread, if
/// the CEF library can't be loaded, if CEF fails to initialize, or if CEF has shut down. The
/// first such failure is kept, so later calls fail in the same way.
pub fn initialize(ctx: &egui::Context) -> Result<Engine, Error> {
    profiling::function_scope!();
    let engine = Runtime::engine()?;
    let mut state = lock_state();
    if let State::Ready { thread, .. } | State::Running { thread, .. } = &*state
        && *thread != std::thread::current().id()
    {
        return Err(CefError::WrongThread.into());
    }
    if let State::Ready { options, .. } = &*state {
        let options = options.clone();
        *state = match start(&options) {
            Ok(temp_dir) => {
                RUNNING.store(true, Ordering::Relaxed);
                State::Running {
                    thread: std::thread::current().id(),
                    temp_dir,
                }
            }
            // Stay ready, so that the next webview tries again after the app installed CEF.
            Err(CefError::NotFound { searched }) => {
                return Err(Error::CefNotInstalled { searched });
            }
            Err(err) => State::Failed(err),
        };
    }
    let err = match &*state {
        State::Running { .. } => {
            // egui ignores a second plugin of the same type.
            ctx.add_plugin(CefPlugin);
            return Ok(engine);
        }
        // CEF starts its helper processes from this executable. Refuse to start them before the
        // app has shown that its `main` handles being one.
        State::Unchecked | State::Ready { .. } => CefError::NoRuntimeInMain,
        State::Failed(err) => err.clone(),
        State::ShutDown => CefError::ShutDown,
    };
    Err(err.into())
}

/// Whether CEF's files are on this machine.
///
/// CEF isn't loaded before the first webview needs it, and the app starts without it. Use
/// this to ask the user before you call `cef_install`, or to show its progress.
pub fn status() -> CefInstallStatus {
    let state = lock_state();
    let default_options;
    let options = match &*state {
        // Without a `Runtime`, look where one with the default options would.
        State::Unchecked => {
            default_options = CefInitOptions::default();
            &default_options
        }
        State::Ready { options, .. } => options,
        // CEF was found. If it failed to start, the webview shows why.
        State::Running { .. } | State::Failed(_) | State::ShutDown => {
            return CefInstallStatus::Installed;
        }
    };
    // A running or failed install says more than whether the files are there.
    if let Some(status) = install::status()
        && !status.is_installed()
    {
        return status;
    }
    let found = std::env::current_exe().is_ok_and(|exe| install::find(options, &exe).is_ok());
    if found {
        CefInstallStatus::Installed
    } else {
        CefInstallStatus::NotInstalled
    }
}

/// Downloads CEF and installs it into [`CefInitOptions::cef_dir`], on a new thread. It does
/// nothing if CEF is already installed, or while an install is running.
///
/// It needs the [`Runtime`], and its [`CefInitOptions::cef_dir`], which is set by default.
/// Without them the install fails, and [`crate::cef_install_ui`] says why in place of its
/// download button.
///
/// The download is the archive of the CEF build that this crate was built with. It comes from
/// CEF's build server, or from [`CefInitOptions::download_url`]. Its SHA-1 is checked before
/// anything uses it.
///
/// Follow the install with [`status`]. `ctx` is repainted when the status changes. Once it is
/// [`CefInstallStatus::Installed`], new webviews work, and a [`crate::WebView`] that was waiting for
/// CEF shows its page.
///
/// Only call this after the user agreed to the download.
#[cfg(feature = "cef-download")]
pub fn install(ctx: &egui::Context) {
    if status().is_installed() {
        return;
    }
    match install_target() {
        Ok(Some((cef_dir, download_url))) => install::install(ctx, cef_dir, download_url),
        Ok(None) => {}
        Err(err) => install::fail(ctx, err),
    }
}

/// The size in bytes of the archive that [`install()`] downloads.
///
/// Show it before the user agrees to the download.
#[cfg(feature = "cef-download")]
pub fn download_size() -> u64 {
    cef::sys::ARCHIVE_SIZE
}

/// Why [`install()`] can't install CEF, if it can't.
#[cfg(feature = "cef-download")]
pub fn can_install() -> Result<(), CefInstallError> {
    install_target().map(|_| ())
}

/// The folder that [`install()`] installs CEF in, and the URL that it downloads CEF from. Both
/// are from the options of the [`Runtime`].
///
/// `None` if CEF was found, so that there is nothing to install.
#[cfg(feature = "cef-download")]
fn install_target() -> Result<Option<(PathBuf, Option<Url>)>, CefInstallError> {
    match &*lock_state() {
        State::Unchecked => Err(CefInstallError::NoRuntime),
        State::Ready { options, .. } => {
            let cef_dir = options.cef_dir.clone().ok_or(CefInstallError::NoCefDir)?;
            Ok(Some((cef_dir, options.download_url.clone())))
        }
        State::Running { .. } | State::Failed(_) | State::ShutDown => Ok(None),
    }
}

/// Initializes CEF with `options`. Returns the cache directory to delete at shutdown, if any.
fn start(options: &CefInitOptions) -> Result<Option<TempDir>, CefError> {
    let exe = current_exe()?;
    check_sandbox(options.sandbox, &exe)?;
    let cef_dir = load_library(options)?;

    let mut settings = cef::Settings {
        windowless_rendering_enabled: 1,
        multi_threaded_message_loop: i32::from(THREADED),
        external_message_pump: i32::from(!THREADED),
        // CEF's SIGINT and SIGTERM handlers terminate `NSApp` from inside
        // `cef::do_message_loop_work`, which makes winit panic on its re-entered event handler.
        // Signals belong to the app.
        disable_signal_handlers: 1,
        no_sandbox: i32::from(!options.sandbox),
        log_severity: options.log_severity.to_cef().into(),
        ..Default::default()
    };
    // In a sandboxed app bundle on macOS, CEF finds the helper apps by itself.
    if !options.sandbox || !cfg!(target_os = "macos") {
        settings.browser_subprocess_path = exe.to_string_lossy().as_ref().into();
    }
    let temp_dir = if let Some(dir) = &options.cache_dir {
        // CEF needs an absolute path, and the profile in `cache_path` to persist it.
        let dir = std::path::absolute(dir).map_err(|err| CefError::CacheDir {
            dir: dir.clone(),
            err: Arc::new(err),
        })?;
        settings.root_cache_path = dir.to_string_lossy().as_ref().into();
        settings.cache_path = dir.to_string_lossy().as_ref().into();
        None
    } else {
        // Without a `cache_path`, the profile lives in memory.
        let dir = temp_cache_dir().map_err(|err| CefError::TempCacheDir(Arc::new(err)))?;
        settings.root_cache_path = dir.path().to_string_lossy().as_ref().into();
        Some(dir)
    };
    resource_paths(cef_dir, &exe, &mut settings);

    // CEF keeps pointers into the arguments for the life of the process.
    let args = Box::leak(Box::new(cef::args::Args::new()));
    let mut app = EguiApp::new(options.cache_dir.is_none());
    if cef::initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    ) == 1
    {
        Ok(temp_dir)
    } else {
        Err(CefError::Initialize {
            exit_code: cef::get_exit_code(),
            cache_dir: options.cache_dir.clone(),
        })
    }
}

/// The path of this process's executable.
fn current_exe() -> Result<PathBuf, CefError> {
    std::env::current_exe().map_err(|err| CefError::CurrentExe(Arc::new(err)))
}

/// Fails if `sandbox` asks for the sandbox, and it can't work here.
fn check_sandbox(sandbox: bool, exe: &Path) -> Result<(), CefError> {
    if !sandbox {
        return Ok(());
    }
    if !cfg!(feature = "cef-sandbox") {
        return Err(CefError::SandboxNeedsFeature);
    }
    cfg_select! {
        windows => {
            _ = exe;
            Err(CefError::SandboxOnWindows)
        }
        target_os = "macos" => {
            if in_app_bundle(exe) {
                Ok(())
            } else {
                Err(CefError::SandboxNeedsAppBundle)
            }
        }
        _ => {
            _ = exe;
            Ok(())
        }
    }
}

/// Whether `exe` is the main executable of an app bundle, which has a `Frameworks` folder.
#[cfg(target_os = "macos")]
fn in_app_bundle(exe: &Path) -> bool {
    exe.parent()
        .is_some_and(|dir| dir.join("../Frameworks").exists())
}

/// Whether `cef_dir` is the `Frameworks` folder of the app bundle that `exe` is the main
/// executable of.
#[cfg(target_os = "macos")]
fn is_bundle_frameworks(cef_dir: &Path, exe: &Path) -> bool {
    let frameworks = exe
        .parent()
        .and_then(|dir| dir.join("../Frameworks").canonicalize().ok());
    frameworks.is_some() && frameworks == cef_dir.canonicalize().ok()
}

/// Shuts CEF down, if it runs. Called when the [`Runtime`] and the last webview are dropped.
///
/// If closing takes longer than [`SHUTDOWN_TIMEOUT`], a later pass of egui finishes shutdown.
/// The temporary cache directory is deleted after shutdown. CEF can't start again in this process.
pub fn shutdown() {
    profiling::function_scope!();
    let mut state = lock_state();
    let this_thread = std::thread::current().id();
    // CEF belongs to the thread that created the first `Runtime`. Dropping the runtime of
    // another thread leaves CEF alone.
    if let State::Ready { thread, .. } | State::Running { thread, .. } = &*state
        && *thread != this_thread
    {
        return;
    }
    let State::Running { temp_dir, .. } = &mut *state else {
        // CEF never started, so there is nothing to shut down. It can't start later either.
        *state = State::ShutDown;
        return;
    };

    // Closing a browser takes a few turns of the message loop. CEF's own thread runs them, or we
    // do.
    let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
    while 0 < OPEN_BROWSERS.load(Ordering::Relaxed) {
        if deadline < Instant::now() {
            log::warn!(
                "egui_webview: deferring CEF shutdown until {} browsers finish closing",
                OPEN_BROWSERS.load(Ordering::Relaxed)
            );
            SHUTDOWN_PENDING.store(true, Ordering::Relaxed);
            return;
        }
        if !THREADED {
            cef::do_message_loop_work();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    RUNNING.store(false, Ordering::Relaxed);
    cef::shutdown();
    let temp_dir = temp_dir.take();
    *state = State::ShutDown;

    if let Some(dir) = temp_dir
        && let Err(err) = dir.close()
    {
        log::warn!("egui_webview: failed to delete temporary CEF cache: {err}");
    }
}

/// Counts a browser that CEF created. Call from `on_after_created`.
pub fn browser_opened() {
    OPEN_BROWSERS.fetch_add(1, Ordering::Relaxed);
}

/// Counts a browser that CEF closed. Call from `on_before_close`.
pub fn browser_closed() {
    let was_last = OPEN_BROWSERS.fetch_sub(1, Ordering::Relaxed) == 1;
    if was_last && SHUTDOWN_PENDING.load(Ordering::Relaxed) {
        // The next pass finishes the shutdown. The closing page's context is still alive.
        wake(Duration::ZERO);
    }
}

/// Has [`wake`] repaint the egui context of `page` while the page lives.
pub fn register_page(page: &Arc<Context>) {
    let mut pages = lock_pages();
    pages.retain(|page| 0 < page.strong_count());
    pages.push(Arc::downgrade(page));
}

fn lock_pages() -> std::sync::MutexGuard<'static, Vec<Weak<Context>>> {
    PAGES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A new cache directory for this process, so that two running instances of an app don't share
/// one. [`shutdown`] deletes it.
fn temp_cache_dir() -> std::io::Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("egui_webview_");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

/// Points CEF at its resources in `cef_dir`.
fn resource_paths(cef_dir: &Path, exe: &Path, settings: &mut cef::Settings) {
    cfg_select! {
        target_os = "macos" => {
            // CEF only looks for its framework in the app bundle. An app bundle that ships
            // without CEF loads it from `cef_dir`, so CEF needs to be told.
            if !is_bundle_frameworks(cef_dir, exe) {
                settings.framework_dir_path = cef_dir
                    .join("Chromium Embedded Framework.framework")
                    .to_string_lossy()
                    .as_ref()
                    .into();
            }
        }
        _ => {
            // If CEF is next to the executable, this is where CEF looks by itself.
            _ = exe;
            settings.resources_dir_path = cef_dir.to_string_lossy().as_ref().into();
            settings.locales_dir_path = cef_dir.join("locales").to_string_lossy().as_ref().into();
        }
    }
}

/// An egui plugin that runs CEF's message loop work at the start of every pass, unless CEF
/// runs it on its own thread.
struct CefPlugin;

impl egui::Plugin for CefPlugin {
    fn debug_name(&self) -> &'static str {
        "egui_webview::cef"
    }

    fn on_begin_pass(&mut self, _ui: &mut Ui) {
        if RUNNING.load(Ordering::Relaxed) {
            if !THREADED {
                profiling::scope!("cef::do_message_loop_work");
                cef::do_message_loop_work();
            }
            if SHUTDOWN_PENDING.load(Ordering::Relaxed)
                && OPEN_BROWSERS.load(Ordering::Relaxed) == 0
            {
                SHUTDOWN_PENDING.store(false, Ordering::Relaxed);
                shutdown();
            }
        }
    }
}

/// What [`on_ui_thread`] runs.
type Job = Box<dyn FnOnce() + Send>;

wrap_task! {
    struct JobTask {
        // The macro clones the task, and CEF runs a task through `&self`.
        job: Arc<egui::mutex::Mutex<Option<Job>>>,
    }

    impl Task {
        fn execute(&self) {
            if let Some(job) = self.job.lock().take() {
                job();
            }
        }
    }
}

/// Runs `job` on CEF's UI thread, and doesn't wait for it.
///
/// Use it for the few CEF calls that only work on that thread. Most calls work on any thread.
/// Where egui's passes pump CEF, egui's thread is the UI thread, and `job` runs right away.
///
/// # Errors
/// [`CefError::PostTask`] if CEF doesn't take the task, such as once it shuts down. `job` is
/// dropped then.
pub fn on_ui_thread(job: impl FnOnce() + Send + 'static) -> Result<(), CefError> {
    let ui_thread = sys::cef_thread_id_t::TID_UI.into();
    if cef::currently_on(ui_thread) == 1 {
        job();
        return Ok(());
    }
    let job: Job = Box::new(job);
    let mut task = JobTask::new(Arc::new(egui::mutex::Mutex::new(Some(job))));
    if cef::post_task(ui_thread, Some(&mut task)) == 1 {
        Ok(())
    } else {
        Err(CefError::PostTask)
    }
}

/// Runs `job` on CEF's UI thread, and waits for what it returns.
///
/// Don't hold a lock that a CEF handler takes while you call this. The handlers run on the
/// thread this waits for.
///
/// # Errors
/// [`CefError::PostTask`] if CEF doesn't take the task, and [`CefError::TaskDropped`] if it
/// drops the task without running it.
pub fn wait_on_ui_thread<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, CefError> {
    profiling::function_scope!();
    let (sender, receiver) = mpsc::channel();
    // `receiver` lives until `job` has run or is dropped, so the send can't fail.
    on_ui_thread(move || {
        sender.send(job()).ok();
    })?;
    // If CEF drops the job, it drops the sender with it, and this returns.
    receiver
        .recv()
        .map_err(|mpsc::RecvError| CefError::TaskDropped)
}

/// Requests a repaint of the egui context of every page in [`PAGES`] after `delay`, so that its
/// next pass runs CEF's message loop work. Forgets the pages that are gone.
fn wake(delay: Duration) {
    lock_pages().retain(|page| {
        let page = page.upgrade();
        if let Some(page) = &page {
            page.egui_ctx.request_repaint_after(delay);
        }
        page.is_some()
    });
}

/// Turns a Chromium feature off, and keeps the features that the command line already turns off.
fn disable_feature(command_line: &cef::CommandLine, feature: &str) {
    let name = CefString::from("disable-features");
    let mut features = CefString::from(&command_line.switch_value(Some(&name))).to_string();
    if !features.is_empty() {
        features.push(',');
    }
    features.push_str(feature);
    command_line.append_switch_with_value(Some(&name), Some(&features.as_str().into()));
}

wrap_app! {
    struct EguiApp {
        ephemeral_profile: bool,
    }

    impl App {
        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefString>,
            command_line: Option<&mut cef::CommandLine>,
        ) {
            let Some(command_line) = command_line else {
                return;
            };
            let is_browser = process_type.is_none_or(|t| t.to_string().is_empty());
            if !is_browser {
                return;
            }
            // An in-memory profile has no cookies to encrypt on disk.
            if cfg!(target_os = "macos") && self.ephemeral_profile {
                command_line.append_switch(Some(&"use-mock-keychain".into()));
            }
            // Pick the Ozone platform, unless the command line picks one.
            #[cfg(target_os = "linux")]
            if command_line.has_switch(Some(&"ozone-platform".into())) == 0 {
                // Like winit, take an empty variable as not set.
                let is_set =
                    |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
                // Use X11 when there is an X server, also in a Wayland session, where it is
                // XWayland.
                //
                // Wayland only lets the focused app use the clipboard. CEF has its own
                // connection to the compositor, and without a window it never has focus. So a
                // copy in a page never reaches other apps, and a paste gets the page's own last
                // copy. Over X11 both work.
                //
                // The page is drawn and gets its input through us, not through that connection.
                //
                // TODO(lucasmerlin): use Wayland again when CEF can share the app's Wayland
                // connection:
                // https://github.com/chromiumembedded/cef/issues/4341
                // https://github.com/chromiumembedded/cef/pull/4233
                let platform = if !is_set("DISPLAY") && is_set("WAYLAND_DISPLAY") {
                    "wayland"
                } else {
                    "x11"
                };
                command_line.append_switch_with_value(
                    Some(&"ozone-platform".into()),
                    Some(&platform.into()),
                );
            }
            // On Wayland with fractional scaling, Chromium ignores the device scale factor from
            // `screen_info` and renders a windowless browser at 1 pixel per point. A windowless
            // browser has no Wayland surface to scale, so it loses nothing without the feature.
            if cfg!(target_os = "linux") {
                disable_feature(command_line, "WaylandFractionalScaleV1");
            }
            // The media router looks for devices to cast a page to, and we have no UI for
            // casting. When it starts, it reads the name of the Wi-Fi network. Windows 11 counts
            // that as using the location, and asks the user to let the app access it.
            if cfg!(target_os = "windows") {
                disable_feature(command_line, "MediaRouter");
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(EguiBrowserProcessHandler::new())
        }

        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(EguiRenderProcessHandler::new())
        }
    }
}

wrap_browser_process_handler! {
    struct EguiBrowserProcessHandler {}

    impl BrowserProcessHandler {
        /// Called by CEF, on any thread, to schedule message loop work after `delay_ms`. CEF
        /// only calls it while egui pumps it.
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            wake(Duration::from_millis(delay_ms.max(0).unsigned_abs()));
        }
    }
}

wrap_render_process_handler! {
    struct EguiRenderProcessHandler {}

    impl RenderProcessHandler {
        /// Defines `window.ipc.postMessage(text)` in the main frame's JavaScript context, before
        /// the page's scripts run. Subframes don't get it, because they can come from any origin.
        fn on_context_created(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut cef::Frame>,
            context: Option<&mut cef::V8Context>,
        ) {
            if frame.is_none_or(|frame| frame.is_main() == 0) {
                return;
            }
            let Some(global) = context.and_then(|context| context.global()) else {
                return;
            };
            let mut handler = EguiIpcHandler::new();
            let post_message =
                cef::v8_value_create_function(Some(&"postMessage".into()), Some(&mut handler));
            let (Some(mut post_message), Some(mut ipc)) =
                (post_message, cef::v8_value_create_object(None, None))
            else {
                return;
            };
            // Read-only and non-deletable, so that the page can't replace them.
            let fixed = sys::cef_v8_propertyattribute_t(
                sys::cef_v8_propertyattribute_t::V8_PROPERTY_ATTRIBUTE_READONLY.0
                    | sys::cef_v8_propertyattribute_t::V8_PROPERTY_ATTRIBUTE_DONTDELETE.0,
            );
            ipc.set_value_bykey(Some(&"postMessage".into()), Some(&mut post_message), fixed.into());
            global.set_value_bykey(Some(&"ipc".into()), Some(&mut ipc), fixed.into());
        }

        /// Tells the browser process in a [`FOCUSED_NODE_MESSAGE`] whether the element that
        /// gained focus in `frame` is editable. `node` is `None` when no element has focus.
        fn on_focused_node_changed(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut cef::Frame>,
            node: Option<&mut cef::Domnode>,
        ) {
            let editable = node.is_some_and(|node| node.is_editable() != 0);
            let message = cef::process_message_create(Some(&FOCUSED_NODE_MESSAGE.into()));
            if let (Some(frame), Some(mut message)) = (frame, message) {
                if let Some(arguments) = message.argument_list() {
                    arguments.set_bool(0, editable.into());
                }
                frame.send_process_message(
                    sys::cef_process_id_t::PID_BROWSER.into(),
                    Some(&mut message),
                );
            }
        }
    }
}

wrap_v8_handler! {
    struct EguiIpcHandler {}

    impl V8Handler {
        /// Implements `window.ipc.postMessage(text)` by sending `text` in an [`IPC_MESSAGE`] from
        /// the calling frame to the browser process. Throws a JavaScript exception if `text` isn't
        /// a string.
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            exception: Option<&mut CefString>,
        ) -> ::std::os::raw::c_int {
            let text = arguments
                .and_then(|arguments| arguments.first())
                .and_then(Option::as_ref)
                .filter(|value| value.is_string() == 1)
                .map(|value| CefString::from(&value.string_value()));
            let Some(text) = text else {
                if let Some(exception) = exception {
                    // `try_set` writes into CEF's string. Assigning would only replace the
                    // local wrapper.
                    exception.try_set("ipc.postMessage takes a string");
                }
                return 1;
            };
            let frame = cef::v8_context_get_current_context().and_then(|context| context.frame());
            let message = cef::process_message_create(Some(&IPC_MESSAGE.into()));
            if let (Some(frame), Some(mut message)) = (frame, message) {
                if let Some(arguments) = message.argument_list() {
                    arguments.set_string(0, Some(&text));
                }
                frame.send_process_message(
                    sys::cef_process_id_t::PID_BROWSER.into(),
                    Some(&mut message),
                );
            }
            1
        }
    }
}
