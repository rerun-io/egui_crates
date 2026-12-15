//! See [`InputCatcher`].
//!
//! # Win32 in this module
//!
//! A short guide to the Windows concepts that the code below relies on:
//!
//! - **Window (`HWND`).** Every rectangle that Windows draws or sends input to is a window,
//!   named by a handle, `HWND`. egui's whole app is one top-level window, which winit creates.
//!   Each page is a *child window* inside it, which wry creates, and so is each catcher.
//! - **Window procedure.** Each window has a function that Windows calls for everything that
//!   happens to it: `fn(hwnd, msg, wparam, lparam) -> LRESULT`. `msg` is a number saying what
//!   happened (`WM_MOUSEMOVE`, `WM_LBUTTONDOWN`, …). `wparam` and `lparam` are two
//!   pointer-sized integers whose meaning depends on `msg`, like the fields of an enum variant
//!   packed into two integers. For the mouse messages here, `wparam` holds which buttons and
//!   modifier keys are down, and `lparam` holds the mouse position (see [`point_from_lparam`]).
//!   The procedure handles what it cares about and passes the rest to `DefWindowProcW`, the
//!   default behavior.
//! - **Window class.** Windows are created from a registered *class*, which names their window
//!   procedure. [`InputCatcher::new`] registers the class of the catchers once.
//! - **Who gets the mouse.** A mouse message goes to the frontmost, deepest window under the
//!   cursor, and its position is relative to that window's top-left corner ("client
//!   coordinates"). A child window takes the mouse from its parent wherever it covers it.
//! - **Window region.** A region limits a window to some rectangles: outside them, the window
//!   neither gets the mouse nor shows what it draws. It can't do one without the other.
//! - **Mouse capture.** While a button is down, the window that got the press usually
//!   *captures* the mouse (`SetCapture`): it then gets every mouse message, wherever the cursor
//!   is, until the button is released. winit does this, so egui keeps a drag going outside of
//!   what was pressed.
//! - **`WM_MOUSELEAVE`.** Windows doesn't say when the mouse leaves a window unless the window
//!   asks with `TrackMouseEvent`, once per entry. Moving onto a child window counts as leaving.
//! - **Subclassing.** A window's procedure can be swapped for another one
//!   (`SetWindowLongPtrW(hwnd, GWLP_WNDPROC, …)`) that sees each message first, and then calls
//!   the original one with `CallWindowProcW`. That is how this module watches the messages of
//!   winit's window without changing winit.
//!
//! # How the catcher works
//!
//! Without the catcher, each page's window would have a region that leaves out where egui
//! wants the mouse input. That region would also hide the page there, leaving holes in the
//! page: under the resize margins and shadows of egui's windows, for example.
//!
//! Instead, the page's window covers all of its visible rect, and a catcher window sits right
//! above it, with a region of only the parts where egui takes the mouse. The catcher draws
//! nothing (`WS_EX_NOREDIRECTIONBITMAP` gives it nothing to draw into), so the page shows
//! through it. The catcher sends each mouse message it gets on to egui's window, as if egui's
//! window had got it:
//!
//! ```text
//! mouse over a part that egui takes:  catcher ─(forward)→ egui's window → winit → egui
//! mouse over the rest of the page:    the page's own windows (WebView2, in another process)
//! ```

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Once;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_WNDPROC, GetCursorPos,
    GetParent, RegisterClassExW, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SendMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDBLCLK,
    WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WNDPROC, WS_CHILD, WS_CLIPSIBLINGS,
    WS_EX_NOREDIRECTIONBITMAP, WindowFromPoint,
};
use windows::core::w;

use super::set_window_region;
use crate::wry_page::WryError;

/// The message that a window gets when the mouse leaves it, after it asked with
/// [`TrackMouseEvent`]. `wparam` and `lparam` are unused.
///
/// Defined here because the `windows` crate only has it in its `Win32_UI_Controls` feature.
const WM_MOUSELEAVE: u32 = 0x02A3;

/// The name of the window class of the catchers.
const CLASS_NAME: windows::core::PCWSTR = w!("egui_webview_input_catcher");

/// An invisible child window of egui's window, right above a page, that takes the mouse input
/// where egui takes it, and passes it on to egui's window. See the [module docs](self).
#[derive(Debug)]
pub(super) struct InputCatcher {
    /// The catcher's own window.
    hwnd: HWND,

    /// egui's window, which the catcher is a child of, and passes the mouse input on to.
    parent: HWND,
}

