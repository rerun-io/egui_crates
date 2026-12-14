use std::sync::Arc;

use eframe::EmbeddedViews;
use egui::{
    Context, EmbeddedViewOutput, FocusDirection, Id, Key, Modifiers, Response, Theme, Ui, Vec2,
};

use crate::error_page::{self, Recovery};
use crate::{
    Backend, Css, Error, JavaScript, PageStatus, PageStyle, PageTrust, PageWidget, Url,
    WebViewEvent, WebViewSource,
};

cfg_select! {
    all(wry_backend, target_os = "macos") => {
        use crate::macos::WryBackend as PlatformBackend;
    }
    all(wry_backend, target_os = "windows") => {
        use crate::win32::WryBackend as PlatformBackend;
    }
    target_arch = "wasm32" => {
        use crate::web::IframeBackend as PlatformBackend;
    }
    _ => {}
}

/// A web page shown as an egui widget.
///
/// The instance owns the page, including its history and state, so create it once and keep it.
/// Call [`Self::ui`] in every pass in which the page should be shown, and [`Self::place`] from
/// [`eframe::App::output_hook`], which places the page after the pass, or hides it if
/// [`Self::ui`] wasn't called in that pass.
///
/// Pages live on the thread that runs egui, so this type isn't `Send`.
#[derive(Debug)]
pub struct WebViewInstance {
    id: Id,
    backend: Box<dyn Backend>,

    /// The backend's [`Backend::widget`].
    widget: Arc<dyn PageWidget>,

    /// Whether the page has the keyboard focus, as far as this instance knows.
    ///
    /// Set when egui's focus moves to the webview, or when the backend reports that the page
    /// took the focus itself. Cleared when the focus leaves the page or the webview.
    page_focused: bool,

    /// See [`Self::status`].
    status: PageStatus,

    /// What the app set for the page.
    settings: Settings,
}

/// The settings of a [`WebViewInstance`], and what its page was last given of them.
#[derive(Debug)]
struct Settings {
    /// The egui theme that the page was last given with [`Backend::set_theme`].
    theme: Option<Theme>,

    /// See [`WebViewInstance::set_page_style`].
    style: StyleState,

    /// See [`WebViewInstance::set_trust`].
    trust: PageTrust,

    /// See [`WebViewInstance::set_error_page_on_failure`].
    error_page_on_failure: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: None,
            style: StyleState::default(),
            trust: PageTrust::default(),
            error_page_on_failure: true,
        }
    }
}

/// The [`PageStyle`] of a page, and what the page was last given of it.
#[derive(Debug, Default)]
struct StyleState {
    /// See [`WebViewInstance::set_page_style`].
    page_style: PageStyle,

    /// The CSS of [`Self::page_style`] that the page was last given.
    sheet: Option<Css>,

    /// The script that gives a document [`Self::sheet`].
    script: Option<JavaScript>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Gained,
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusChange {
    pub direction: FocusDirection,
    pub focus: Focus,
}

impl FocusChange {
    pub fn gained(direction: FocusDirection) -> Self {
        Self {
            direction,
            focus: Focus::Gained,
        }
    }
    pub fn lost(direction: FocusDirection) -> Self {
        Self {
            direction,
            focus: Focus::Lost,
        }
    }

    pub fn was_lost(&self) -> bool {
        matches!(self.focus, Focus::Lost)
    }
    pub fn was_gained(&self) -> bool {
        matches!(self.focus, Focus::Gained)
    }
}

/// What [`show_widget`] did in a pass.
pub(crate) struct Shown {
    pub response: Response,

    /// How egui moved the focus to or from the webview in this pass, if it did.
    ///
    /// Tell the page about this with [`WebViewInstance::apply_focus`].
    pub focus_change: Option<FocusChange>,
}

/// The result of [`WebViewInstance::ui`] and [`crate::WebView::show`].
#[derive(Debug)]
pub struct WebViewResponse {
    /// The events from the page since the previous call.
    pub events: Vec<WebViewEvent>,

    /// What the page is doing now, after [`Self::events`].
    pub status: PageStatus,

    /// The response for the page's rect. [`Response::has_focus`] is `true` while the page has
    /// the keyboard focus.
    pub response: Response,

