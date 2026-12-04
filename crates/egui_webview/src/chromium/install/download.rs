//! Downloads CEF and unpacks it into the app's folder, when the app asks for it.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::super::error::CefInstallError;
use super::{CefInstallStatus, versioned_dir};

/// CEF's build server, which the `cef` crate also downloads from at build time.
const DOWNLOAD_URL: &str = "https://cef-builds.spotifycdn.com";

/// The archive that the `cef` crate downloaded at build time. Empty if the build had no CEF.
const BUILD_ARCHIVE: &str = env!("EGUI_WEBVIEW_CEF_ARCHIVE");

/// The SHA-1 of [`BUILD_ARCHIVE`], as CEF's build server published it at build time.
const BUILD_ARCHIVE_SHA1: &str = env!("EGUI_WEBVIEW_CEF_SHA1");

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
pub fn install(ctx: &egui::Context, cef_dir: Option<PathBuf>, download_url: Option<String>) {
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
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("egui_webview_cef_install".to_owned())
        .spawn({
            let ctx = ctx.clone();
            move || {
                let _finish = Finish(ctx.clone());
                let result = run(cef_dir.as_deref(), download_url.as_deref(), &ctx);
                if let Err(err) = &result {
                    log::warn!("egui_webview: failed to install CEF: {err}");
                }
                *lock_install() = Some(match result {
                    Ok(()) => CefInstallStatus::Installed,
                    Err(err) => CefInstallStatus::InstallFailed(err),
                });
            }
        });
    if let Err(err) = spawned {
        let err = CefInstallError::Spawn(Arc::new(err));
        *lock_install() = Some(CefInstallStatus::InstallFailed(err));
        ctx.request_repaint();
    }
}

/// Runs when the install thread ends. It repaints, so that the app shows the result.
///
/// If the thread panicked, the status would stay `Installing` forever, and nothing could start
/// a new install. So that counts as a failed install.
struct Finish(egui::Context);

impl Drop for Finish {
    fn drop(&mut self) {
        let mut install = lock_install();
        if matches!(*install, Some(CefInstallStatus::Installing { .. })) {
            *install = Some(CefInstallStatus::InstallFailed(CefInstallError::Stopped));
        }
        drop(install);
        self.0.request_repaint();
    }
}

