//! The Windows backend: a `WebView2`, created through wry, below egui's surface.
//!
//! wry shows the page in a *child window* of egui's window: a rectangle of its own inside egui's
//! window, which the `WebView2` processes draw into. Windows draws child windows over their
//! parent, so egui presents into a `DirectComposition` visual (a layer that Windows composites)
//! that egui-wgpu places above them ([`apply_wgpu_configuration`]). egui clears the visible rect
//! of each webview to transparent ([`egui::Shape::Clear`]), so the page shows through egui's
//! surface, and the egui layers above the webview, such as windows and popups, blend over it.
//!
//! A child window also takes all mouse input inside its rect, away from egui's window. Where egui
//! takes the input instead ([`EmbeddedViewOutput::egui_input_areas`]), an invisible window above
//! the page takes it, and passes it on to egui's window ([`input_catcher`], which also explains
//! the Win32 terms). Where several pages overlap, their windows are stacked in egui's order
//! ([`stacking`]).
//!
//! Each page's window is also clipped to the part of it that isn't scrolled out of view, with a
//! window region ([`SetWindowRgn`]): the rectangles outside of which a window neither shows nor
//! gets input.
//!
//! Without that `DirectComposition` visual, as with eframe's glow renderer or a wgpu instance
//! that the app created without DX12, the page windows cover egui. The backend notices this when
//! it creates a page ([`egui_presents_above_child_windows`]) and logs a warning. It then puts
//! the page above egui's surface ([`egui::EmbeddedViewPlacement::Above`]), and its region also
//! leaves out everything egui paints over it, such as windows and popups. Their shadows and
//! rounded corners don't show over the page, and the page is hidden while egui covers it, or
//! takes all of its input, as under the backdrop of a modal. The catcher still takes the input
//! that egui takes over the shown part of the page, such as in the resize margins of egui's
//! windows.
//!
//! `WebView2` can focus the page's first or last element itself ([`MoveFocus`]), and it raises
//! `MoveFocusRequested` when Tab leaves the page.
//!
//! [`MoveFocus`]: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller::MoveFocus

#![expect(unsafe_code)] // Win32

mod input_catcher;
mod page_events;
mod stacking;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::{Context, EmbeddedViewOutput, FocusDirection, Rect, Theme};
use raw_window_handle::RawWindowHandle;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_MOVE_FOCUS_REASON, COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
};
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, FocusChangedEventHandler,
    MoveFocusRequestedEventHandler,
};
use windows::Win32::Foundation::{DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED, HWND, RECT};
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice2, IDCompositionDevice};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRectRgnIndirect, RGN_ERROR, RGN_OR, SetWindowRgn,
};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::core::{HSTRING, Owned};
use wry::WebViewExtWindows as _;

use crate::wry_page::{WryError, WryPage};
use crate::{
    Backend, CommandKind, EmbeddedWidget, Error, JavaScript, PageTrust, PageWidget, WebViewEvent,
    WebViewSource,
};

/// Whether the last page found egui's surface below the page windows, so that pages go above
/// egui. [`default_widget`] reads it, since it can't see a window.
static PAGES_ABOVE_EGUI: AtomicBool = AtomicBool::new(false);

/// Configures wgpu so that egui draws over the pages. Apply it to eframe's
/// `NativeOptions::wgpu_options` before [`crate::WebViewInstance::new`] creates a page.
///
/// Makes egui present into a `DirectComposition` visual above the window's child windows
/// ([`egui_wgpu::WgpuConfiguration::present_above_child_windows`]), and selects wgpu's DX12
/// backend, which that needs.
///
/// It can only select the backend of a wgpu instance that eframe creates
/// ([`egui_wgpu::WgpuSetup::CreateNew`]). For any other `config.wgpu_setup` it logs a warning,
/// and the app must create its instance with `wgpu::Backends::DX12`.
///
/// The window must also be transparent (`ViewportBuilder::with_transparent(true)`), so that the
/// pages show where egui clears its surface.
pub fn apply_wgpu_configuration(config: &mut egui_wgpu::WgpuConfiguration) {
    config.present_above_child_windows = true;
    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut config.wgpu_setup {
        setup.instance_descriptor.backends = wgpu::Backends::DX12;
    } else {
        log::warn!(
            "egui_webview: can't configure a wgpu instance that the app created. egui only \
             draws over the pages if the app created the instance with `wgpu::Backends::DX12`"
        );
    }
}

