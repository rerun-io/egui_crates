//! Where CEF's files are on this machine, and the download that puts them there.
//!
//! The app starts without CEF. It gives us a folder in [`CefInitOptions::cef_dir`], and CEF for
//! this build lives in `<cef_dir>/<CEF version>/cef_<os>_<arch>`. That is the layout that the
//! `cef` crate uses for `CEF_PATH` at build time, so we also find a CEF that the build put
//! there.
//!
//! Nothing is downloaded unless the app calls [`install`].

use std::path::{Path, PathBuf};

use super::error::{CefError, CefInstallError};
use super::runtime::CefInitOptions;

/// The archive with the CEF build that the `cef` crate's bindings were made for, such as
/// `cef_binary_156.0.26+g8ea0c73+chromium-156.0.8078.88_linux64_minimal.tar.bz2`.
///
/// Empty if the build didn't know the archive.
const ARCHIVE: &str = env!("EGUI_WEBVIEW_CEF_ARCHIVE");

/// The SHA-1 of [`ARCHIVE`], as CEF's build server published it when this crate was built.
#[cfg(feature = "cef-download")]
const ARCHIVE_SHA1: &str = env!("EGUI_WEBVIEW_CEF_SHA1");

/// The CEF library, as a path inside the CEF folder. A folder that has this file has CEF.
pub const LIBRARY: &str = cfg_select! {
    target_os = "macos" => { "Chromium Embedded Framework.framework/Chromium Embedded Framework" }
    target_os = "linux" => { "libcef.so" }
    _ => { "libcef.dll" }
};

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
        .chain([build_dir(exe)])
        .flatten()
        .filter_map(|dir| std::path::absolute(dir).ok())
        .collect();
    let found = candidates
        .iter()
        .find(|dir| dir.join(LIBRARY).exists())
        .cloned();
    found.ok_or(CefError::NotFound {
        searched: candidates,
    })
}

/// Where the `cef` crate put CEF at build time, or where `CEF_PATH` says it is. This helps
/// during development. `exe` is this executable.
fn build_dir(exe: &Path) -> Option<PathBuf> {
    let dir = cef_dll_sys::get_cef_dir()?;
    // Whoever runs the app sets these, so we take their word for it.
    if std::env::var_os("CEF_PATH").is_some() || std::env::var_os("FLATPAK").is_some() {
        return Some(dir);
    }
    // Otherwise `dir` is the build's own copy. Its path is the one it had on the machine that
    // built the app. On a user's machine, someone else could create that path and put their
    // own library there, and we would load it. So only use it for a build that runs where it
    // was built.
    let exe = exe.canonicalize().ok()?;
    is_in_build_of(&exe, &dir).then_some(dir)
}

/// Whether `exe` is in the `target` folder of the build that put CEF in `cef_dir`.
///
/// `cef_dir` is `<target>/<profile>/build/cef-dll-sys-<hash>/out/cef_<os>_<arch>`, and the
/// build's executables are in `<target>/<profile>` and its subfolders.
fn is_in_build_of(exe: &Path, cef_dir: &Path) -> bool {
    let build = cef_dir
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"));
    build
        .and_then(Path::parent)
        .is_some_and(|profile| exe.starts_with(profile))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builds_cef_is_only_for_executables_in_its_target_folder() {
        let cef_dir =
            Path::new("/code/app/target/debug/build/cef-dll-sys-1a2b/out/cef_linux_x86_64");
        let in_build = |exe: &str| is_in_build_of(Path::new(exe), cef_dir);
        assert!(in_build("/code/app/target/debug/app"));
        assert!(in_build("/code/app/target/debug/examples/minimal"));
        assert!(in_build("/code/app/target/debug/deps/app-3c4d"));
        // Another profile has its own copy.
        assert!(!in_build("/code/app/target/release/app"));
        assert!(!in_build("/usr/bin/app"));
        // A folder that isn't laid out like a build's.
        assert!(!is_in_build_of(
            Path::new("/opt/cef/app"),
            Path::new("/opt/cef")
        ));
    }
}
