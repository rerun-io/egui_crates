//! Downloads CEF and unpacks it into the app's folder, when the app asks for it.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::super::error::CefInstallError;
use super::{CefInstallStatus, lock_rejected, versioned_dir};
use crate::Url;

/// CEF's build server, which the `cef` crate also downloads from at build time.
const DOWNLOAD_URL: &str = "https://cef-builds.spotifycdn.com";

/// The environment variable that says where to download CEF from. The `cef` crate also reads it
/// at build time.
const DOWNLOAD_URL_ENV: &str = "CEF_DOWNLOAD_URL";

/// How long the server may take to connect, to answer, and to send the next piece of the
/// download. Without a limit, a connection that dies silently would leave the install waiting
/// forever.
const TIMEOUT: Duration = Duration::from_secs(30);

/// What [`install`] is doing. `None` until it is called.
#[expect(clippy::disallowed_types)] // egui's `Mutex` has no `const` constructor.
static INSTALL: std::sync::Mutex<Option<CefInstallStatus>> = std::sync::Mutex::new(None);

fn lock_install() -> std::sync::MutexGuard<'static, Option<CefInstallStatus>> {
    INSTALL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What [`install`] is doing, if it was called in this process.
pub fn status() -> Option<CefInstallStatus> {
    lock_install().clone()
}

/// Downloads CEF into `cef_dir` on a new thread, unless a download is already running.
/// `ctx` is repainted while it runs, and when it is done.
///
/// `download_url` is [`crate::CefInitOptions::download_url`].
pub fn install(ctx: &egui::Context, cef_dir: PathBuf, download_url: Option<Url>) {
    {
        let mut install = lock_install();
        // An earlier install that finished doesn't stop a new one. The files may be gone
        // again, and if they are still there, `run` returns right away.
        if matches!(*install, Some(CefInstallStatus::Installing { .. })) {
            return;
        }
        *install = Some(CefInstallStatus::Installing {
            downloaded: 0,
            total: None,
        });
    }
    let spawned = std::thread::Builder::new()
        .name("egui_webview_cef_install".to_owned())
        .spawn({
            let ctx = ctx.clone();
            move || {
                let mut finish = Finish { ctx, result: None };
                let result = run(&cef_dir, download_url, &finish.ctx);
                if let Err(err) = &result {
                    log::warn!("egui_webview: failed to install CEF: {err}");
                }
                finish.result = Some(result);
            }
        });
    if let Err(err) = spawned {
        fail(ctx, CefInstallError::Spawn(Arc::new(err)));
    }
}

/// Stores `err` as the result of an install that couldn't start, and repaints `ctx`, so that
/// the app shows it.
pub fn fail(ctx: &egui::Context, err: CefInstallError) {
    *lock_install() = Some(CefInstallStatus::InstallFailed(err));
    ctx.request_repaint();
}

/// Stores the result of the install when the install thread ends, and repaints, so that the
/// app shows it.
///
/// It does that when it is dropped, so that a thread that panicked also stores a result. The
/// status would otherwise stay `Installing` forever, and nothing could start a new install.
struct Finish {
    ctx: egui::Context,

    /// What [`run`] returned. `None` if it panicked.
    result: Option<Result<(), CefInstallError>>,
}

impl Drop for Finish {
    fn drop(&mut self) {
        let status = match self.result.take() {
            Some(Ok(())) => CefInstallStatus::Installed,
            Some(Err(err)) => CefInstallStatus::InstallFailed(err),
            None => CefInstallStatus::InstallFailed(CefInstallError::Stopped),
        };
        *lock_install() = Some(status);
        self.ctx.request_repaint();
    }
}