    /// Why there is no page, if [`crate::WebView::show`] couldn't create it. The page's rect
    /// then shows the error, or the CEF install UI.
    ///
    /// [`Error::CefNotInstalled`] means CEF's files are missing. Always `None` from
    /// [`WebViewInstance::ui`], because a [`WebViewInstance`] has its page.
    pub error: Option<Error>,
}

/// The backends that [`WebViewInstance::new`] chooses from.
///
/// Apps that show UI of their own for one backend, such as a CEF install UI, use
/// [`Self::current`] to learn which backend their pages get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebBackend {
    /// The platform's own webview in an embedded view: an `<iframe>` on the web, a
    /// `WKWebView` on macOS, and a `WebView2` on Windows.
    Platform,

    /// CEF, which renders the page off screen. It requires the `cef` feature.
    Cef,
}

impl WebBackend {
    /// The environment variable that overrides [`Self::FOR_TARGET`] at run time.
    ///
    /// The only value it takes is `cef`.
    pub const ENV_VAR: &str = "EGUI_WEBVIEW_BACKEND";

    /// The backend of the target platform and features, chosen at compile time: CEF where the
    /// build has no system webview.
    ///
    /// [`Self::ENV_VAR`] can override it; see [`Self::current`].
    pub const FOR_TARGET: Self = if cfg!(platform_backend) {
        Self::Platform
    } else {
        Self::Cef
    };

    /// The backend that [`WebViewInstance::new`] and [`crate::WebViews`] use for new pages.
    ///
    /// That is [`Self::FOR_TARGET`], unless [`Self::ENV_VAR`] is set. It doesn't say whether
    /// the backend is in this build; see [`crate::is_supported`].
    ///
    /// The environment variable is read only once, so this is cheap to call every frame.
    pub fn current() -> Self {
        static CURRENT: std::sync::OnceLock<WebBackend> = std::sync::OnceLock::new();
        *CURRENT.get_or_init(|| Self::from_env().unwrap_or(Self::FOR_TARGET))
    }

    /// The backend that [`Self::ENV_VAR`] names, if it is set to a known one.
    fn from_env() -> Option<Self> {
        let name = std::env::var(Self::ENV_VAR).ok()?;
        if name == "cef" {
            log::debug!(
                "egui_webview: using the CEF backend because of {}={name:?}",
                Self::ENV_VAR
            );
            Some(Self::Cef)
        } else {
            log::warn!(
                "egui_webview: ignoring {}={name:?}, expected `cef`",
                Self::ENV_VAR
            );
            None
        }
    }
}

impl WebViewInstance {
    /// Creates a webview with the platform's default backend, in the root window that
    /// `embedded_views` belongs to.
    ///
    /// The target platform decides the backend at compile time:
    /// - On the web: an `<iframe>` below egui's canvas.
    /// - On macOS with the `system-webview` feature: a `WKWebView` below egui's surface. It
    ///   needs eframe's wgpu renderer.
    /// - On Windows with the `system-webview` feature: a `WebView2` below egui's surface. That
    ///   needs eframe's wgpu renderer, configured with `platform::win32::apply_wgpu_configuration`,
    ///   and a transparent window. Otherwise egui can't blend over the page: shadows and rounded
    ///   corners are missing over it, and modals hide it instead of dimming it.
    /// - Elsewhere: CEF, as with `Self::new_cef`. That is on Linux, on macOS and Windows without
    ///   the `system-webview` feature, and on macOS and Windows with the `cef` feature when the
    ///   `EGUI_WEBVIEW_BACKEND` environment variable is `cef`.
    ///
    /// The page lives in the root window. Only call [`Self::ui`] in the root viewport, and call
    /// [`Self::place`] from [`eframe::App::output_hook`].
    ///
    /// `id` must be unique in `ctx`: it is the id of both the widget and its embedded view.
    ///
    /// # Errors
    /// [`Error::NoRuntime`] natively without a running [`crate::Runtime`],
    /// [`Error::Unsupported`] if no backend supports this platform,
    /// [`Error::UnsupportedWindow`] if the backend can't use the window of `embedded_views`,
    /// [`Error::CefNotInstalled`] as with `Self::new_cef`, and
    /// [`Error::Backend`] if the backend fails to create the page.
    pub fn new(
        ctx: &Context,
        id: impl Into<Id>,
        source: &WebViewSource,
        embedded_views: &EmbeddedViews,
    ) -> Result<Self, Error> {
        #[cfg(not(target_arch = "wasm32"))]
        crate::Runtime::engine()?;
        match WebBackend::current() {
            WebBackend::Cef => {
                _ = embedded_views;
                cfg_select! {
                    cef_backend => { Self::new_cef(ctx, id, source) }
                    _ => {
                        _ = (ctx, id, source);
                        Err(Error::Unsupported)
                    }
                }
            }
            WebBackend::Platform => {
                cfg_select! {
                    platform_backend => {
                        let backend = PlatformBackend::new(ctx, source, embedded_views)?;
                        let mut webview = Self::with_backend(id, backend);
                        // Give the page egui's theme before its first paint.
                        webview.update_theme(ctx);
                        Ok(webview)
                    }
                    _ => {
                        _ = (ctx, id, source, embedded_views);
                        Err(Error::Unsupported)
                    }
                }
            }
        }
    }