/// Installs CEF into its folder in `cef_dir`, unless it is already there.
fn run(
    cef_dir: Option<&Path>,
    download_url: Option<&str>,
    ctx: &egui::Context,
) -> Result<(), CefInstallError> {
    let cef_dir = cef_dir.ok_or(CefInstallError::NoCefDir)?;
    let archive = archive_name().ok_or(CefInstallError::UnknownArchive)?;
    let dest = versioned_dir(cef_dir).ok_or(CefInstallError::UnknownArchive)?;
    // `dest` is `<cef_dir>/<version>/cef_<os>_<arch>`, so it always has a parent.
    let parent = dest.parent().unwrap_or(cef_dir);
    std::fs::create_dir_all(parent).map_err(|err| io_error("create", parent, err))?;

    // Only one process installs at a time. A second one waits here, and then finds CEF
    // installed.
    let lock_path = parent.join("install.lock");
    let lock = File::create(&lock_path).map_err(|err| io_error("create", &lock_path, err))?;
    lock.lock()
        .map_err(|err| io_error("lock", &lock_path, err))?;
    if dest.join(cef::sys::LIBRARY_PATH).exists() {
        return Ok(());
    }

    let server = Server::new(download_url);
    let sha1 = archive_sha1(&server, &archive)?;

    // Unpack next to the final folder and rename at the end. So a folder with CEF's
    // library in it is always a complete install.
    let partial = dest.with_extension("partial");
    let archive_json = format!(
        "{{\n  \"type\": \"minimal\",\n  \"name\": \"{archive}\",\n  \"sha1\": \"{sha1}\"\n}}"
    );
    let archive_json_path = partial.join("archive.json");
    // `archive.json` is written last. If it is there, an earlier install got as far as the
    // rename and failed there. The files are complete and checked, so don't download again.
    let is_unpacked = std::fs::read_to_string(&archive_json_path).is_ok_and(|json| json == archive_json);
    if !is_unpacked {
        remove_dir(&partial)?;
        if let Err(err) = download_and_unpack(&server, &archive, &sha1, &partial, ctx) {
            // Don't leave up to 1.5 GB of a failed download behind.
            _ = remove_dir(&partial);
            return Err(err);
        }
        std::fs::write(&archive_json_path, &archive_json)
            .map_err(|err| io_error("write", &archive_json_path, err))?;
    }
    remove_dir(&dest)?;
    std::fs::rename(&partial, &dest).map_err(|err| io_error("rename", &partial, err))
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

/// The name of the CEF archive on CEF's build server for this platform, such as
/// `cef_binary_158.0.6+g23f1736+chromium-158.0.8127.89_linux64_minimal.tar.bz2`.
///
/// `None` on a platform that CEF has no build for.
fn archive_name() -> Option<String> {
    let platform: Option<&str> = cfg_select! {
        all(target_os = "linux", target_arch = "x86_64") => { Some("linux64") }
        all(target_os = "linux", target_arch = "aarch64") => { Some("linuxarm64") }
        all(target_os = "linux", target_arch = "arm") => { Some("linuxarm") }
        all(target_os = "macos", target_arch = "x86_64") => { Some("macosx64") }
        all(target_os = "macos", target_arch = "aarch64") => { Some("macosarm64") }
        all(windows, target_arch = "x86_64") => { Some("windows64") }
        all(windows, target_arch = "aarch64") => { Some("windowsarm64") }
        all(windows, target_arch = "x86") => { Some("windows32") }
        _ => { None }
    };
    let (build, platform) = (super::cef_build(), platform?);
    Some(format!("cef_binary_{build}_{platform}_minimal.tar.bz2"))
}

/// CEF's build server, or the app's mirror of it.
struct Server {
    /// The URL that the files' names are appended to, without a trailing `/`.
    base: String,
    agent: ureq::Agent,
}

impl Server {
    /// `download_url` is [`crate::CefInitOptions::download_url`].
    fn new(download_url: Option<&str>) -> Self {
        // The environment variable is from whoever runs the app, so it wins over the app's own
        // choice.
        let base = std::env::var("CEF_DOWNLOAD_URL")
            .ok()
            .or_else(|| download_url.map(str::to_owned))
            .unwrap_or_else(|| DOWNLOAD_URL.to_owned());
        let agent = ureq::Agent::config_builder()
            // So that whoever runs the server can tell these downloads apart in their logs.
            .user_agent(concat!("egui_webview/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(TIMEOUT))
            .timeout_recv_response(Some(TIMEOUT))
            // This starts again with every read, so it doesn't limit the whole download.
            .timeout_per_read(Some(TIMEOUT))
            .build()
            .into();
        Self {
            base: base.trim_end_matches('/').to_owned(),
            agent,
        }
    }

    /// Requests the file `name`.
    fn get(&self, name: &str) -> Result<ureq::http::Response<ureq::Body>, CefInstallError> {
        // A `+` in a URL path is read as a space by some servers.
        let url = format!("{}/{}", self.base, name.replace('+', "%2B"));
        self.agent
            .get(&url)
            .call()
            .map_err(|err| self.error(Arc::new(err)))
    }

    fn error(&self, err: Arc<dyn std::error::Error + Send + Sync>) -> CefInstallError {
        CefInstallError::Download {
            base: self.base.clone(),
            err,
        }
    }
}

/// The SHA-1 of `archive`. A build that downloaded CEF knows it. Otherwise we ask `server`.
fn archive_sha1(server: &Server, archive: &str) -> Result<String, CefInstallError> {
    if archive == BUILD_ARCHIVE && !BUILD_ARCHIVE_SHA1.is_empty() {
        Ok(BUILD_ARCHIVE_SHA1.to_owned())
    } else {
        fetch_sha1(server, archive)
    }
}

/// Reads the SHA-1 of `archive` from `<archive>.sha1`, which CEF's build server has next to
/// every archive.
fn fetch_sha1(server: &Server, archive: &str) -> Result<String, CefInstallError> {
    let mut body = server.get(&format!("{archive}.sha1"))?.into_body();
    let text = body
        .with_config()
        .limit(1024)
        .read_to_string()
        .map_err(|err| server.error(Arc::new(err)))?;
    let sha1 = text.trim();
    if sha1.len() == 40 && sha1.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(sha1.to_ascii_lowercase())
    } else {
        let err = format!("`{archive}.sha1` has no SHA-1 in it");
        Err(server.error(Arc::from(Box::<dyn std::error::Error + Send + Sync>::from(err))))
    }
}

/// Downloads `archive` from `server`, and unpacks the files that CEF needs at run time into
/// `dest`.
///
/// The archive is unpacked while it downloads. Its SHA-1 is checked against `expected_sha1` at
/// the end, before anything uses the files.
fn download_and_unpack(
    server: &Server,
    archive: &str,
    expected_sha1: &str,
    dest: &Path,
    ctx: &egui::Context,
) -> Result<(), CefInstallError> {
    let base = server.base.as_str();
    let response = server.get(archive)?;
    let total = response.body().content_length();
    let mut download = Download {
        body: response.into_body().into_reader(),
        sha1: sha1_smol::Sha1::new(),
        downloaded: 0,
        total,
        reported: 0,
        ended: false,
        ctx,
    };

    let unpacked = unpack(&mut download, dest);
    if unpacked.is_ok() {
        // Read what the archive reader left, so that the hash covers the whole file.
        std::io::copy(&mut download, &mut std::io::sink())
            .map_err(|err| server.error(Arc::new(err)))?;
    }
    // A download that was cut off also fails to unpack. Say what really happened.
    if download.ended
        && let Some(total) = total
        && download.downloaded < total
    {
        return Err(CefInstallError::CutOff {
            base: base.to_owned(),
            downloaded: download.downloaded,
            total,
        });
    }
    unpacked?;
    let sha1 = download.sha1.digest().to_string();
    if sha1 != expected_sha1 {
        return Err(CefInstallError::WrongSha1 {
            base: base.to_owned(),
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
        }
        // Other kinds of entries, such as links, could point out of `dest`. CEF's
        // archives for Linux and Windows have none.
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

    /// Whether the body has ended, or failed.
    ended: bool,
    ctx: &'a egui::Context,
}

impl<R: Read> Read for Download<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.body.read(buffer).inspect_err(|_| self.ended = true)?;
        self.ended |= read == 0 && !buffer.is_empty();
        self.sha1.update(buffer.get(..read).unwrap_or_default());
        self.downloaded += read as u64;
        // Often enough for a smooth progress bar, without a repaint for every packet.
        if self.reported + (1 << 20) <= self.downloaded || read == 0 {
            self.reported = self.downloaded;
            *super::download::lock_install() = Some(CefInstallStatus::Installing {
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
    fn archive_name_is_the_one_the_build_downloaded() {
        if !BUILD_ARCHIVE.is_empty() {
            assert_eq!(archive_name().as_deref(), Some(BUILD_ARCHIVE));
        }
    }

    /// Asks CEF's build server, so it only runs when asked:
    /// `cargo test -p egui_webview --features cef-download -- --ignored`
    #[test]
    #[ignore = "asks CEF's build server"]
    fn the_servers_sha1_is_the_one_the_build_knew() {
        let archive = archive_name().expect("no CEF for this platform");
        let server = Server::new(None);
        let sha1 = fetch_sha1(&server, &archive).expect("no SHA-1 on the server");
        if !BUILD_ARCHIVE_SHA1.is_empty() {
            assert_eq!(sha1, BUILD_ARCHIVE_SHA1);
        }
    }

    /// Downloads a few hundred MB, so it only runs when asked:
    /// `cargo test -p egui_webview --features cef-download -- --ignored`
    #[test]
    #[ignore = "downloads CEF"]
    fn install_puts_cef_where_find_looks() {
        let dir = tempfile::tempdir().expect("no temporary folder");
        run(Some(dir.path()), None, &egui::Context::default()).expect("the install failed");

        let options = crate::CefInitOptions {
            cef_dir: Some(dir.path().to_owned()),
            ..Default::default()
        };
        // An executable in a folder without CEF, so that only `cef_dir` can have it.
        let found = super::super::find(&options, &dir.path().join("app"));
        assert_eq!(
            found.ok(),
            versioned_dir(dir.path()).and_then(|dir| std::path::absolute(dir).ok())
        );
    }
}