/// Installs CEF into its folder in `cef_dir`, unless it is already there.
fn run(
    cef_dir: &Path,
    download_url: Option<Url>,
    ctx: &egui::Context,
) -> Result<(), CefInstallError> {
    let dest = versioned_dir(cef_dir);
    // `find` knows the folders by their absolute paths.
    let dest = std::path::absolute(&dest).unwrap_or(dest);
    // `dest` is `<cef_dir>/<version>/cef_<os>_<arch>`, so it always has a parent.
    let parent = dest.parent().unwrap_or(cef_dir);
    std::fs::create_dir_all(parent).map_err(|err| io_error("create", parent, err))?;

    // Only one process installs at a time. A second one waits here, and then finds CEF
    // installed.
    let lock_path = parent.join("install.lock");
    let lock = File::create(&lock_path).map_err(|err| io_error("create", &lock_path, err))?;
    lock.lock()
        .map_err(|err| io_error("lock", &lock_path, err))?;
    if take_rejected(&dest) {
        // It has a CEF of another version, which is in the way of the right one.
        remove_dir(&dest)?;
    }
    if dest.join(cef::sys::LIBRARY_PATH).exists() {
        return Ok(());
    }

    // The archive that the `cef` crate's bindings were made from, and its SHA-1.
    let (archive, sha1) = (cef::sys::ARCHIVE_NAME, cef::sys::ARCHIVE_SHA1);
    let url = archive_url(&server(download_url)?, archive);

    // Unpack next to the final folder and rename at the end. So a folder with CEF's
    // library in it is always a complete install.
    let partial = dest.with_extension("partial");
    remove_dir(&partial)?;
    let installed = download_and_unpack(&url, sha1, &partial, ctx).and_then(|()| {
        remove_dir(&dest)?;
        std::fs::rename(&partial, &dest).map_err(|err| io_error("rename", &partial, err))
    });
    if installed.is_err() {
        // Don't leave up to 1.5 GB of a failed install behind.
        remove_dir(&partial).ok();
    }
    installed
}

/// Has [`super::find`] look in `dir` again, where the right CEF gets installed. Returns whether
/// it skipped `dir`.
fn take_rejected(dir: &Path) -> bool {
    let mut rejected = lock_rejected();
    let before = rejected.len();
    rejected.retain(|rejected| rejected != dir);
    rejected.len() < before
}

/// Removes `dir` and what is in it, if it exists.
fn remove_dir(dir: &Path) -> Result<(), CefInstallError> {
    match std::fs::remove_dir_all(dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            Err(io_error("remove", dir, err))
        }
        _ => Ok(()),
    }
}

fn io_error(action: &'static str, path: &Path, err: std::io::Error) -> CefInstallError {
    CefInstallError::Io {
        action,
        path: path.to_owned(),
        err: Arc::new(err),
    }
}

/// CEF's build server, or a mirror of it. `download_url` is
/// [`crate::CefInitOptions::download_url`].
fn server(download_url: Option<Url>) -> Result<Url, CefInstallError> {
    let parse = |value: &str| {
        Url::parse(value).map_err(|err| CefInstallError::DownloadUrlEnv {
            value: value.to_owned(),
            err,
        })
    };
    // The environment variable is from whoever runs the app, so it wins over the app's own
    // choice.
    if let Some(value) = std::env::var_os(DOWNLOAD_URL_ENV) {
        parse(&value.to_string_lossy())
    } else if let Some(url) = download_url {
        Ok(url)
    } else {
        // Our own URL is valid, so this doesn't fail.
        parse(DOWNLOAD_URL)
    }
}

/// The URL of the file `name` on `server`.
fn archive_url(server: &Url, name: &str) -> Url {
    // CEF's build server reads a `+` in the path of a URL as a space.
    let name = name.replace('+', "%2B");
    let mut url = server.clone();
    url.set_path(&format!("{}/{name}", server.path().trim_end_matches('/')));
    url
}