/// What this module keeps about an egui window whose window procedure it replaced
/// (see "Subclassing" in the [module docs](self)).
struct Subclass {
    /// The window procedure before, winit's, which gets every message after
    /// [`parent_proc`].
    previous: WNDPROC,

    /// How many catchers the window has. The original procedure comes back when none are left.
    catchers: usize,

    /// Whether [`parent_proc`] dropped a `WM_MOUSELEAVE`, so it must ask for the next one
    /// itself once the mouse is back over egui's window: winit only asks when the mouse enters,
    /// and as far as winit knows, it never left.
    ask_for_leave: bool,
}

thread_local! {
    /// The egui windows with catchers, by [`key`]. Windows only calls a window procedure on the
    /// thread that created the window, the main thread, so this needs no lock.
    static SUBCLASSES: RefCell<HashMap<isize, Subclass>> = RefCell::default();

    /// The [`key`]s of all catchers.
    static CATCHERS: RefCell<Vec<isize>> = RefCell::default();

    /// Whether a catcher is sending a message to egui's window right now. [`parent_proc`] then
    /// knows that the mouse is over the catcher, not over egui's window.
    static FORWARDING: Cell<bool> = const { Cell::new(false) };
}

/// A window handle as a number, to use as a map key. (`HWND` wraps a raw pointer.)
fn key(hwnd: HWND) -> isize {
    hwnd.0 as isize
}

impl InputCatcher {
    /// Creates a hidden catcher in `parent`, egui's window.
    pub fn new(parent: HWND) -> Result<Self, WryError> {
        static REGISTER_CLASS: Once = Once::new();

        // SAFETY: Win32 calls with valid arguments. The class name is a static string, and the
        // window procedure lives as long as the program.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            REGISTER_CLASS.call_once(|| {
                let class = WNDCLASSEXW {
                    cbSize: struct_size::<WNDCLASSEXW>(),
                    lpfnWndProc: Some(catcher_proc),
                    hInstance: instance.into(),
                    lpszClassName: CLASS_NAME,
                    // No cursor: `DefWindowProcW` lets egui's window set the cursor instead.
                    ..Default::default()
                };
                RegisterClassExW(&raw const class);
            });
            CreateWindowExW(
                // Extended style: no surface to draw into, so the page shows through.
                WS_EX_NOREDIRECTIONBITMAP,
                CLASS_NAME,
                None, // No title.
                // A child window, which doesn't draw over its sibling windows.
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0, // Position and size, set by `place`.
                Some(parent),
                None, // No menu.
                Some(instance.into()),
                None, // No data for the window procedure.
            )?
        };
        CATCHERS.with_borrow_mut(|catchers| catchers.push(key(hwnd)));
        subclass(parent);
        Ok(Self { hwnd, parent })
    }

    /// The catcher's window.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Shows the catcher over `bounds` (in egui's window), and makes it take the mouse in
    /// `region` (relative to `bounds`).
    ///
    /// [`super::stacking`] puts it right above its page.
    pub fn place(&self, bounds: &RECT, region: &[RECT]) -> Result<(), WryError> {
        // SAFETY: A Win32 call on a live window.
        unsafe {
            SetWindowPos(
                self.hwnd,
                None, // Where in front of or behind the siblings: unchanged, see `SWP_NOZORDER`.
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                // Keep the stacking order, don't activate (focus) it, and show it.
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
        set_window_region(self.hwnd, region)
    }

    /// Hides the catcher, along with its page.
    pub fn hide(&self) {
        // SAFETY: A Win32 call on a live window.
        let _was_visible = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }
}

impl Drop for InputCatcher {
    fn drop(&mut self) {
        let hwnd = key(self.hwnd);
        CATCHERS.with_borrow_mut(|catchers| catchers.retain(|catcher| *catcher != hwnd));
        unsubclass(self.parent);
        // SAFETY: A Win32 call on the catcher's own window.
        if let Err(err) = unsafe { DestroyWindow(self.hwnd) } {
            log::warn!("egui_webview: failed to destroy an input catcher: {err}");
        }
    }
}

/// The size of a Win32 struct, for the `cbSize` field that many of them start with: Windows
/// reads it to tell which version of the struct the caller has.
fn struct_size<T>() -> u32 {
    #[expect(clippy::cast_possible_truncation, reason = "Win32 structs are small")]
    let size = size_of::<T>() as u32;
    size
}

/// The mouse position in the `lparam` of a mouse message, in the client coordinates of the
/// window that got it: x in the low 16 bits, y in the 16 bits above, both signed (a captured
/// mouse can be left of or above the window).
///
/// This is what the C macros `GET_X_LPARAM` and `GET_Y_LPARAM` do.
fn point_from_lparam(lparam: LPARAM) -> POINT {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Takes 16 of the bits on purpose"
    )]
    let (x, y) = (lparam.0 as i16, (lparam.0 >> 16) as i16);
    POINT {
        x: i32::from(x),
        y: i32::from(y),
    }
}

