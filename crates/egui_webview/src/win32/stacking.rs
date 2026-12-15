//! Stacks the windows of the pages in the order of egui's layers.
//!
//! The child windows of a window are stacked: where two overlap, the one in front shows and gets
//! the mouse. Windows calls this the *z-order*, and a new child window starts in front of the
//! others. Each page draws its whole visible rect, so where two pages overlap, the window of the
//! page in the egui layer in front must be in front, whichever page came first. Each page's
//! [`super::input_catcher::InputCatcher`] goes right in front of its page: in front of the page
//! that it takes the mouse from, but behind the pages in front, whose mouse input it must not
//! take.

use std::cell::RefCell;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
};

/// A page, with its windows.
struct Entry {
    page: HWND,

    /// The [`super::input_catcher::InputCatcher`] of the page, which goes right above it.
    catcher: HWND,

    /// [`egui::EmbeddedViewOutput::z_index`] of the page.
    z_index: usize,
}

thread_local! {
    /// The pages, in the order they were added.
    static PAGES: RefCell<Vec<Entry>> = RefCell::default();
}

/// Sets the `z_index` of the page with the window `page`, and stacks the windows again if it
/// changed.
pub(super) fn set_z_index(page: HWND, catcher: HWND, z_index: usize) {
    let changed = PAGES.with_borrow_mut(|pages| {
        if let Some(entry) = pages.iter_mut().find(|entry| entry.page == page) {
            let changed = entry.z_index != z_index;
            entry.z_index = z_index;
            changed
        } else {
            pages.push(Entry {
                page,
                catcher,
                z_index,
            });
            true
        }
    });
    if changed {
        restack();
    }
}

/// Forgets the page with the window `page`.
pub(super) fn remove(page: HWND) {
    PAGES.with_borrow_mut(|pages| pages.retain(|entry| entry.page != page));
}

/// Stacks the windows of all pages by `z_index`, each catcher right above its page.
///
/// Pages with the same `z_index` keep the order they were added in.
fn restack() {
    profiling::function_scope!();
    PAGES.with_borrow(|pages| {
        let mut order: Vec<&Entry> = pages.iter().collect();
        order.sort_by_key(|entry| entry.z_index); // Stable.
        // Moving each window to the front, from the back to the front, leaves them in order.
        for entry in order {
            for hwnd in [entry.page, entry.catcher] {
                // SAFETY: A Win32 call on a live child window of egui's window.
                let result = unsafe {
                    SetWindowPos(
                        hwnd,
                        Some(HWND_TOP), // In front of its siblings.
                        0,
                        0,
                        0,
                        0, // Position and size, unused: see `SWP_NOMOVE` and `SWP_NOSIZE`.
                        // Only change the stacking, and don't activate (focus) the window.
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                };
                if let Err(err) = result {
                    log::warn!("egui_webview: failed to stack a page window: {err}");
                }
            }
        }
    });
}
