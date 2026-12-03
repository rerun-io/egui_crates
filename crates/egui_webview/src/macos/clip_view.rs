//! [`ClipView`], which clips a `WKWebView` to its visible area.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use egui::{Pos2, Rect};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{
    AnyThread as _, DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    sel,
};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSResponder, NSTrackingArea,
    NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_web_kit::WKWebView;

/// How long the page has to answer a key before [`ClipIvars::pending_edit`] expires.
const PENDING_EDIT_TIMEOUT: Duration = Duration::from_secs(1);

/// The state of a [`ClipView`].
#[derive(Debug, Default)]
pub(super) struct ClipIvars {
    /// The areas where egui takes the pointer, in the clip view's own (flipped) coordinates.
    ///
    /// The clip view's hit-test returns `nil` inside them.
    pub(super) egui_input_areas: RefCell<Vec<Rect>>,

    /// Whether the page sets the cursor, because the window's cursor rects are disabled.
    page_sets_cursor: Cell<bool>,

    /// Where the pointer last was over the page, in window coordinates.
    ///
    /// `None` if the pointer has left the page since.
    last_over_page: Cell<Option<CGPoint>>,

    /// The edit action of the shortcut that last went to the focused page, such as `copy:` for
    /// Cmd-C, and when it went.
    ///
    /// The action runs if the page doesn't handle the key.
    pending_edit: Cell<Option<(Sel, Instant)>>,
}

define_class!(
    /// A view that contains a `WKWebView` and clips it to [`egui::EmbeddedViewOutput::visible`].
    ///
    /// winit's view sets egui's cursor through a cursor rect that covers the whole window, and
    /// `WebKit` doesn't set its cursor while a cursor rect is active. So while the pointer is
    /// over the page, outside egui's input areas, the clip view disables the window's cursor
    /// rects.
    #[derive(Debug)]
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "EguiWebViewClipView"]
    #[ivars = ClipIvars]
    pub(super) struct ClipView;

    impl ClipView {
        /// Uses a top-left origin, like winit's view and egui.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// Returns `nil` for a point in egui's input areas, so `AppKit` delivers the click to
        /// winit's view, and thus to egui.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: CGPoint) -> Option<Retained<NSView>> {
            // `hitTest:` gets `point` in the superview's coordinates.
            // SAFETY: `superview` returns an `NSView`, or nil.
            let superview = unsafe { self.superview() };
            let local = self.convertPoint_fromView(point, superview.as_deref());
            if self.in_egui_input_area(local) {
                None
            } else {
                // SAFETY: The superclass method has the same signature.
                unsafe { msg_send![super(self), hitTest: point] }
            }
        }

        // The tracking area sends these. Don't pass them on to winit's view, which gets its own.

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.pointer_moved(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.pointer_moved(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            // `AppKit` tells the page too.
            self.ivars().last_over_page.set(None);
            self.set_page_sets_cursor(false);
        }

        /// Notes the edit shortcut, such as Cmd-C, that is on its way to the focused page.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let action = edit_action(event).filter(|_| self.has_first_responder());
            self.ivars()
                .pending_edit
                .set(action.map(|action| (action, Instant::now())));
            // SAFETY: The superclass method has the same signature.
            unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }

        /// Does the work of an Edit menu for the focused page.
        ///
        /// `WebKit` sends the command of a key that the page didn't handle up the responder
        /// chain. For a shortcut such as Cmd-C, that command is `noop:`: `AppKit` only acts
        /// on these shortcuts through menu items, and winit's default menu has no Edit menu.
        ///
        /// The page gets the key first, because it can have its own action for it, as a code
        /// editor has for Cmd-Z.
        #[unsafe(method(doCommandBySelector:))]
        fn do_command_by_selector(&self, command: Sel) {
            let pending = self
                .ivars()
                .pending_edit
                .take()
                .filter(|(_, sent)| sent.elapsed() < PENDING_EDIT_TIMEOUT);
            let done = command == sel!(noop:)
                && pending.is_some_and(|(action, _)| {
                    let app = NSApplication::sharedApplication(self.mtm());
                    // SAFETY: `action` is a standard edit action, which takes the sender as
                    // its only argument. Without a target, `AppKit` sends it to the first
                    // responder that has the action, as for a menu item.
                    unsafe { app.sendAction_to_from(action, None, Some(self)) }
                });
            if !done {
                // SAFETY: The superclass method has the same signature.
                unsafe { msg_send![super(self), doCommandBySelector: command] }
            }
        }
    }
);

