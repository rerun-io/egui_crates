//! Where CEF's files are on this machine, and the download that puts them there.
//!
//! The app starts without CEF. CEF for this build lives in
//! `<cef_dir>/<CEF version>/cef_<os>_<arch>`, where `cef_dir` is [`CefInitOptions::cef_dir`].
//! That is the layout that the `cef` crate uses for `CEF_PATH` at build time, so we also find
//! a CEF that the build put there.
//!
//! Nothing is downloaded unless the app calls [`install`].

use std::path::{Path, PathBuf};

use super::error::{CefError, CefInstallError};
use super::runtime::CefInitOptions;

/// Whether CEF is on this machine. See [`crate::cef_status`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum CefInstallStatus {
    /// CEF's files weren't found. A webview can't show a page until they are there.
    ///
    /// With the `cef-download` feature, `cef_install` downloads them.
    NotInstalled,

    /// `cef_install` is downloading and unpacking CEF.
    Installing {
        /// How many bytes of the download have arrived.
        downloaded: u64,

        /// The size of the download in bytes, once the server has told us.
        total: Option<u64>,
    },

    /// CEF's files are there.
    Installed,

    /// `cef_install` failed. Calling it again starts over.
    InstallFailed(CefInstallError),
}

impl CefInstallStatus {
    /// Whether CEF's files are there, so that a webview can show a page.
    pub fn is_installed(&self) -> bool {
        matches!(self, Self::Installed)
    }
}

/// The folders with a CEF of another version than the one this build needs. [`find`] skips
/// them, so that it finds the right CEF in a later place, or the app installs it.
#[expect(clippy::disallowed_types)] // egui's `Mutex` has no `const` constructor for a `static`.
static REJECTED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn lock_rejected() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    REJECTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Has [`find`] skip `dir`, which is a folder that it returned.
pub fn reject(dir: PathBuf) {
    lock_rejected().push(dir);
}

/// Where CEF for this build is, or gets installed, in the app's folder `cef_dir`:
/// `<cef_dir>/<CEF version>/cef_<os>_<arch>`.
///
/// The version is the one that the `cef` crate's bindings were made for, such as `158.0.7`.
fn versioned_dir(cef_dir: &Path) -> PathBuf {
    use std::env::consts::{ARCH, OS};
    let [major, minor, patch] = cef::sys::CefVersion::EXPECTED.cef;
    cef_dir
        .join(format!("{major}.{minor}.{patch}"))
        .join(format!("cef_{OS}_{ARCH}"))
}

/// Finds the folder with CEF's files. See [`CefInitOptions::cef_dir`] for where we look.
pub fn find(options: &CefInitOptions, exe: &Path) -> Result<PathBuf, CefError> {
    let exe_dir = exe.parent().ok_or_else(|| CefError::NoExeDir {
        exe: exe.to_owned(),
    })?;
    let from_options = options
        .cef_dir
        .iter()
        .flat_map(|dir| [versioned_dir(dir), dir.clone()])
        .map(Some);
    // In an app bundle on macOS, the framework is in `Contents/Frameworks`. That is
    // `../Frameworks` from the main executable in `Contents/MacOS`, and `../../..` from a
    // helper's executable in `Contents/Frameworks/<App> Helper.app/Contents/MacOS`.
    let next_to_exe = if cfg!(target_os = "macos") {
        [
            Some(exe_dir.join("../Frameworks")),
            Some(exe_dir.join("../../..")),
        ]
    } else {
        [Some(exe_dir.to_owned()), None]
    };
    // CEF needs absolute paths.
    let candidates: Vec<PathBuf> = from_options
        .chain(next_to_exe)
        .chain([env_dir()])
        .flatten()
        .filter_map(|dir| std::path::absolute(dir).ok())
        .collect();
    let rejected = lock_rejected();
    let found = candidates
        .iter()
        .find(|dir| !rejected.contains(dir) && dir.join(cef::sys::LIBRARY_PATH).exists())
        .cloned();
    found.ok_or(CefError::NotFound {
        searched: candidates,
    })
}

/// Where `CEF_PATH` says CEF is, as a help for development.
///
/// Without `CEF_PATH`, the `cef` crate may point at a CEF that the build downloaded into
/// `target`. That happens if another crate turns on its `build-download` feature. That one
/// doesn't count, so that the app finds CEF where it would on a user's machine.
fn env_dir() -> Option<PathBuf> {
    let is_set = std::env::var_os("CEF_PATH").is_some() || std::env::var_os("FLATPAK").is_some();
    is_set.then(cef::sys::get_cef_dir).flatten()
}

cfg_select! {
    feature = "cef-download" => {
        mod download;
        pub use download::{fail, install, status};
    }
    _ => {
        /// No install can run without the `cef-download` feature, so there is never one to
        /// report.
        pub fn status() -> Option<CefInstallStatus> {
            None
        }
    }
}