/// Whether egui presents its surface above the child windows of `hwnd`, its window, which are the
/// page windows.
///
/// egui-wgpu does that with a topmost `DirectComposition` target of the window
/// ([`egui_wgpu::WgpuConfiguration::present_above_child_windows`]). A window has at most one
/// topmost target, so creating another one fails exactly when egui-wgpu has one. The target
/// created here is dropped right away, before anything is shown in it, which leaves the window
/// as it was.
///
/// The check only needs egui's window, so it also works with glow, or a wgpu instance that the
/// app created. It keeps working once egui-wgpu uses wgpu's own
/// `Dx12SwapchainKind::DxgiFromTopmostVisual` (gfx-rs/wgpu#11392), which creates the same
/// topmost target.
fn egui_presents_above_child_windows(hwnd: HWND) -> bool {
    let topmost = true;
    // SAFETY: COM calls on the device created here, and on a live window. Without a rendering
    // device, `DCompositionCreateDevice2` creates a device that hosts swap chains.
    let target = unsafe {
        DCompositionCreateDevice2::<_, IDCompositionDevice>(None::<&windows::core::IUnknown>)
            .and_then(|device| device.CreateTargetForHwnd(hwnd, topmost))
    };
    match target {
        Ok(_target) => false,
        Err(err) if err.code() == DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED => true,
        Err(err) => {
            log::debug!("egui_webview: can't tell how egui presents: {err}");
            false
        }
    }
}

/// Logs a warning, once, that egui can't blend over the pages.
fn warn_no_blending_over_pages() {
    static WARN: std::sync::Once = std::sync::Once::new();

    WARN.call_once(|| {
        log::warn!(
            "egui_webview: on Windows, with this renderer setup, egui can't blend over web \
             pages: shadows \
             and rounded corners are missing over pages, and modals hide pages instead of \
             dimming them. To fix it, use eframe's wgpu renderer, call \
             `egui_webview::platform::win32::apply_wgpu_configuration`, and make the window \
             transparent."
        );
    });
}

/// The widget of the pages that [`WryBackend::new`] creates: the widget of the last page that
/// was created, or of a page below egui before the first one.
pub(crate) fn default_widget() -> Arc<dyn PageWidget> {
    Arc::new(EmbeddedWidget::new(
        PAGES_ABOVE_EGUI.load(Ordering::Relaxed),
    ))
}

/// Where the page goes, in physical pixels.
#[derive(Clone, Debug, PartialEq)]
struct Placement {
    /// The page's rect, relative to the client area of egui's window, in whole pixels.
    bounds: Rect,

    /// The window region of the page, relative to [`Self::bounds`]: the part that isn't
    /// scrolled out of view, and above egui, isn't painted over by egui.
    region: Vec<RECT>,

    /// The window region of the [`input_catcher::InputCatcher`], relative to
    /// [`Self::bounds`]: the parts of [`Self::region`] where egui takes the mouse input from the
    /// page.
    catcher_region: Vec<RECT>,

    /// Whether the page gets any mouse input. If not, egui takes all the input, as under a
    /// modal.
    takes_input: bool,

    /// [`EmbeddedViewOutput::z_index`]: where the page goes in the stack of page windows.
    z_index: usize,
}

/// `rect`, in egui's points, in physical pixels, rounded to whole pixels.
fn to_pixels(rect: Rect, pixels_per_point: f32) -> Rect {
    Rect::from_min_max(
        (rect.min * pixels_per_point).round(),
        (rect.max * pixels_per_point).round(),
    )
}

/// `rect`, in whole pixels, as the Win32 `RECT` that window regions are made of.
#[expect(clippy::cast_possible_truncation)]
fn to_win32_rect(rect: Rect) -> RECT {
    RECT {
        left: rect.min.x as i32,
        top: rect.min.y as i32,
        right: rect.max.x as i32,
        bottom: rect.max.y as i32,
    }
}

