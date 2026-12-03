//! [`ClipView`], which clips a `WKWebView` to its visible area.

use std::cell::{Cell, RefCell};

use egui::{Pos2, Rect};
use objc2::rc::Retained;
use objc2::{
    AnyThread as _, DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::{NSEvent, NSTrackingArea, NSTrackingAreaOptions, NSView};
use objc2_core_foundation::{CGPoint, CGRect};

#[derive(Debug, Default)]
pub(super) struct ClipIvars {
    /// The areas where egui takes the pointer, in the clip view's own (flipped) coordinates.
    ///
    /// The clip view's hit-test returns `nil` inside them.
    pub(super) egui_input_areas: RefCell<Vec<Rect>>,

    /// Whether the page sets the cursor, because the window's cursor rects are disabled.
    page_sets_cursor: Cell<bool>,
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
            self.update_cursor_owner(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.update_cursor_owner(event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.set_page_sets_cursor(false);
        }
    }
);

impl ClipView {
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

    /// Lets the page set the cursor while the pointer is outside egui's input areas.
    fn update_cursor_owner(&self, event: &NSEvent) {
        let local = self.convertPoint_fromView(event.locationInWindow(), None);
        self.set_page_sets_cursor(!self.in_egui_input_area(local));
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