    /// The widget of the pages that [`Self::new`] creates, if it is the same for all of them.
    ///
    /// A page in an embedded view (web, macOS, Windows) needs nothing from the page to reserve
    /// its rect, so this is known before the page exists. A CEF page has nothing to paint
    /// before it exists.
    pub(crate) fn default_widget() -> Option<Arc<dyn PageWidget>> {
        match WebBackend::current() {
            WebBackend::Platform => cfg_select! {
                all(wry_backend, target_os = "windows") => { Some(crate::win32::default_widget()) }
                _ => { Some(Arc::new(crate::EmbeddedWidget::BELOW)) }
            },
            WebBackend::Cef => None,
        }
    }

    /// Creates a webview that CEF (Chromium) renders off screen into an egui texture.
    ///
    /// This works with every egui renderer (wgpu on Vulkan, Metal or DX12, or glow) on every
    /// native platform. [`Self::new`] uses it in builds without a system webview, such as on
    /// Linux, and on macOS and Windows when the `EGUI_WEBVIEW_BACKEND` environment variable is
    /// `cef`. It requires the `cef` feature, and a running [`crate::Runtime`].
    ///
    /// `id` must be unique in `ctx`.
    ///
    /// # Errors
    /// [`Error::NoRuntime`] without a running [`crate::Runtime`].
    ///
    /// [`Error::CefNotInstalled`] if CEF's files aren't on this machine. Show
    /// `egui_webview::cef_install_ui` or a UI of your own, and call this again once
    /// `egui_webview::cef_status().is_installed()`.
    ///
    /// [`Error::Backend`] if CEF fails to initialize or to create the browser.
    #[cfg(cef_backend)]
    pub fn new_cef(
        ctx: &Context,
        id: impl Into<Id>,
        source: &WebViewSource,
    ) -> Result<Self, Error> {
        Self::new_cef_with_options(ctx, id, source, crate::CefOptions::default())
    }

    /// Like [`Self::new_cef`], with `options` for how CEF renders the page.
    ///
    /// To give the pages of a [`crate::WebViews`] options, create it with
    /// [`crate::WebViews::with_factory`] and call this from the factory.
    ///
    /// # Errors
    /// See [`Self::new_cef`].
    #[cfg(cef_backend)]
    pub fn new_cef_with_options(
        ctx: &Context,
        id: impl Into<Id>,
        source: &WebViewSource,
        options: crate::CefOptions,
    ) -> Result<Self, Error> {
        let backend = crate::chromium::CefBackend::new(ctx, source, options)?;
        let mut webview = Self::with_backend(id, backend);
        // Give the page egui's theme before its first paint.
        webview.update_theme(ctx);
        Ok(webview)
    }

    /// Creates a webview that shows its page through `backend`.
    ///
    /// `id` must be unique in the [`Context`].
    pub fn with_backend(id: impl Into<Id>, backend: impl Backend + 'static) -> Self {
        Self {
            id: id.into(),
            widget: backend.widget(),
            backend: Box::new(backend),
            page_focused: false,
            status: PageStatus::default(),
            settings: Settings::default(),
        }
    }