/// The script that `WebView2` runs at the start of every document.
#[derive(Debug, Default)]
struct DocumentStartScript {
    /// Counts the calls to [`Backend::set_document_start_script`], so that a script that
    /// `WebView2` finishes adding after a later call is known to be outdated.
    generation: u64,

    /// The ID that `WebView2` gave the script, once it has added it.
    id: Option<HSTRING>,
}

/// Shows the page in a `WebView2` under egui's surface.
#[derive(Debug)]
pub struct WryBackend {
    page: WryPage,

    /// Whether the page is above egui's surface, because egui can't present above it.
    above_egui: bool,

    /// Takes the mouse input from the page where egui takes it.
    catcher: input_catcher::InputCatcher,

    /// Whether the `WebView2` controller has the keyboard focus, set by its `GotFocus` and
    /// `LostFocus` events.
    focused: Rc<Cell<bool>>,

    /// The direction in which Tab left the page since the last [`Backend::poll_focus_left`],
    /// set by `MoveFocusRequested`.
    focus_left: Rc<Cell<Option<FocusDirection>>>,

    /// The placement last applied to the page's window. `None` while hidden, which is how the
    /// page starts.
    last: Option<Placement>,

    /// The outer rect of egui's window when last checked, to detect when the window moves.
    last_window_rect: Option<Rect>,

    /// A [`Backend::focus`] deferred until the page is shown, because a hidden `WebView2`
    /// doesn't take the focus.
    ///
    /// Also set when a focused page is hidden, so that it gets the focus back when shown again.
    pending_focus: Option<FocusDirection>,

    document_start_script: Rc<RefCell<DocumentStartScript>>,
}

impl WryBackend {
    /// Creates a hidden page that loads `source`, in a child window of `window`.
    ///
    /// # Errors
    /// If `window` has no Win32 window handle, or if the webview can't be created, for example
    /// because the `WebView2` Runtime isn't installed.
    pub fn new(
        ctx: &Context,
        source: &WebViewSource,
        window: &impl raw_window_handle::HasWindowHandle,
    ) -> Result<Self, Error> {
        profiling::function_scope!();
        let handle = window.window_handle().map_err(WryError::from)?;
        let RawWindowHandle::Win32(win32_handle) = handle.as_raw() else {
            return Err(Error::UnsupportedWindow("it has no Win32 window handle"));
        };
        let egui_window = HWND(win32_handle.hwnd.get() as *mut core::ffi::c_void);
        let above_egui = !egui_presents_above_child_windows(egui_window);
        PAGES_ABOVE_EGUI.store(above_egui, Ordering::Relaxed);
        if above_egui {
            warn_no_blending_over_pages();
        }

        let page = WryPage::new(ctx, source, &handle)?;
        // Created after the page, so that it is above the page.
        let catcher = input_catcher::InputCatcher::new(egui_window)?;

        page_events::install(&page.webview.webview(), &page.send_event).map_err(WryError::from)?;

        let focused = Rc::new(Cell::new(false));
        let focus_left = Rc::new(Cell::new(None));
        let controller = page.webview.controller();
        let mut token = 0;
        // SAFETY: `controller` is a live `ICoreWebView2Controller`, and `token` is a valid
        // out-pointer for each call. The controller keeps its own reference to each handler.
        unsafe {
            controller
                .add_GotFocus(
                    &FocusChangedEventHandler::create(Box::new({
                        let (ctx, focused) = (ctx.clone(), Rc::clone(&focused));
                        move |_, _| {
                            focused.set(true);
                            ctx.request_repaint();
                            Ok(())
                        }
                    })),
                    &raw mut token,
                )
                .map_err(WryError::from)?;
            controller
                .add_LostFocus(
                    &FocusChangedEventHandler::create(Box::new({
                        let focused = Rc::clone(&focused);
                        move |_, _| {
                            focused.set(false);
                            Ok(())
                        }
                    })),
                    &raw mut token,
                )
                .map_err(WryError::from)?;
            controller
                .add_MoveFocusRequested(
                    &MoveFocusRequestedEventHandler::create(Box::new({
                        let (ctx, focus_left) = (ctx.clone(), Rc::clone(&focus_left));
                        move |_, args| {
                            let Some(args) = args else {
                                return Ok(());
                            };
                            let mut reason = COREWEBVIEW2_MOVE_FOCUS_REASON::default();
                            args.Reason(&raw mut reason)?;
                            let direction = if reason == COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS {
                                FocusDirection::Previous
                            } else {
                                FocusDirection::Next
                            };
                            focus_left.set(Some(direction));
                            ctx.request_repaint();
                            // `WebView2` keeps the focus until the webview calls `blur`, which
                            // gives it to egui.
                            args.SetHandled(true)
                        }
                    })),
                    &raw mut token,
                )
                .map_err(WryError::from)?;
        }

        Ok(Self {
            page,
            above_egui,
            catcher,
            focused,
            focus_left,
            last: None,
            last_window_rect: None,
            pending_focus: None,
            document_start_script: Rc::default(),
        })
    }

