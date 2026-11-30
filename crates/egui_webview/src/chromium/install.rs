//! Where CEF's files are on this machine, and the download that puts them there.
//!
//! The app starts without CEF. It gives us a folder in [`CefInitOptions::cef_dir`], and CEF for
//! this build lives in `<cef_dir>/<CEF version>/cef_<os>_<arch>`. That is the layout that the
//! `cef` crate uses for `CEF_PATH` at build time, so the two can share a folder.
//!
//! Nothing is downloaded unless the app calls [`install`].

use std::path::{Path, PathBuf};

use super::runtime::CefInitOptions;

/// The archive with the CEF build that the `cef` crate's bindings were made for, such as
/// `cef_binary_156.0.26+g8ea0c73+chromium-156.0.8078.88_linux64_minimal.tar.bz2`.
///
/// Empty if the build didn't know the archive.
const ARCHIVE: &str = env!("EGUI_WEBVIEW_CEF_ARCHIVE");

/// The SHA-1 of [`ARCHIVE`], as CEF's build server published it when this crate was built.
#[cfg(feature = "cef-download")]
const ARCHIVE_SHA1: &str = env!("EGUI_WEBVIEW_CEF_SHA1");

/// The file in the folder with CEF's files that tells us CEF is there.
#[cfg(target_os = "macos")]
pub const LIBRARY: &str = "Chromium Embedded Framework.framework/Chromium Embedded Framework";

/// The file in the folder with CEF's files that tells us CEF is there.
#[cfg(target_os = "linux")]
pub const LIBRARY: &str = "libcef.so";

/// The file in the folder with CEF's files that tells us CEF is there.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub const LIBRARY: &str = "libcef.dll";

/// Whether CEF is on this machine. See [`crate::cef_status`].
#[derive(Clone, Debug, PartialEq, Eq)]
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

    /// `cef_install` failed, with this message. Calling it again starts over.
    InstallFailed(String),
}

/// The CEF version in [`ARCHIVE`], such as `156.0.26`.
fn version() -> Option<&'static str> {
    let version = ARCHIVE.strip_prefix("cef_binary_")?.split('+').next()?;
    (!version.is_empty()).then_some(version)
}

/// Where CEF for this build is, or gets installed, in the app's folder `cef_dir`.
fn versioned_dir(cef_dir: &Path) -> Option<PathBuf> {
    use std::env::consts::{ARCH, OS};
    Some(cef_dir.join(version()?).join(format!("cef_{OS}_{ARCH}")))
}

/// Finds the folder with CEF's files. See [`CefInitOptions::cef_dir`] for where we look.
pub fn find(options: &CefInitOptions, exe: &Path) -> Result<PathBuf, String> {
    let exe_dir = exe.parent().ok_or("no executable directory")?;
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
        .chain([cef::sys::get_cef_dir()])
        .flatten()
        .filter_map(|dir| std::path::absolute(dir).ok())
        .collect();
    if let Some(dir) = candidates.iter().find(|dir| dir.join(LIBRARY).exists()) {
        return Ok(dir.clone());
    }
    let searched: Vec<String> = candidates
        .iter()
        .map(|dir| dir.display().to_string())
        .collect();
    Err(format!(
        "CEF isn't installed. Looked for `{LIBRARY}` in: {}",
        searched.join(", ")
    ))
}

#[cfg(feature = "cef-download")]
pub use download::{install, status};

/// Without the `cef-download` feature, nothing installs CEF, so it is there or it isn't.
#[cfg(not(feature = "cef-download"))]
pub fn status() -> Option<CefInstallStatus> {
    None
}

#[cfg(feature = "cef-download")]
mod download;