    /// Sets how the page looks where it sets no style of its own. The default is
    /// [`PageStyle::EngineDefault`].
    ///
    /// The current document gets the style now, and so does every document that the page
    /// loads later. Call this right after you create the webview, so that the first document
    /// has the style before its first paint.
    ///
    /// With [`PageStyle::Egui`], [`Self::place`] keeps the page up to date with egui's style.
    pub fn set_page_style(&mut self, ctx: &Context, style: PageStyle) {
        if self.settings.style.page_style != style {
            self.settings.style.page_style = style;
            self.update_style_sheet(ctx);
        }
    }

    /// See [`Self::set_page_style`].
    pub fn page_style(&self) -> &PageStyle {
        &self.settings.style.page_style
    }

    /// Sets how much the app trusts the page. The default is [`PageTrust::Isolated`].
    ///
    /// On the web, the page loads its current source again, with the new trust. To load a
    /// source only with the new trust, create the webview with an empty
    /// [`WebViewSource::Html`], set the trust, and then [`Self::load`] the source.
    ///
    /// If the new trust can't load the current source, such as on the web a URL that only
    /// [`PageTrust::Full`] can load, the page is empty instead, and the next events have a
    /// [`WebViewEvent::CommandFailed`].
    pub fn set_trust(&mut self, trust: PageTrust) {
        if self.settings.trust != trust {
            self.settings.trust = trust;
            self.backend.set_trust(trust);
        }
    }

    /// See [`Self::set_trust`].
    pub fn trust(&self) -> PageTrust {
        self.settings.trust
    }

    fn update_style_sheet(&mut self, ctx: &Context) {
        let StyleState {
            page_style,
            sheet,
            script: _,
        } = &self.settings.style;
        if *page_style == PageStyle::EngineDefault && sheet.is_none() {
            return;
        }
        let css = page_style.css(ctx);
        if *sheet != css {
            let script = crate::style::script(css.as_ref());
            self.backend
                .set_document_start_script(css.is_some().then_some(&script));
            self.backend.apply_style(&script);
            self.settings.style.script = css.is_some().then_some(script);
            self.settings.style.sheet = css;
        }
    }

    fn update_theme(&mut self, ctx: &Context) {
        let theme = ctx.theme();
        if self.settings.theme != Some(theme) {
            self.backend.set_theme(theme);
            self.settings.theme = Some(theme);
        }
    }