/// Downloads the archive at `url`, and unpacks the files that CEF needs at run time into
/// `dest`.
///
/// The archive is unpacked while it downloads. Its SHA-1 is checked against `expected_sha1` at
/// the end, before anything uses the files.
fn download_and_unpack(
    url: &Url,
    expected_sha1: &str,
    dest: &Path,
    ctx: &egui::Context,
) -> Result<(), CefInstallError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        // So that whoever runs the server can tell these downloads apart in their logs.
        .user_agent(concat!("egui_webview/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(TIMEOUT))
        .timeout_recv_response(Some(TIMEOUT))
        // This starts again with every read, so it doesn't limit the whole download.
        .timeout_per_read(Some(TIMEOUT))
        .build()
        .into();
    let response = agent
        .get(url.as_str())
        .call()
        .map_err(|err| CefInstallError::Download {
            url: url.clone(),
            err: Arc::new(err),
        })?;
    let total = response.body().content_length();
    let body = response.into_body().into_reader();
    unpack_body(body, total, url, expected_sha1, dest, ctx)
}

/// Unpacks the archive in `body`, which is the download of `url`, into `dest`. `total` is the
/// size of the archive in bytes, if the server told us.
fn unpack_body(
    body: impl Read,
    total: Option<u64>,
    url: &Url,
    expected_sha1: &str,
    dest: &Path,
    ctx: &egui::Context,
) -> Result<(), CefInstallError> {
    let mut download = Download {
        body,
        sha1: sha1_smol::Sha1::new(),
        downloaded: 0,
        total,
        reported: 0,
        failed: None,
        ended: false,
        ctx,
    };

    let unpacked = unpack(&mut download, dest);
    if unpacked.is_ok() {
        // Read what the archive reader left, so that the hash covers the whole file. If that
        // fails, `download.failed` has the reason.
        std::io::copy(&mut download, &mut std::io::sink()).ok();
    }
    // A download that failed or was cut off also fails to unpack. Say what really happened.
    if let Some(err) = download.failed.take() {
        return Err(CefInstallError::Download {
            url: url.clone(),
            err,
        });
    }
    if download.ended
        && let Some(total) = total
        && download.downloaded < total
    {
        return Err(CefInstallError::CutOff {
            url: url.clone(),
            downloaded: download.downloaded,
            total,
        });
    }
    unpacked?;
    let sha1 = download.sha1.digest().to_string();
    if sha1 != expected_sha1 {
        return Err(CefInstallError::WrongSha1 {
            url: url.clone(),
            sha1,
            expected: expected_sha1.to_owned(),
        });
    }
    Ok(())
}

/// Unpacks the files that CEF needs at run time from the `.tar.bz2` in `archive` into
/// `dest`.
fn unpack(archive: &mut impl Read, dest: &Path) -> Result<(), CefInstallError> {
    let unpack_error = |err: std::io::Error| CefInstallError::Unpack(Arc::new(err));
    let decoder = bzip2::read::BzDecoder::new(BufReader::new(archive));
    let mut archive = tar::Archive::new(decoder);
    for entry in archive.entries().map_err(unpack_error)? {
        let mut entry = entry.map_err(unpack_error)?;
        let path = entry.path().map_err(unpack_error)?;
        let Some(relative) = runtime_path(&path) else {
            continue;
        };
        let path = dest.join(relative);
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            std::fs::create_dir_all(&path).map_err(|err| io_error("create", &path, err))?;
        } else if entry_type.is_file() {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| io_error("create", parent, err))?;
            }
            // This also sets the file's mode, which CEF's libraries and `chrome-sandbox`
            // need.
            entry.unpack(&path).map_err(unpack_error)?;
        } else {
            // A link could point out of `dest`. CEF's archives have none in these folders, so
            // an install without this entry is probably broken.
            log::warn!(
                "egui_webview: skipped an entry of the CEF archive that is neither a file nor \
                 a folder, but {entry_type:?}. Path: {}",
                path.display()
            );
        }
    }
    Ok(())
}

/// Where the archive's file `path` goes in the folder with CEF's files. `None` for a file
/// that CEF doesn't need at run time, such as a header.
///
/// The archive has one top folder. The files in its `Release` and `Resources` folders go
/// into one flat folder, as the `cef` crate does at build time.
fn runtime_path(path: &Path) -> Option<PathBuf> {
    let mut components = path.components();
    let _top = components.next()?;
    let Component::Normal(folder) = components.next()? else {
        return None;
    };
    let is_runtime_folder =
        folder == "Release" || (folder == "Resources" && !cfg!(target_os = "macos"));
    let relative = components.as_path();
    // A path with `..` in it could leave the folder.
    let is_plain = relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    (is_runtime_folder && is_plain && !relative.as_os_str().is_empty()).then(|| relative.to_owned())
}