    /// Reports the error of a call to wry or `WebView2` for the webview's own work, if any, as a
    /// [`WebViewEvent::CommandFailed`].
    fn report_internal(&self, result: Result<(), impl Into<WryError>>) {
        self.page.report(
            CommandKind::Internal,
            result.map_err(|err| err.into().into()),
        );
    }

    /// Notifies `WebView2` when egui's window has moved, so that the page's popups, such as
    /// `<select>` dropdowns, open at the right screen position.
    fn track_window(&mut self, ctx: &Context) {
        let window_rect = ctx.input(|input| input.viewport().outer_rect);
        if window_rect != self.last_window_rect {
            self.last_window_rect = window_rect;
            // SAFETY: A COM call without arguments on a live controller.
            self.report_internal(unsafe {
                self.page
                    .webview
                    .controller()
                    .NotifyParentWindowPositionChanged()
            });
        }
    }

    /// Where the page goes for `output`, in physical pixels. `None` if the page is above egui and
    /// egui covers it, or takes all of its input.
    fn placement(&self, ctx: &Context, output: &EmbeddedViewOutput) -> Option<Placement> {
        let pixels_per_point = ctx.pixels_per_point();
        let bounds = to_pixels(output.rect, pixels_per_point);
        // The region is relative to the page window.
        let relative = |rect: Rect| {
            to_win32_rect(to_pixels(rect, pixels_per_point).translate(-bounds.min.to_vec2()))
        };

        // A window region clips drawing as well as input. Below egui, the page's region only
        // clips it to what's visible. Above egui, it also leaves out where egui paints over the
        // page, and the page is hidden while egui covers it, or takes all of its input, as under
        // a modal.
        let takes_input = !output.view_input_areas().is_empty();
        let region = if self.above_egui {
            let region = output.view_paint_areas();
            if region.is_empty() || !takes_input {
                return None;
            }
            region
        } else {
            vec![output.visible]
        };
        // The catcher above the page takes the input where egui takes it. Where the region leaves
        // the page out, egui's window gets the input without it.
        let catcher_region = output
            .egui_input_areas
            .iter()
            .flat_map(|input| region.iter().map(|shown| input.intersect(*shown)))
            .filter(Rect::is_positive)
            .map(relative)
            .collect();
        Some(Placement {
            bounds,
            region: region.into_iter().map(relative).collect(),
            catcher_region,
            takes_input,
            z_index: output.z_index,
        })
    }