/// The inverse of [`point_from_lparam`], like the C macro `MAKELPARAM`.
fn lparam_from_point(point: POINT) -> LPARAM {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "Windows keeps 16 bits of each coordinate"
    )]
    let (x, y) = (point.x as u16, point.y as u16);
    let packed = u32::from(x) | (u32::from(y) << 16);
    #[expect(clippy::cast_possible_wrap, reason = "Like `MAKELPARAM`")]
    let lparam = LPARAM(packed as isize);
    lparam
}

/// The window under the mouse cursor, if Windows can tell.
fn window_under_mouse() -> Option<HWND> {
    let mut point = POINT::default();
    // SAFETY: Win32 calls with a valid out-pointer.
    unsafe {
        GetCursorPos(&raw mut point).ok()?;
        Some(WindowFromPoint(point))
    }
}

/// Whether the mouse is over one of the catchers.
fn mouse_over_catcher() -> bool {
    window_under_mouse()
        .is_some_and(|window| CATCHERS.with_borrow(|catchers| catchers.contains(&key(window))))
}

/// Whether `hwnd` has captured the mouse, as during a drag (see the [module docs](self)).
fn has_capture(hwnd: HWND) -> bool {
    // SAFETY: A Win32 call without arguments.
    let capture = unsafe { GetCapture() };
    capture == hwnd
}

/// Asks Windows to send `hwnd` a `WM_MOUSELEAVE` once the mouse leaves it.
fn ask_for_leave(hwnd: HWND) {
    let mut request = TRACKMOUSEEVENT {
        cbSize: struct_size::<TRACKMOUSEEVENT>(),
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0, // Only for `TME_HOVER`.
    };
    // SAFETY: A Win32 call with a valid struct.
    if let Err(err) = unsafe { TrackMouseEvent(&raw mut request) } {
        log::debug!("egui_webview: TrackMouseEvent failed: {err}");
    }
}

/// Replaces the window procedure of egui's window `parent` with [`parent_proc`], for its first
/// catcher.
fn subclass(parent: HWND) {
    SUBCLASSES.with_borrow_mut(|subclasses| {
        subclasses
            .entry(key(parent))
            .or_insert_with(|| {
                // SAFETY: Replaces the window procedure of a live window of this thread with one
                // that calls the previous one. `SetWindowLongPtrW` returns the previous one.
                let previous = unsafe {
                    wndproc_from_isize(SetWindowLongPtrW(
                        parent,
                        GWLP_WNDPROC,
                        isize_from_wndproc(Some(parent_proc)),
                    ))
                };
                Subclass {
                    previous,
                    catchers: 0,
                    ask_for_leave: false,
                }
            })
            .catchers += 1;
    });
}

/// Puts back the original window procedure of `parent` once it has no catchers left.
fn unsubclass(parent: HWND) {
    SUBCLASSES.with_borrow_mut(|subclasses| {
        let Some(subclass) = subclasses.get_mut(&key(parent)) else {
            return;
        };
        subclass.catchers -= 1;
        if subclass.catchers == 0 {
            // SAFETY: Puts back winit's window procedure, which is still valid.
            unsafe {
                SetWindowLongPtrW(parent, GWLP_WNDPROC, isize_from_wndproc(subclass.previous))
            };
            subclasses.remove(&key(parent));
        }
    });
}

/// A window procedure as the integer that `SetWindowLongPtrW` takes. That function sets any
/// pointer-sized value of a window, so it takes them all as integers.
fn isize_from_wndproc(proc: WNDPROC) -> isize {
    // SAFETY: `WNDPROC` is an optional function pointer: pointer-sized, with `None` as 0.
    unsafe { std::mem::transmute::<WNDPROC, isize>(proc) }
}

/// The inverse of [`isize_from_wndproc`], for what `SetWindowLongPtrW` returns.
///
/// # Safety
/// `value` must be 0 or the address of a window procedure, such as the previous window procedure
/// that `SetWindowLongPtrW(…, GWLP_WNDPROC, …)` returns.
unsafe fn wndproc_from_isize(value: isize) -> WNDPROC {
    // SAFETY: See the function's safety section.
    unsafe { std::mem::transmute::<isize, WNDPROC>(value) }
}