    /// A short name of the engine that shows the page, such as `"CEF (Chromium)"`.
    pub fn backend_name(&self) -> &'static str {
        self.backend.name()
    }

    /// Places the page where the pass that produced `outputs` put its embedded view, or hides it
    /// if the view isn't in `outputs`.
    ///
    /// Call this from [`eframe::App::output_hook`] with
    /// [`egui::PlatformOutput::embedded_views`], for every webview the app owns.
    ///
    /// Call it for a backend that renders into a texture too. It has no view to place, but it
    /// uses the call to stop rendering a page that isn't shown.
    ///
    /// This also gives the page egui's current theme as its `prefers-color-scheme`, and
    /// egui's current style if the page has [`PageStyle::Egui`].
    pub fn place(&mut self, ctx: &Context, outputs: &[EmbeddedViewOutput]) {
        // egui also reports a view that only touches the clip rect, with nothing to see.
        let output = outputs
            .iter()
            .find(|output| output.id == self.id && output.visible.is_positive());
        self.update_theme(ctx);
        self.update_style_sheet(ctx);
        self.backend.place(ctx, output);
    }

    /// The id that this webview was created with.
    pub fn id(&self) -> Id {
        self.id
    }

    /// What the page is doing now, as of the latest [`Self::ui`].
    pub fn status(&self) -> &PageStatus {
        &self.status
    }

    /// Whether [`Self::ui`] shows an error page in place of a page that failed to load, or
    /// that crashed. The default is `true`.
    ///
    /// The error page says what went wrong, and has a button that loads the page again. Turn
    /// it off to show your own, from [`WebViewResponse::status`].
    pub fn set_error_page_on_failure(&mut self, error_page_on_failure: bool) {
        self.settings.error_page_on_failure = error_page_on_failure;
    }

    /// Loads `source`, replacing the current page.
    ///
    /// If the page can't start loading, such as on the web for a URL that its trust doesn't
    /// allow, the next events have a [`WebViewEvent::CommandFailed`]. A load that fails later
    /// is a [`WebViewEvent::LoadFailed`].
    pub fn load(&mut self, source: &WebViewSource) {
        self.backend.load(source);
    }

    /// Loads the page at `url`. See [`Self::load`].
    pub fn load_url(&mut self, url: Url) {
        self.load(&WebViewSource::Url(url));
    }

    /// Runs `script` in the page.
    ///
    /// If the script can't be passed to the page, such as on the web for a cross-origin page,
    /// the next events have a [`WebViewEvent::CommandFailed`]. Most engines run the script
    /// asynchronously, so exceptions it throws aren't reported.
    pub fn evaluate_script(&mut self, script: impl Into<JavaScript>) {
        self.backend.evaluate_script(&script.into());
    }

    /// Reloads the current page.
    ///
    /// A page given as [`WebViewSource::Html`] is loaded again from that HTML.
    ///
    /// On the web, this loads the last [`WebViewSource`] again and so discards any navigation
    /// since then, because only a same-origin page lets the app call `location.reload()`.
    pub fn reload(&mut self) {
        self.backend.reload();
    }

    /// Navigates back in the webview's session history.
    ///
    /// On the web, the `<iframe>` shares the joint session history of the browser tab, so when
    /// the page has nothing to go back to, this navigates the app's own document back instead.
    /// The app can't run scripts in a cross-origin page, so for one this fails, and the next
    /// events have a [`WebViewEvent::CommandFailed`].
    pub fn back(&mut self) {
        self.backend.back();
    }

    /// Navigates forward in the webview's session history. See [`Self::back`] for the web.
    pub fn forward(&mut self) {
        self.backend.forward();
    }

    /// Whether [`Self::back`] has a page to go to.
    ///
    /// On the web this is always `true`, because the app can't read the history of the
    /// `<iframe>`.
    pub fn can_go_back(&self) -> bool {
        self.backend.can_go_back()
    }

    /// Whether [`Self::forward`] has a page to go to. See [`Self::can_go_back`] for the web.
    pub fn can_go_forward(&self) -> bool {
        self.backend.can_go_forward()
    }

    /// Shows the page in a rect of `size`, and returns the page's events since the last call.
    ///
    /// The page takes part in egui's keyboard focus like a widget. Tab moves the focus to the
    /// first element in the page's tab order, and Shift-Tab to the last. Tab from the page's last
    /// element moves the focus on to the next egui widget, and Shift-Tab from its first element to
    /// the previous one. The [`Response`] has egui's focus while the page has the keyboard focus.
    ///
    /// On the web, the app can't focus an element of a cross-origin page. For such a page, the
    /// focus enters the page with the user's next Tab or Shift-Tab, which the browser handles.
    ///
    /// If the page failed to load, or crashed, this shows an error page in its place. See
    /// [`Self::set_error_page_on_failure`].
    ///
    /// Only call this in the root viewport. Other viewports aren't supported yet.
    pub fn ui(&mut self, ui: &mut Ui, size: Vec2) -> WebViewResponse {
        let id = self.id;
        // Take the events first, so that this pass shows the page's current status.
        let events = self.take_events();

        if ui.memory(|mem| !mem.has_focus(id)) {
            self.blur();
        }
        let page_focus = self.poll_focus();

        let response = if self.settings.error_page_on_failure
            && let Some(shown) = error_page::show(ui, id, size, &self.status)
        {
            if let Some(recovery) = shown.recovery {
                self.recover(recovery);
            }
            shown.response
        } else {
            let shown = show_widget(ui, id, size, &*self.widget, page_focus);
            if let Some(change) = shown.focus_change {
                self.apply_focus(change);
            }
            shown.response
        };
        WebViewResponse {
            events,
            status: self.status.clone(),
            response,
            error: None,
        }
    }

    /// Does what the user asked for in the error page.
    fn recover(&mut self, recovery: Recovery) {
        match recovery {
            Recovery::Load(url) => self.load_url(url),
            Recovery::Reload => self.reload(),
        }
    }

    /// The half of the page that runs in egui's pass.
    pub(crate) fn widget(&self) -> Arc<dyn PageWidget> {
        Arc::clone(&self.widget)
    }

    /// Blurs the page.
    pub(crate) fn blur(&mut self) {
        if self.page_focused {
            self.backend.blur();
            self.page_focused = false;
        }
    }

    /// Asks the page whether it took or gave up the keyboard focus by itself since the last
    /// call.
    ///
    /// Pass the result to [`show_widget`] in the next pass.
    pub(crate) fn poll_focus(&mut self) -> Option<FocusChange> {
        if let Some(direction) = self.backend.poll_focus_left() {
            // Ignore it if the page didn't have the focus. On the web, for example, the
            // browser's Tab through the document around egui's canvas also passes the focus
            // edges of the `<iframe>`, without entering the page.
            if !std::mem::take(&mut self.page_focused) {
                return None;
            }
            // Blur now rather than on `lost_focus`. For Shift-Tab, egui only moves its focus in
            // the next pass, and until then a page that keeps the focus after Tab left it
            // (`WebView2`) would be polled as having taken the focus back.
            self.backend.blur();
            Some(FocusChange::lost(direction))
        } else if !self.page_focused && self.backend.has_focus() {
            self.page_focused = true;
            Some(FocusChange::gained(FocusDirection::None))
        } else {
            None
        }
    }

    /// Tells the page that egui's focus moved to the webview's widget, or away from it.
    pub(crate) fn apply_focus(&mut self, change: FocusChange) {
        match change.focus {
            Focus::Gained => {
                // Without a direction, such as after `Response::request_focus`, a page that
                // already has the focus keeps its focused element.
                if change.direction != FocusDirection::None || !self.backend.has_focus() {
                    self.backend.focus(change.direction);
                }
                self.page_focused = true;
            }
            Focus::Lost => {
                self.backend.blur();
                self.page_focused = false;
            }
        }
    }

    /// The events from the page since the last call, oldest first.
    pub(crate) fn take_events(&mut self) -> Vec<WebViewEvent> {
        let events = self.backend.take_events();
        for event in &events {
            self.status.update(event);
        }
        // A backend that ignores `Backend::set_document_start_script` gets the style here, and
        // so does a document that started to load before the backend had the script.
        let new_document = events.iter().any(|event| {
            matches!(
                event,
                WebViewEvent::Loading { .. } | WebViewEvent::Loaded { .. }
            )
        });
        if new_document && let Some(script) = &self.settings.style.script {
            self.backend.apply_style(script);
        }
        events
    }
}

