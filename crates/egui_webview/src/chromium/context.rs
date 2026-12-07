//! What the CEF handlers of one page, its widget and its backend share.

use std::sync::Arc;
use std::sync::mpsc;

use egui::mutex::{Mutex, MutexGuard};
use egui::{CursorIcon, FocusDirection, Pos2, Rect, Vec2, ViewportId};

use super::handlers::ContextMenu;
use super::layer::Layer;
use crate::{JavaScript, WebViewEvent};

/// What the CEF handlers of one page share with its widget and its [`super::CefBackend`].
///
/// It is also the page's [`crate::PageWidget`], the half that runs in egui's pass.
pub struct Context {
    pub egui_ctx: egui::Context,

    /// Carries what happened in the page to [`crate::Backend::take_events`].
    events: mpsc::Sender<WebViewEvent>,

    /// Lock it with [`Self::lock_state`].
    ///
    /// Never keep this locked across a call into CEF. CEF can run a handler before it returns,
    /// and the handler locks the state too. Where CEF has its own thread, the handlers also
    /// lock it there, at any time.
    state: Mutex<State>,
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("egui_ctx", &self.egui_ctx)
            .field("events", &self.events)
            // Leaves out `state`, because locking it here could deadlock with a CEF handler.
            .finish_non_exhaustive()
    }
}

/// The popup's painted rect and the translation from it to CEF's original view coordinates.
#[derive(Clone, Copy, Debug)]
pub struct PopupPlacement {
    /// Where egui paints the popup, in view points.
    pub rect: Rect,
    offset: Vec2,
}

impl PopupPlacement {
    /// Places the requested popup inside the view where possible.
    pub fn new(view_size: Vec2, requested: Rect) -> Self {
        let min = requested
            .min
            .min((view_size - requested.size()).to_pos2())
            .max(Pos2::ZERO);
        Self {
            rect: Rect::from_min_size(min, requested.size()),
            offset: requested.min - min,
        }
    }

    /// Maps a pointer position in the view to the coordinates CEF uses for hit testing.
    pub fn cef_position(self, pos: Pos2) -> Pos2 {
        let Rect { min, max } = self.rect;
        if min.x <= pos.x && pos.x < max.x && min.y <= pos.y && pos.y < max.y {
            pos + self.offset
        } else {
            pos
        }
    }
}

/// Everything about a page that changes while it lives.
#[derive(Debug)]
pub struct State {
    /// The size of the view in whole points, and the pixels per point.
    ///
    /// CEF's view coordinates (DIPs) are egui points, with the origin at the view's top-left.
    pub size: (Vec2, f32),
    /// The size in pixels of the view that CEF last asked for, and so the size of the frames
    /// it should paint. See [`State::is_frame_current`].
    pub asked_pixels: Option<Vec2>,
    /// The latest frame of the page.
    pub view: Layer,
    /// The latest frame of the popup widget, such as the drop-down list of a `<select>`.
    pub popup: Layer,
    /// The popup widget's rect in view points, while it is open.
    pub popup_placement: Option<PopupPlacement>,
    pub cursor: CursorIcon,
    pub tooltip: Option<String>,
    /// Whether CEF last asked for a virtual keyboard, which it does when an editable element
    /// gains focus by a click or after one. See [`State::editable`].
    pub keyboard_requested: bool,
    /// Whether the element that last gained focus in any of the page's frames is editable, as
    /// the render process reports it. See [`State::editable`].
    pub focused_node_editable: bool,
    /// Whether the main frame's current load failed, so that its end isn't reported as
    /// [`crate::WebViewEvent::Loaded`].
    pub load_failed: bool,
    /// The text cursor at the end of the IME composition, in view points, for placing the IME's
    /// candidate window.
    pub text_cursor: Option<Rect>,
    /// The context menu CEF asked to show, until egui closes it.
    pub context_menu: Option<ContextMenu>,
    /// Which way Tab left the page, until [`crate::Backend::poll_focus_left`] picks it up.
    pub took_focus_away: Option<FocusDirection>,

    /// See [`crate::Backend::set_document_start_script`].
    pub document_start_script: Option<JavaScript>,

    /// What the widget wrote down in its passes, until the backend acts on it after the pass.
    pub inbox: Inbox,
    /// The root viewport's pass (see [`egui::Context::cumulative_pass_nr_for`]) that last showed
    /// the page.
    pub shown_pass: Option<u64>,
}

