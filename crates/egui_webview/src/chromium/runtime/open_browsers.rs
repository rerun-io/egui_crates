//! Tracks CEF's browser lifetimes so the runtime owner can wait for the last close.

use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};

/// Browsers between CEF's `on_after_created` and `on_before_close` callbacks.
#[derive(Default)]
pub(super) struct OpenBrowsers {
    count: Mutex<usize>,
    all_closed: Condvar,
}

impl OpenBrowsers {
    pub(super) fn opened(&self) {
        *self.count.lock() += 1;
    }

    pub(super) fn closed(&self) {
        let mut count = self.count.lock();
        *count -= 1;
        if *count == 0 {
            self.all_closed.notify_one();
        }
    }

    /// An external message pump must run on the waiting thread so CEF can deliver close callbacks.
    pub(super) fn wait_until_closed(&self, mut pump: Option<impl FnMut()>, warn_after: Duration) {
        let mut warn_at = Some(Instant::now() + warn_after);
        let mut count = self.count.lock();
        while 0 < *count {
            if warn_at.is_some_and(|deadline| deadline <= Instant::now()) {
                log::warn!(
                    "egui_webview: CEF shutdown is still waiting for browsers to close after {warn_after:?} ({} open)",
                    *count
                );
                warn_at = None;
            }

            if let Some(pump) = &mut pump {
                // A close callback takes this same lock from inside the pump.
                MutexGuard::unlocked(&mut count, pump);
            } else if let Some(deadline) = warn_at {
                self.all_closed.wait_until(&mut count, deadline);
            } else {
                self.all_closed.wait(&mut count);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};

    use super::*;

    #[test]
    fn pump_keeps_running_after_the_warning_until_all_browsers_close() {
        let browsers = OpenBrowsers::default();
        browsers.opened();
        browsers.opened();
        let mut closes = 0;
        browsers.wait_until_closed(
            Some(|| {
                browsers.closed();
                closes += 1;
            }),
            Duration::ZERO,
        );
        assert_eq!(closes, 2);
    }

    #[test]
    fn last_close_unblocks_the_owner_without_an_egui_pass() -> std::io::Result<()> {
        let browsers = Arc::new(OpenBrowsers::default());
        browsers.opened();
        let (finished, result) = mpsc::channel();
        let owner = Arc::clone(&browsers);
        let thread = std::thread::Builder::new()
            .name("runtime_owner".to_owned())
            .spawn(move || {
                owner.wait_until_closed(None::<fn()>, Duration::ZERO);
                finished.send(()).ok();
            })?;

        // Wait until the owner is asleep after the warning, then deliver the final close.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !browsers.all_closed.notify_one() {
            assert!(
                !thread.is_finished(),
                "the owner returned with an open browser"
            );
            assert!(
                Instant::now() < deadline,
                "the owner never waited for the close"
            );
            std::thread::yield_now();
        }
        browsers.closed();
        assert_eq!(result.recv_timeout(Duration::from_secs(5)), Ok(()));
        assert!(thread.join().is_ok());
        Ok(())
    }
}