/// Runs the half of a webview that needs no page. It allocates the rect, moves egui's focus,
/// and shows `widget`.
///
/// `pending_focus_change` contains any pending focus change that came from the webview
/// ([`WebViewInstance::poll_focus`]).
pub(crate) fn show_widget(
    ui: &mut Ui,
    id: Id,
    size: Vec2,
    widget: &dyn PageWidget,
    pending_focus_change: Option<FocusChange>,
) -> Shown {
    // Focus doesn't move until the widget is allocated,
    // so any focus blurs need to happen before that.
    if let Some(focus) = pending_focus_change
        && focus.was_lost()
        && ui.memory(|mem| mem.has_focus(id))
    {
        ui.memory_mut(|mem| mem.move_focus(focus.direction));
    }

    let response = widget.allocate(ui, id, size);

    if pending_focus_change.is_some_and(|f| f.was_gained()) {
        response.request_focus();
    }
    if response.gained_focus() && response.focused_via() == Some(FocusDirection::Next) {
        // Consume the tab press when first focusing the webview, so the webview doesn't move focus again
        ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Tab));
    }
    widget.show(ui, &response);

    // Only tell the webview about focus gains if it doesn't know already
    let focus_change = if response.gained_focus()
        && pending_focus_change.is_none_or(|f| f.focus != Focus::Gained)
    {
        Some(FocusChange::gained(
            response.focused_via().unwrap_or(FocusDirection::None),
        ))
    } else if response.lost_focus() {
        Some(FocusChange::lost(FocusDirection::None))
    } else {
        None
    };
    Shown {
        response,
        focus_change,
    }
}