impl State {
    /// Whether a frame of `size` pixels has the size that CEF last asked for.
    ///
    /// During a resize, CEF can paint a frame at the old size after it asked for the new one.
    /// It scales the page, which already has the new layout, to fit that frame. So such a frame
    /// shows the page a few percent too small, and must be dropped.
    pub fn is_frame_current(&self, size: [usize; 2]) -> bool {
        // CEF rounds a fractional size in its own way, so allow a pixel of difference.
        self.asked_pixels.is_none_or(|asked| {
            let [width, height] = size;
            (asked.x - width as f32).abs() <= 1.0 && (asked.y - height as f32).abs() <= 1.0
        })
    }

    /// Whether an editable element of the page has focus, so that the IME should be enabled.
    ///
    /// Either signal is enough. CEF doesn't ask for a virtual keyboard when an element gains
    /// focus before the user has interacted with the page, such as with `autofocus`. The
    /// render process reports every focus change.
    pub fn editable(&self) -> bool {
        self.keyboard_requested || self.focused_node_editable
    }
}

/// What the page's widget saw and did in its passes, for the backend.
///
/// The widget can't reach the browser. So it writes this down during the pass, and the backend
/// tells the browser after the pass.
#[derive(Debug, Default)]
pub struct Inbox {
    /// Release any pointer capture before replaying input after the widget was disabled.
    pub release_pointer: bool,

    /// The input of each pass that showed the page, oldest first.
    pub batches: Vec<super::input::Batch>,

    /// The context menu that egui closed, and the ID of the command the user picked, if any.
    pub menu_done: Option<(ContextMenu, Option<i32>)>,
}

impl Context {
    /// Returns the context of a new page, and the receiving end of the page's events.
    pub fn new(egui_ctx: &egui::Context) -> (Arc<Self>, mpsc::Receiver<WebViewEvent>) {
        let (events, receiver) = mpsc::channel();
        let state = State {
            size: (egui::vec2(1.0, 1.0), egui_ctx.pixels_per_point()),
            asked_pixels: None,
            view: Layer::default(),
            popup: Layer::default(),
            popup_placement: None,
            cursor: CursorIcon::Default,
            tooltip: None,
            keyboard_requested: false,
            focused_node_editable: false,
            load_failed: false,
            text_cursor: None,
            context_menu: None,
            took_focus_away: None,
            document_start_script: None,
            inbox: Inbox::default(),
            shown_pass: None,
        };
        let context = Arc::new(Self {
            egui_ctx: egui_ctx.clone(),
            events,
            state: Mutex::new(state),
        });
        super::runtime::register_page(&context);
        (context, receiver)
    }

    /// Locks the state. This can wait for the other thread, where CEF has its own.
    pub fn lock_state(&self) -> MutexGuard<'_, State> {
        profiling::function_scope!();
        self.state.lock()
    }

    /// Queues `event` for [`crate::Backend::take_events`], and requests a repaint so that the
    /// widget picks it up.
    pub fn send(&self, event: WebViewEvent) {
        if let Err(mpsc::SendError(event)) = self.events.send(event) {
            // CEF closes a browser some time after its backend is dropped. Nobody receives the
            // events of a page in between.
            log::debug!("egui_webview: dropped an event of a closed page: {event:?}");
        } else {
            self.request_repaint();
        }
    }

    /// Requests a repaint of the root viewport, which is the one that shows the page.
    ///
    /// CEF calls the handlers on its own thread, or during a pass of whichever viewport runs
    /// the message loop work. Neither is necessarily a pass of the root.
    pub fn request_repaint(&self) {
        // This can wait for egui's context, which egui's thread may have locked.
        profiling::function_scope!();
        self.egui_ctx.request_repaint_of(ViewportId::ROOT);
    }
}

#[cfg(test)]
mod tests {
    use egui::{pos2, vec2};

    use super::*;

    #[test]
    fn shifted_popup_maps_only_its_painted_pixels() {
        let requested = Rect::from_min_size(pos2(80.0, 90.0), vec2(40.0, 30.0));
        let popup = PopupPlacement::new(Vec2::splat(100.0), requested);
        assert_eq!(popup.cef_position(pos2(60.0, 70.0)), requested.min);
        assert_eq!(popup.cef_position(pos2(99.0, 99.0)), pos2(119.0, 119.0));
        for outside in [pos2(59.0, 80.0), pos2(100.0, 80.0), pos2(80.0, 100.0)] {
            assert_eq!(popup.cef_position(outside), outside);
        }
    }
}
