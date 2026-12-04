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

/// The CEF build that the `cef` crate's bindings were made for, such as
/// `158.0.6+g23f1736+chromium-158.0.8127.89`.
fn cef_build() -> &'static str {
    std::ffi::CStr::from_bytes_with_nul(cef::sys::CEF_VERSION)
        .ok()
        .and_then(|build| build.to_str().ok())
        .unwrap_or_default()
}

/// The CEF version of [`cef_build`], such as `158.0.6`.
fn version() -> Option<&'static str> {
    let version = cef_build().split('+').next()?;
    (!version.is_empty()).then_some(version)
}

/// Where CEF for this build is, or gets installed, in the app's folder `cef_dir`.
fn versioned_dir(cef_dir: &Path) -> Option<PathBuf> {
    use std::env::consts::{ARCH, OS};
    Some(cef_dir.join(version()?).join(format!("cef_{OS}_{ARCH}")))
}

/// Finds the folder with CEF's files. See [`CefInitOptions::cef_dir`] for where we look.
pub fn find(options: &CefInitOptions, exe: &Path) -> Result<PathBuf, CefError> {
    let exe_dir = exe.parent().ok_or_else(|| CefError::NoExeDir {
        exe: exe.to_owned(),
    })?;
    let from_options = options
        .cef_dir
        .iter()
        .flat_map(|dir| [versioned_dir(dir), Some(dir.clone())]);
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
    let found = candidates
        .iter()
        .find(|dir| dir.join(cef::sys::LIBRARY_PATH).exists())
        .cloned();
    found.ok_or(CefError::NotFound {
        searched: candidates,
    })
}

/// Where `CEF_PATH` says CEF is, as a help for development.
///
/// The build's own copy of CEF in `target` doesn't count, so that the app finds CEF where it
/// would on a user's machine.
fn env_dir() -> Option<PathBuf> {
    let is_set = std::env::var_os("CEF_PATH").is_some() || std::env::var_os("FLATPAK").is_some();
    is_set.then(cef_dll_sys::get_cef_dir).flatten()
}

cfg_select! {
    feature = "cef-download" => {
        mod download;
        pub use download::{install, status};
    }
    _ => {
        /// No install can run without the `cef-download` feature, so there is never one to
        /// report.
        pub fn status() -> Option<CefInstallStatus> {
            None
        }
    }
}