/// The window procedure of egui's window while it has catchers. It sees each message before
/// winit does.
///
/// It fixes one thing: when the mouse moves from egui's window onto a catcher, Windows tells
/// egui's window that the mouse left (a catcher is a child window). winit would then tell egui
/// that the pointer is gone, though the catcher passes the mouse on to it. So this drops that
/// `WM_MOUSELEAVE`, and asks for the next one once the mouse is back over egui's window.
unsafe extern "system" fn parent_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    /// What to do with the message, besides passing it on to winit.
    enum Action {
        /// Don't pass it on.
        Drop,

        /// Ask for the next `WM_MOUSELEAVE`, then pass it on.
        AskForLeave,

        /// Just pass it on.
        Pass,
    }
    let state = SUBCLASSES.with_borrow_mut(|subclasses| {
        let subclass = subclasses.get_mut(&key(hwnd))?;
        let action = match msg {
            WM_MOUSELEAVE if mouse_over_catcher() => {
                subclass.ask_for_leave = true;
                Action::Drop
            }
            // The mouse is back over egui's window itself (not a move that a catcher passes on).
            // Not during a drag, while egui's window captured the mouse: Windows would then send
            // a `WM_MOUSELEAVE` as soon as the mouse is over a page, which ends the drag.
            WM_MOUSEMOVE if subclass.ask_for_leave && !FORWARDING.get() && !has_capture(hwnd) => {
                subclass.ask_for_leave = false;
                Action::AskForLeave
            }
            _ => Action::Pass,
        };
        Some((subclass.previous, action))
    });
    let Some((previous, action)) = state else {
        // SAFETY: The default handling of a message for a live window.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    match action {
        // 0 is what a window procedure returns for a `WM_MOUSELEAVE` it handled.
        Action::Drop => return LRESULT(0),
        Action::AskForLeave => ask_for_leave(hwnd),
        Action::Pass => {}
    }
    // SAFETY: `previous` is winit's window procedure, for this window.
    unsafe { CallWindowProcW(previous, hwnd, msg, wparam, lparam) }
}

/// The window procedure of the catchers. It sends the mouse messages on to egui's window.
unsafe extern "system" fn catcher_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Win32 calls on live windows.
    unsafe {
        let Ok(egui_window) = GetParent(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN
            | WM_RBUTTONUP | WM_RBUTTONDBLCLK | WM_MBUTTONDOWN | WM_MBUTTONUP
            | WM_MBUTTONDBLCLK | WM_XBUTTONDOWN | WM_XBUTTONUP | WM_XBUTTONDBLCLK => {
                if msg == WM_MOUSEMOVE {
                    // To tell egui when the mouse leaves the catcher, below.
                    ask_for_leave(hwnd);
                }
                // `lparam` has the position relative to the catcher. egui's window expects it
                // relative to itself. `wparam` (buttons and keys down) stays the same.
                let mut point = [point_from_lparam(lparam)];
                MapWindowPoints(Some(hwnd), Some(egui_window), &mut point);
                forward(egui_window, msg, wparam, lparam_from_point(point[0]))
            }
            // The position of a wheel message is relative to the screen, so it needs no change.
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => forward(egui_window, msg, wparam, lparam),
            WM_MOUSELEAVE => {
                // If the mouse went to egui's window itself, egui's window gets the moves from
                // now on, and [`parent_proc`] asks for its next `WM_MOUSELEAVE`. Otherwise, such
                // as onto a page, the mouse left egui's window as well.
                let to_egui_or_catcher =
                    window_under_mouse() == Some(egui_window) || mouse_over_catcher();
                if !to_egui_or_catcher {
                    forward(egui_window, WM_MOUSELEAVE, WPARAM(0), LPARAM(0));
                }
                LRESULT(0)
            }
            // Everything else gets the default handling. That includes `WM_SETCURSOR`, which
            // asks which mouse cursor to show: the default asks the parent first, so egui's
            // window sets egui's cursor.
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Sends a message to egui's window, and returns its answer.
///
/// `SendMessageW` calls the window procedure of egui's window right away, on this thread,
/// rather than queuing the message.
fn forward(egui_window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    FORWARDING.set(true);
    // SAFETY: Sends a mouse message to a live window of this thread.
    let result = unsafe { SendMessageW(egui_window, msg, Some(wparam), Some(lparam)) };
    FORWARDING.set(false);
    result
}
