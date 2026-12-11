//! The temporary directory that CEF gets when the profile lives in memory.
//!
//! CEF still writes files there, such as shader caches. Dropping the [`TempCacheDir`] deletes the
//! directory at shutdown, but that can fail: on Windows, CEF's helper processes still have files
//! open in it right after `cef::shutdown`, and after a crash nothing deletes it at all. So each
//! directory holds a lock file, locked for as long as its process runs, and
//! [`TempCacheDir::new`] first deletes the directories whose lock nobody holds.

use std::fs::File;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

/// The start of the name of each cache directory.
const PREFIX: &str = "egui_webview_";

/// The file in each cache directory that its process keeps locked.
const LOCK_FILE: &str = "egui_webview.lock";

/// How often [`TempCacheDir::new`] tries again when another process deletes the new directory.
const ATTEMPTS: usize = 3;

/// A cache directory in the system's temporary directory, for this process only.
///
/// Dropping it deletes the directory. If that fails, the next [`TempCacheDir::new`] in any process
/// deletes it.
pub struct TempCacheDir {
    path: PathBuf,

    /// Locked until this is dropped, which tells other processes that `path` is in use.
    /// Only `None` while dropping.
    lock: Option<File>,
}

impl TempCacheDir {
    /// Deletes the cache directories that earlier processes left behind, and makes a new one.
    pub fn new() -> std::io::Result<Self> {
        remove_abandoned();
        let mut attempt = 1;
        loop {
            let dir = new_dir()?;
            let lock_path = dir.path().join(LOCK_FILE);
            let lock = File::create(&lock_path)?;
            // Another process that is cleaning up may have found the file before we locked it.
            // Then this waits until it has deleted `dir`.
            lock.lock()?;
            if lock_path.exists() || ATTEMPTS <= attempt {
                return Ok(Self {
                    path: dir.keep(),
                    lock: Some(lock),
                });
            }
            attempt += 1;
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempCacheDir {
    fn drop(&mut self) {
        // Windows can't delete the file while it is open.
        drop(self.lock.take());
        if let Err(err) = std::fs::remove_dir_all(&self.path) {
            log::debug!(
                "egui_webview: the temporary CEF cache {} is left for the next start to delete: {err}",
                self.path.display()
            );
        }
    }
}

fn new_dir() -> std::io::Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(PREFIX);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

/// Deletes the cache directories whose lock file isn't locked, because the process that made
/// them has exited. Directories without a lock file are left alone.
fn remove_abandoned() {
    profiling::function_scope!();
    let Ok(entries) = std::fs::read_dir(tempfile::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let is_ours = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(PREFIX));
        if !is_ours {
            continue;
        }
        let dir = entry.path();
        let Ok(lock) = File::open(dir.join(LOCK_FILE)) else {
            continue;
        };
        if lock.try_lock().is_err() {
            continue;
        }
        // Still locked while deleting, so a process that just made `dir` notices.
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => log::debug!(
                "egui_webview: deleted the abandoned CEF cache {}",
                dir.display()
            ),
            Err(err) => log::debug!(
                "egui_webview: failed to delete the abandoned CEF cache {}: {err}",
                dir.display()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_unlocked_dirs_only() {
        let in_use = TempCacheDir::new().expect("no cache dir");

        // A directory like one that a crashed process left behind.
        let abandoned = new_dir().expect("no dir").keep();
        File::create(abandoned.join(LOCK_FILE)).expect("no lock file");

        // A directory without a lock file isn't ours to delete.
        let unknown = new_dir().expect("no dir").keep();

        let next = TempCacheDir::new().expect("no cache dir");
        assert!(in_use.path().exists());
        assert!(!abandoned.exists());
        assert!(unknown.exists());

        std::fs::remove_dir_all(&unknown).expect("can't delete");
        let paths = [in_use.path().to_owned(), next.path().to_owned()];
        drop(in_use);
        drop(next);
        for path in paths {
            assert!(!path.exists());
        }
    }
}