    /// Applies the parts of `placement` that differ from [`Self::last`].
    ///
    /// While scrolling, often only the bounds change, since the region is relative to them.
    fn show(&self, placement: &Placement) {
        let Placement {
            bounds,
            region,
            catcher_region,
            takes_input,
            z_index,
        } = placement;
        let last = self.last.as_ref();
        let hwnd = self.page.webview.hwnd();

        if last.map(|last| &last.bounds) != Some(bounds) {
            self.report_internal(self.page.webview.set_bounds(wry::Rect {
                position: wry::dpi::PhysicalPosition::new(bounds.min.x, bounds.min.y).into(),
                size: wry::dpi::PhysicalSize::new(bounds.width(), bounds.height()).into(),
            }));
        }
        if last.map(|last| &last.region) != Some(region) {
            self.report_internal(set_window_region(hwnd, region));
        }
        if last.map(|last| (&last.bounds, &last.catcher_region)) != Some((bounds, catcher_region)) {
            self.report_internal(self.catcher.place(&to_win32_rect(*bounds), catcher_region));
        }
        if last.map(|last| last.z_index) != Some(*z_index) {
            stacking::set_z_index(hwnd, self.catcher.hwnd(), *z_index);
        }
        if last.map(|last| last.takes_input) != Some(*takes_input) {
            // A disabled window gets no input: Windows sends the mouse input over it to its
            // parent, egui's window. This covers the whole page, as under a modal's backdrop.
            // SAFETY: `hwnd` is the live window of the page.
            let _was_disabled = unsafe { EnableWindow(hwnd, *takes_input) };
        }
        if last.is_none() {
            self.report_internal(self.page.webview.set_visible(true));
        }
    }
}

/// Sets the window region of `hwnd` to the union of `rects`, which are relative to the window's
/// top-left corner. Outside of them, the window neither shows nor gets the mouse.
///
/// # Errors
/// If Windows fails to create the region, or to give it to the window.
fn set_window_region(hwnd: HWND, rects: &[RECT]) -> Result<(), WryError> {
    // SAFETY: GDI calls on regions that `Owned` deletes, except for the one that `SetWindowRgn`
    // takes ownership of when it succeeds.
    unsafe {
        let region = Owned::new(CreateRectRgn(0, 0, 0, 0));
        if region.is_invalid() {
            return Err(WryError::WindowRegion);
        }
        for rect in rects {
            let rect = Owned::new(CreateRectRgnIndirect(rect));
            if rect.is_invalid()
                || CombineRgn(Some(*region), Some(*region), Some(*rect), RGN_OR) == RGN_ERROR
            {
                return Err(WryError::WindowRegion);
            }
        }
        if SetWindowRgn(hwnd, Some(*region), true) == 0 {
            return Err(WryError::WindowRegion);
        }
        #[expect(clippy::mem_forget, reason = "The window owns the region now")]
        std::mem::forget(region);
    }
    Ok(())
}