/// The download's body. It hashes what is read from it, and reports the progress.
struct Download<'a, R> {
    body: R,
    sha1: sha1_smol::Sha1,
    downloaded: u64,
    total: Option<u64>,

    /// The value of `downloaded` when the progress was last reported.
    reported: u64,

    /// Why the last read of the body failed, if it did.
    failed: Option<Arc<std::io::Error>>,

    /// Whether the body has ended, without a failure.
    ended: bool,
    ctx: &'a egui::Context,
}

impl<R: Read> Read for Download<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = match self.body.read(buffer) {
            Ok(read) => read,
            Err(err) => {
                // The reader of the archive reports this as a failure to unpack. Keep the
                // reason, so that it is reported as a failure to download.
                let err = Arc::new(err);
                self.failed = Some(Arc::clone(&err));
                return Err(std::io::Error::new(err.kind(), err));
            }
        };
        self.failed = None;
        self.ended |= read == 0 && !buffer.is_empty();
        self.sha1.update(buffer.get(..read).unwrap_or_default());
        self.downloaded += read as u64;
        // Often enough for a smooth progress bar, without a repaint for every packet.
        if self.reported + (1 << 20) <= self.downloaded || read == 0 {
            self.reported = self.downloaded;
            *lock_install() = Some(CefInstallStatus::Installing {
                downloaded: self.downloaded,
                total: self.total,
            });
            self.ctx.request_repaint();
        }
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_files_go_into_one_flat_folder() {
        let top = "cef_binary_1.2.3+gabc+chromium-1.0.0.0_linux64_minimal";
        let path = |path: &str| runtime_path(&Path::new(top).join(path));
        assert_eq!(path("Release/libcef.so"), Some("libcef.so".into()));
        assert_eq!(
            path("Resources/locales/en-US.pak"),
            (!cfg!(target_os = "macos")).then(|| "locales/en-US.pak".into())
        );
        assert_eq!(path("include/cef_app.h"), None);
        assert_eq!(path("CMakeLists.txt"), None);
        assert_eq!(path("Release"), None);
        assert_eq!(path("Release/../../evil"), None);
    }

    #[test]
    fn archive_url_keeps_the_path_and_the_query_of_the_server() {
        let url = |server: &str| {
            let server = Url::parse(server).expect("not a URL");
            archive_url(&server, "cef_1+g2.tar.bz2").to_string()
        };
        assert_eq!(
            url(DOWNLOAD_URL),
            "https://cef-builds.spotifycdn.com/cef_1%2Bg2.tar.bz2"
        );
        assert_eq!(
            url("https://example.com/cef/"),
            "https://example.com/cef/cef_1%2Bg2.tar.bz2"
        );
        assert_eq!(
            url("https://example.com/cef?token=1"),
            "https://example.com/cef/cef_1%2Bg2.tar.bz2?token=1"
        );
    }

    #[test]
    fn a_body_that_fails_is_a_failed_download() {
        struct Broken;

        impl Read for Broken {
            fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::ConnectionReset.into())
            }
        }

        let url = Url::parse(DOWNLOAD_URL).expect("not a URL");
        let ctx = egui::Context::default();
        // Nothing is unpacked, so the folder isn't used.
        let result = unpack_body(Broken, None, &url, "", Path::new("unused"), &ctx);
        assert!(
            matches!(result, Err(CefInstallError::Download { .. })),
            "{result:?}"
        );
    }

    /// Downloads a few hundred MB, so it only runs when asked:
    /// `cargo test -p egui_webview --features cef-download -- --ignored`
    #[test]
    #[ignore = "downloads CEF"]
    fn install_puts_cef_where_find_looks() {
        let dir = tempfile::tempdir().expect("no temporary folder");
        run(dir.path(), None, &egui::Context::default()).expect("the install failed");

        let options = crate::CefInitOptions {
            cef_dir: Some(dir.path().to_owned()),
            ..Default::default()
        };
        // An executable in a folder without CEF, so that only `cef_dir` can have it.
        let found = super::super::find(&options, &dir.path().join("app"));
        assert_eq!(
            found.ok(),
            std::path::absolute(versioned_dir(dir.path())).ok()
        );
    }
}