impl ClipView {
    /// Creates a clip view with an empty frame, where egui takes no pointer input.
    pub(super) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ClipIvars::default());
        // SAFETY: `NSView` supports `init`, which calls `initWithFrame:` with a zero rect.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };

        // `InVisibleRect` makes the tracking area follow the view's visible rect, so its rect
        // is ignored.
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: `this` implements the mouse tracking methods. The tracking area doesn't
        // retain its owner, and `this` retains the tracking area.
        let tracking_area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                CGRect::ZERO,
                options,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&tracking_area);
        this
    }

    /// Gives the cursor back to egui, for example before the view is hidden or removed.
    pub(super) fn release_cursor(&self) {
        self.set_page_sets_cursor(false);
    }

    /// Whether the window's first responder is this view or one of its descendants, such as
    /// the page.
    fn has_first_responder(&self) -> bool {
        self.window()
            .and_then(|window| window.firstResponder())
            .and_then(|responder| responder.downcast::<NSView>().ok())
            .is_some_and(|view| view.isDescendantOf(self))
    }

    /// Whether `local`, in the clip view's own coordinates, is in one of egui's input areas.
    fn in_egui_input_area(&self, local: CGPoint) -> bool {
        #[expect(clippy::cast_possible_truncation)]
        let local = Pos2::new(local.x as f32, local.y as f32);
        self.ivars()
            .egui_input_areas
            .borrow()
            .iter()
            .any(|area| area.contains(local))
    }

    /// Follows the pointer, which `event` reports inside the clip view.
    ///
    /// The page has the pointer, and sets the cursor, outside egui's input areas.
    fn pointer_moved(&self, event: &NSEvent) {
        let in_window = event.locationInWindow();
        let local = self.convertPoint_fromView(in_window, None);
        let over_page = !self.in_egui_input_area(local);
        let ClipIvars { last_over_page, .. } = self.ivars();
        if over_page {
            last_over_page.set(Some(in_window));
        } else if let Some(last_over_page) = last_over_page.take() {
            self.send_pointer_left(event, last_over_page);
        }
        self.set_page_sets_cursor(over_page);
    }

    /// Tells the page that the pointer left it, at the time of `event`.
    ///
    /// `WebKit` ignores the pointer where another view is on top of the page, as winit's view
    /// is in egui's input areas. But it doesn't tell the page when the pointer moves into such
    /// an area, so the element that the pointer was over would keep its hover style. See
    /// `WKMouseTrackingObserver` in `WebKit`'s `WebViewImpl.mm`.
    ///
    /// `last_over_page` is where the pointer last was over the page, in window coordinates.
    fn send_pointer_left(&self, event: &NSEvent, last_over_page: CGPoint) {
        let (modifiers, timestamp, window) = (
            event.modifierFlags(),
            event.timestamp(),
            event.windowNumber(),
        );
        let moved = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::MouseMoved,
            last_over_page,
            modifiers,
            timestamp,
            window,
            None,
            0,
            0,
            0.0,
        );
        // `WebKit` takes the location of an exit as the new place of the pointer. A point
        // outside the window is outside the page.
        let outside = CGPoint::new(-1.0, -1.0);
        // SAFETY: The event needs no user data.
        let exited = unsafe {
            NSEvent::enterExitEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_trackingNumber_userData(
                NSEventType::MouseExited,
                outside,
                modifiers,
                timestamp,
                window,
                None,
                0,
                0,
                std::ptr::null_mut(),
            )
        };
        let (Some(moved), Some(exited)) = (moved, exited) else {
            return;
        };
        for owner in self.page_pointer_trackers() {
            // `WebKit` only passes an exit on if the page was on top at the last place of the
            // pointer that it saw. It may have seen `event` already, so first show it the
            // last place over the page again.
            // SAFETY: `page_pointer_trackers` checked that the owner has these methods, which
            // take an event as their only argument.
            unsafe {
                let _: () = msg_send![&*owner, mouseMoved: &*moved];
                let _: () = msg_send![&*owner, mouseExited: &*exited];
            }
        }
    }

    /// The objects that `AppKit` tells of the pointer's moves over the page, for `WebKit`.
    fn page_pointer_trackers(&self) -> Vec<Retained<AnyObject>> {
        let options =
            NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::MouseMoved;
        let mut owners = Vec::new();
        for view in self.subviews() {
            let Ok(page) = view.downcast::<WKWebView>() else {
                continue;
            };
            for area in page.trackingAreas() {
                let Some(owner) = area.owner().filter(|_| area.options().contains(options)) else {
                    continue;
                };
                // A responder would pass the events on, up to this view.
                let is_responder = owner.downcast_ref::<NSResponder>().is_some();
                let class = owner.class();
                if !is_responder
                    && class.responds_to(sel!(mouseMoved:))
                    && class.responds_to(sel!(mouseExited:))
                {
                    owners.push(owner);
                }
            }
        }
        owners
    }

    fn set_page_sets_cursor(&self, page_sets_cursor: bool) {
        if self.ivars().page_sets_cursor.replace(page_sets_cursor) == page_sets_cursor {
            return;
        }
        let Some(window) = self.window() else {
            return;
        };
        if page_sets_cursor {
            window.disableCursorRects();
            // Disabling alone leaves the cursor of the cursor rect the pointer is in active.
            window.discardCursorRects();
        } else {
            window.enableCursorRects();
            // Reapply egui's cursor, which the page may have replaced.
            // SAFETY: `superview` returns an `NSView`, or nil.
            if let Some(superview) = unsafe { self.superview() } {
                window.invalidateCursorRectsForView(&superview);
            }
        }
    }
}

/// The action of the Edit menu item that `event` is the standard shortcut of, if any.
fn edit_action(event: &NSEvent) -> Option<Sel> {
    // Other flags, such as Caps Lock, don't change the shortcut.
    let modifiers = event.modifierFlags()
        & (NSEventModifierFlags::Command
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option
            | NSEventModifierFlags::Shift);
    let shift = modifiers.contains(NSEventModifierFlags::Shift);
    if modifiers.difference(NSEventModifierFlags::Shift) != NSEventModifierFlags::Command {
        return None;
    }
    // With Cmd held, `characters` has the Latin letter also on layouts such as Russian and
    // "Dvorak - QWERTY ⌘", like the shortcuts of menu items.
    let key = event.characters()?.to_string().to_lowercase();
    match (key.as_str(), shift) {
        ("a", false) => Some(sel!(selectAll:)),
        ("c", false) => Some(sel!(copy:)),
        ("v", false) => Some(sel!(paste:)),
        ("x", false) => Some(sel!(cut:)),
        ("z", false) => Some(sel!(undo:)),
        ("z", true) => Some(sel!(redo:)),
        _ => None,
    }
}