impl Backend for WryBackend {
    fn name(&self) -> &'static str {
        "wry (WebView2)"
    }

    fn load(&mut self, source: &WebViewSource) {
        self.page.report(CommandKind::Load, self.page.load(source));
    }

    fn evaluate_script(&mut self, script: &JavaScript) {
        self.page.report(
            CommandKind::EvaluateScript,
            self.page.evaluate_script(script),
        );
    }

    fn reload(&mut self) {
        self.page.reload();
    }

    fn back(&mut self) {
        self.page.back();
    }

    fn forward(&mut self) {
        self.page.forward();
    }

    fn can_go_back(&self) -> bool {
        self.page.can_go_back()
    }

    fn can_go_forward(&self) -> bool {
        self.page.can_go_forward()
    }

    fn widget(&self) -> Arc<dyn PageWidget> {
        Arc::new(EmbeddedWidget::new(self.above_egui))
    }

    fn set_document_start_script(&mut self, script: Option<&JavaScript>) {
        // wry only takes such scripts when it creates the webview
        // (`WebViewBuilder::with_initialization_script_for_main_only`), and can't replace or
        // remove them later, so this uses `WebView2` directly.
        let webview = self.page.webview.webview();
        let generation = {
            let mut state = self.document_start_script.borrow_mut();
            state.generation += 1;
            if let Some(id) = state.id.take() {
                // SAFETY: A COM call with a valid string on a live webview.
                self.report_internal(unsafe {
                    webview.RemoveScriptToExecuteOnDocumentCreated(&id)
                });
            }
            state.generation
        };
        let Some(JavaScript(source)) = script else {
            return;
        };
        // `WebView2` runs the script in every frame, also in the `<iframe>`s of other sites.
        let source = format!("if (window === window.top) {{\n{source}\n}}");

        // `WebView2` adds the script asynchronously, and only then tells its ID.
        let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new({
            let webview = webview.clone();
            let state = Rc::clone(&self.document_start_script);
            let send_event = Rc::clone(&self.page.send_event);
            move |result, id| {
                let result = result.and_then(|()| {
                    let id = HSTRING::from(id);
                    let mut state = state.borrow_mut();
                    if state.generation == generation {
                        state.id = Some(id);
                        Ok(())
                    } else {
                        // A later call replaced this script while `WebView2` added it.
                        // SAFETY: A COM call with a valid string on a live webview.
                        unsafe { webview.RemoveScriptToExecuteOnDocumentCreated(&id) }
                    }
                });
                // `WebView2` drops the error that the handler returns.
                if let Err(err) = result {
                    send_event(WebViewEvent::CommandFailed {
                        command: CommandKind::Internal,
                        error: WryError::from(err).into(),
                    });
                }
                Ok(())
            }
        }));
        // SAFETY: A COM call with a valid string and handler on a live webview.
        self.report_internal(unsafe {
            webview.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(source), &handler)
        });
    }

    fn apply_style(&mut self, script: &JavaScript) {
        self.page
            .report(CommandKind::Internal, self.page.evaluate_script(script));
    }

    fn set_trust(&mut self, _trust: PageTrust) {
        // `WebView2` keeps every page in a process apart from the app.
    }

    fn set_theme(&mut self, theme: Theme) {
        // This sets `PreferredColorScheme` of the `WebView2` profile, which the page sees as its
        // `prefers-color-scheme`. Pages that share the profile all get the theme.
        self.report_internal(self.page.webview.set_theme(match theme {
            Theme::Dark => wry::Theme::Dark,
            Theme::Light => wry::Theme::Light,
        }));
    }

    fn place(&mut self, ctx: &Context, output: Option<&EmbeddedViewOutput>) {
        profiling::function_scope!();
        self.page.set_zoom(ctx.zoom_factor());
        let placement = output.and_then(|output| self.placement(ctx, output));
        if placement.is_some() {
            self.track_window(ctx);
        }
        if self.last == placement {
            return;
        }
        if let Some(placement) = &placement {
            self.show(placement);
        } else {
            // A hidden page keeps the keyboard focus and keeps receiving key events. Give the
            // focus to egui, and give it back to the page when the page is shown again.
            if self.focused.get() {
                self.blur();
                self.pending_focus = Some(FocusDirection::None);
            }
            self.report_internal(self.page.webview.set_visible(false));
            self.catcher.hide();
        }
        self.last = placement;
        if self.last.is_some()
            && let Some(direction) = self.pending_focus.take()
        {
            self.focus(direction);
        }
    }

    fn focus(&mut self, direction: FocusDirection) {
        if self.last.is_none() {
            self.pending_focus = Some(direction);
            return;
        }
        let reason = match direction {
            FocusDirection::Next => COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT,
            FocusDirection::Previous => COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS,
            _ => COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
        };
        // SAFETY: A COM call with a valid enum value on a live controller.
        self.report_internal(unsafe { self.page.webview.controller().MoveFocus(reason) });
    }

    fn blur(&mut self) {
        self.pending_focus = None;
        if self.focused.get() {
            self.report_internal(self.page.webview.focus_parent());
            // Clear the flag now: `LostFocus` arrives later, and until then the webview would
            // read the stale `true` as the page taking the focus back.
            self.focused.set(false);
        }
    }

    fn has_focus(&self) -> bool {
        self.focused.get()
    }

    fn poll_focus_left(&mut self) -> Option<FocusDirection> {
        self.focus_left.take()
    }

    fn take_events(&mut self) -> Vec<WebViewEvent> {
        self.page.take_events()
    }
}

impl Drop for WryBackend {
    fn drop(&mut self) {
        profiling::function_scope!();
        // Destroying the focused window leaves no window with the keyboard focus, so give the
        // focus to egui's window first.
        self.blur();
        stacking::remove(self.page.webview.hwnd());
    }
}
