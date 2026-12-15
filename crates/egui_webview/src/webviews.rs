//! [`WebView`], a web page you show with one call, and [`WebViews`], which owns the pages.

use std::sync::Arc;

use eframe::EmbeddedViews;
use egui::{Context, EmbeddedViewOutput, Id, Sense, Ui, Vec2, ViewportId};

use crate::error_page;
use crate::instance::show_widget;
use crate::mailbox::{Command, Mailbox};
use crate::{
    Error, JavaScript, PageStatus, PageStyle, PageTrust, PageWidget, Url, WebViewEvent,
    WebViewInstance, WebViewResponse, WebViewSource,
};

type Create = Box<dyn FnMut(&Context, Id, &WebViewSource) -> Result<WebViewInstance, Error>>;

/// Bytes in a mebibyte, for the sizes that the CEF install UI shows.
#[cfg(cef_backend)]
const MIB: u64 = 1024 * 1024;

/// For how many passes a URL that the page has left still counts as where the page is.
///
/// An app that follows the page learns of a load in the next frame, and may only ask for its
/// URL in the frame after, such as when it applies changes to its state at the start of a
/// frame. Each frame is up to two passes with egui's default `max_passes`, and this is twice
/// that. It is still too short for a user to ask for an earlier URL on purpose.
const FOLLOW_LAG_PASSES: u64 = 8;

/// Owns the pages of every [`WebView`] in an app.
///
/// Keep one in your app, and call [`Self::update`] from [`eframe::App::output_hook`]:
///
/// ```ignore
/// struct MyApp {
///     webviews: egui_webview::WebViews,
///     docs_url: egui_webview::Url,
/// }
///
/// impl MyApp {
///     fn new(cc: &eframe::CreationContext<'_>, docs_url: egui_webview::Url) -> Self {
///         Self {
///             webviews: egui_webview::WebViews::new(&cc.egui_ctx, cc.embedded_views()),
///             docs_url,
///         }
///     }
/// }
///
/// impl eframe::App for MyApp {
///     fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
///         egui_webview::WebView::new(egui::Id::unique("docs"))
///             .url(&self.docs_url)
///             .show(ui);
///     }
///
///     fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
///         self.webviews.update(ctx, output);
///     }
/// }
/// ```
///
/// Pages aren't `Send`, so they live here, in the app. The code that shows a page only needs a
/// [`Ui`]. That makes [`WebView`] usable from places that can't hold a [`WebViewInstance`].
///
/// A page lives only while it is shown. The first frame in which nothing calls
/// [`WebView::show`] or [`WebView::keep_alive`] for it, [`Self::update`] closes it.
pub struct WebViews {
    mailbox: Mailbox,
    create: Create,
    pages: Vec<Page>,
}

struct Page {
    id: Id,

    /// The source that [`WebView::show`] last asked for.
    source: Option<Arc<WebViewSource>>,

    /// Where the page is, and where it was in the last [`FOLLOW_LAG_PASSES`] passes, oldest
    /// first. Only the loads since the page was last told to load something count.
    ///
    /// The last one is where the page is. It differs from `source` once the user follows a link.
    /// An app that follows the page asks for these in order, frames after the page got there.
    visited: Vec<Visit>,

    /// The page, or why it couldn't be created. A failed page is tried again when the source
    /// changes, or when it failed because CEF was missing and CEF is installed now.
    instance: Result<WebViewInstance, Error>,
}

/// A document that a page loaded.
struct Visit {
    url: Url,

    /// The number of the root viewport's next pass when the page reported the load.
    pass: u64,
}

impl Page {
    /// Forgets the URLs that the page left more than [`FOLLOW_LAG_PASSES`] passes ago.
    /// `pass` is the number of the root viewport's next pass.
    fn forget_old_visits(&mut self, pass: u64) {
        let current = self.visited.pop();
        self.visited
            .retain(|visit| pass <= visit.pass + FOLLOW_LAG_PASSES);
        self.visited.extend(current);
    }
}

impl std::fmt::Debug for WebViews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebViews")
            .field("pages", &self.pages.len())
            .finish_non_exhaustive()
    }
}

impl WebViews {
    /// Creates the registry for the [`WebView`]s of `ctx`. Pages use the platform's default
    /// backend, as with [`WebViewInstance::new`].
    pub fn new(ctx: &Context, embedded_views: &EmbeddedViews) -> Self {
        let embedded_views = embedded_views.clone();
        // If the widget is known before the page exists, it reserves the page's rect in the
        // first pass, and the page is placed in its first frame.
        Self::from_parts(
            ctx,
            WebViewInstance::default_widget(),
            Box::new(move |ctx, id, source| WebViewInstance::new(ctx, id, source, &embedded_views)),
        )
    }

    /// Creates the registry for the [`WebView`]s of `ctx`, with pages that `create` makes.
    ///
    /// Use this for a backend of your own, with [`WebViewInstance::with_backend`].
    ///
    /// A page made this way is shown from its second frame on. The first frame only reserves
    /// its space, because the widget doesn't know the backend yet.
    pub fn with_factory(
        ctx: &Context,
        create: impl FnMut(&Context, Id, &WebViewSource) -> Result<WebViewInstance, Error> + 'static,
    ) -> Self {
        Self::from_parts(ctx, None, Box::new(create))
    }

    fn from_parts(ctx: &Context, fallback: Option<Arc<dyn PageWidget>>, create: Create) -> Self {
        let mailbox = Mailbox::new(ctx, fallback);
        mailbox.install(ctx);
        Self {
            mailbox,
            create,
            pages: Vec::new(),
        }
    }

    /// Does everything the pages need after a pass. Call this from
    /// [`eframe::App::output_hook`], in every frame.
    ///
    /// It creates the pages of new [`WebView`]s, runs their commands, moves the keyboard focus,
    /// puts every page where egui put its rect, and closes the pages that were neither shown
    /// nor kept alive.
    pub fn update(&mut self, ctx: &Context, output: &egui::FullOutput) {
        profiling::function_scope!();
        let views = &output.platform_output.embedded_views;

        // Put the mailbox back in every frame. If something reset egui's memory, the mailbox
        // went with it. The widgets couldn't find it in this frame, so their pages now count
        // as not shown and are closed below. They are created again in the next frame.
        self.mailbox.install(ctx);

        let pass = ctx.cumulative_pass_nr_for(ViewportId::ROOT);
        let alive = self.mailbox.with(|mail| {
            mail.updated_pass = pass;
            // Close the webviews that were neither shown nor kept alive in the latest pass.
            mail.webviews
                .retain(|_, state| state.was_alive(pass) || state.was_shown(pass));
            mail.webviews.keys().copied().collect::<Vec<_>>()
        });
        // Dropping a page closes it.
        self.pages.retain(|page| alive.contains(&page.id));

        // CEF is there for every page that waits for it, or for none. Finding out takes a look
        // at the file system, so ask once.
        let waits_for_cef = |page: &Page| matches!(&page.instance, Err(err) if is_cef_missing(err));
        let cef_arrived = self.pages.iter().any(waits_for_cef) && cef_is_installed();

        for id in alive {
            self.update_page(ctx, id, pass, views, cef_arrived);
        }
    }

    /// Does one page's work for this frame. `pass` is the number of the root viewport's next
    /// pass. `cef_arrived` is whether CEF is now there for the pages that wait for it.
    fn update_page(
        &mut self,
        ctx: &Context,
        id: Id,
        pass: u64,
        views: &[EmbeddedViewOutput],
        cef_arrived: bool,
    ) {
        let Self {
            mailbox,
            create,
            pages,
        } = self;

        let Some((source, style, trust, was_shown, commands)) =
            mailbox.with_view_state(id, |state| {
                let commands = std::mem::take(&mut state.page_command_queue);
                (
                    state.source.clone(),
                    Arc::clone(&state.style),
                    state.trust,
                    state.was_shown(pass),
                    commands,
                )
            })
        else {
            return;
        };

        let mut is_new_page = false;

        let page = if let Some(page) = pages.iter_mut().find(|page| page.id == id) {
            if cef_arrived && matches!(&page.instance, Err(err) if is_cef_missing(err)) {
                is_new_page = true;
                page.instance = create_page(create, ctx, id, page.source.as_deref(), trust);
            }
            if let Ok(instance) = &mut page.instance {
                instance.set_trust(trust);
            }
            page.forget_old_visits(pass);
            if let Some(new) = &source
                && page.source.as_ref() != Some(new)
            {
                // The builder was told to show something else.
                if let Ok(instance) = &mut page.instance {
                    // An app that follows the page, such as by showing the URL of a link that
                    // the user clicked, asks for where the page is or was on its way there.
                    // The URLs before that one are behind it, so asking for them loads them.
                    let followed = page.visited.iter().position(|visit| is_at(&visit.url, new));
                    if let Some(index) = followed {
                        page.visited.drain(..index);
                    } else {
                        instance.load(new);
                        page.visited.clear();
                    }
                } else {
                    is_new_page = true;
                    page.instance = create_page(create, ctx, id, source.as_deref(), trust);
                }
                page.source = source;
            }
            page
        } else {
            is_new_page = true;
            pages.push_mut(Page {
                id,
                instance: create_page(create, ctx, id, source.as_deref(), trust),
                source,
                visited: Vec::new(),
            })
        };

        let new_widget = is_new_page.then(|| match &page.instance {
            Ok(instance) => Ok(instance.widget()),
            Err(err) => Err(err.clone()),
        });

        let mut pending_focus_change = None;
        let mut events = Vec::new();
        if let Ok(instance) = &mut page.instance {
            // A new page gets its style here, before it paints its first document.
            if *instance.page_style() != *style {
                instance.set_page_style(ctx, PageStyle::clone(&style));
            }

            let mut focus_change = None;
            for command in commands {
                match command {
                    Command::Load(source) => {
                        instance.load(&source);
                        page.visited.clear();
                    }
                    Command::EvaluateScript(script) => instance.evaluate_script(script),
                    Command::Reload => instance.reload(),
                    Command::Back => instance.back(),
                    Command::Forward => instance.forward(),
                    Command::ChangeFocus(change) => focus_change = Some(change),
                }
            }

            // The order matters here. First tell the page what the widget saw in the pass, and
            // only then ask the page for news. Asked first, a page that just got the focus from
            // egui would look like it took the focus by itself.
            if let Some(change) = focus_change {
                instance.apply_focus(change);
            }

            let focused = ctx.memory(|mem| mem.has_focus(id));
            if !was_shown || !focused {
                instance.blur();
            }
            pending_focus_change = instance.poll_focus();
            events = instance.take_events();
            for event in &events {
                // A document reports both events, and only counts once.
                if let WebViewEvent::Loading { url } | WebViewEvent::Loaded { url } = event
                    && page.visited.last().map(|visit| &visit.url) != Some(url)
                {
                    page.visited.push(Visit {
                        url: url.clone(),
                        pass,
                    });
                }
            }

            instance.place(ctx, views);
        } else if let Err(err) = &page.instance {
            // There is no page to run the commands, and for the same reason.
            events.extend(commands.iter().filter_map(Command::kind).map(|command| {
                WebViewEvent::CommandFailed {
                    command,
                    error: err.clone(),
                }
            }));
        }

        let no_page = PageStatus::default();
        let status = page
            .instance
            .as_ref()
            .map_or(&no_page, WebViewInstance::status);
        mailbox.with_view_state(id, |state| {
            if let Some(widget) = new_widget {
                state.set_page_widget(ctx, widget);
            }
            state.set_pending_focus_change(ctx, pending_focus_change);
            state.extend_events(ctx, events);
            if state.status != *status {
                state.status = status.clone();
            }
        });
    }
}

/// Creates a page with `trust`. A [`WebView`] without a source gets an empty page.
fn create_page(
    create: &mut Create,
    ctx: &Context,
    id: Id,
    source: Option<&WebViewSource>,
    trust: PageTrust,
) -> Result<WebViewInstance, Error> {
    let empty = WebViewSource::Html(String::new());
    if trust == PageTrust::default() {
        return create(ctx, id, source.unwrap_or(&empty));
    }
    // Load the source only once the page has its trust.
    let mut instance = create(ctx, id, &empty)?;
    instance.set_trust(trust);
    if let Some(source) = source {
        instance.load(source);
    }
    Ok(instance)
}

/// Whether a page couldn't be created because CEF's files aren't on this machine.
fn is_cef_missing(err: &Error) -> bool {
    matches!(err, Error::CefNotInstalled { .. })
}

/// Whether CEF's files are on this machine now.
fn cef_is_installed() -> bool {
    cfg_select! {
        cef_backend => {
            crate::cef_status().is_installed()
        }
        _ => { false }
    }
}

/// Is the document at `url` the one that `source` asks for?
fn is_at(url: &Url, source: &WebViewSource) -> bool {
    matches!(source, WebViewSource::Url(wanted) if wanted == url)
}

/// A web page, shown with one call:
///
/// ```ignore
/// let url = egui_webview::Url::parse("https://docs.rs/egui")?;
/// let response = egui_webview::WebView::new(egui::Id::unique("docs"))
///     .url(&url)
///     .show(ui);
/// ```
///
/// Use it when the code that shows the page can't keep a [`WebViewInstance`]. The pages live in
/// the app's [`WebViews`], which must exist, or this only shows an error text.
///
/// The id is global, like the id of an [`egui::Window`]. It doesn't depend on the [`Ui`]. So
/// the same id shows the same page wherever you call this.
///
/// A page lives only while it is shown. If no [`Self::show`] and no [`Self::keep_alive`] runs
/// for its id in a frame, the page is closed, and showing it again loads it from scratch.
///
/// Only show it in the root viewport. Other viewports aren't supported yet.
///
/// Everything here takes effect after the pass, when the app calls [`WebViews::update`]. So
/// what the page does in return, such as its events, arrives in the next pass.
///
/// A command such as [`Self::load`] does nothing if the page doesn't exist. A page that waits
/// for CEF to be installed doesn't exist yet, so check `cef_status` before you send one.
#[must_use = "Call `show` to add the page to the ui"]
#[derive(Clone, Copy, Debug)]
pub struct WebView<'a> {
    id: Id,
    source: Option<SourceRef<'a>>,
    style: &'a PageStyle,
    trust: PageTrust,
    error_page_on_failure: bool,
    size: Option<Vec2>,
}

/// A [`WebViewSource`] that borrows its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceRef<'a> {
    Url(&'a Url),
    Html(&'a str),
}

impl<S: AsRef<WebViewSource>> PartialEq<S> for SourceRef<'_> {
    fn eq(&self, other: &S) -> bool {
        match (self, other.as_ref()) {
            (Self::Url(a), WebViewSource::Url(b)) => *a == b,
            (Self::Html(a), WebViewSource::Html(b)) => a == b,
            _ => false,
        }
    }
}

impl From<SourceRef<'_>> for WebViewSource {
    fn from(val: SourceRef<'_>) -> Self {
        match val {
            SourceRef::Url(url) => Self::Url(url.clone()),
            SourceRef::Html(html) => Self::Html(html.to_owned()),
        }
    }
}

impl<'a> WebView<'a> {
    /// A webview with the given id. Without [`Self::url`] or [`Self::html`] it shows an empty
    /// page.
    pub fn new(id: impl Into<Id>) -> Self {
        Self {
            id: id.into(),
            source: None,
            style: &PageStyle::EngineDefault,
            trust: PageTrust::Isolated,
            error_page_on_failure: true,
            size: None,
        }
    }

    /// Shows the page at `url`.
    ///
    /// The page is loaded when the value you pass changes. It isn't loaded again when the user
    /// navigates somewhere else in the page. Use [`Self::load_url`] for that.
    ///
    /// To follow the page, pass the URL of its latest [`WebViewEvent::Loading`]. The page is
    /// already there, so that doesn't load it again.
    #[inline]
    pub fn url(mut self, url: &'a Url) -> Self {
        self.source = Some(SourceRef::Url(url));
        self
    }

    /// Shows an HTML document, given as its source text.
    ///
    /// The page is loaded when the value you pass changes.
    #[inline]
    pub fn html(mut self, html: &'a str) -> Self {
        self.source = Some(SourceRef::Html(html));
        self
    }

    /// Shows `source`. See [`Self::url`] and [`Self::html`].
    #[inline]
    pub fn source(self, source: &'a WebViewSource) -> Self {
        match source {
            WebViewSource::Url(url) => self.url(url),
            WebViewSource::Html(html) => self.html(html),
        }
    }

    /// How the page looks where it sets no style of its own. Default: [`PageStyle::EngineDefault`].
    #[inline]
    pub fn style(mut self, style: &'a PageStyle) -> Self {
        self.style = style;
        self
    }

    /// How much the app trusts the page. Default: [`PageTrust::Isolated`].
    ///
    /// On the web, the page loads its current source again when the trust changes.
    #[inline]
    pub fn trust(mut self, trust: PageTrust) -> Self {
        self.trust = trust;
        self
    }

    /// Whether to show an error page in place of a page that failed to load, or that crashed.
    /// Default: `true`.
    ///
    /// See [`WebViewInstance::set_error_page_on_failure`].
    #[inline]
    pub fn error_page_on_failure(mut self, error_page_on_failure: bool) -> Self {
        self.error_page_on_failure = error_page_on_failure;
        self
    }

    /// The size of the page's rect. Default: all of the available space.
    #[inline]
    pub fn size(mut self, size: Vec2) -> Self {
        self.size = Some(size);
        self
    }

    /// Shows the page, and returns the page's events since the last call.
    ///
    /// The page takes part in egui's keyboard focus, as with [`WebViewInstance::ui`].
    ///
    /// If the page can't be created, this shows the error as text in the page's rect.
    ///
    /// If it can't be created because CEF isn't installed, this shows that, with a button
    /// that downloads CEF if a `cef-download` feature is on, and then the progress. The page
    /// appears when CEF is there.
    ///
    /// In both cases, [`WebViewResponse::error`] says why there is no page.
    ///
    /// If the page failed to load, or crashed, this shows an error page in its place. See
    /// [`Self::error_page_on_failure`].
    pub fn show(self, ui: &mut Ui) -> WebViewResponse {
        let Self {
            id,
            source: new_source,
            style,
            trust,
            error_page_on_failure,
            size,
        } = self;
        let size = size.unwrap_or_else(|| ui.available_size());

        let Some(mailbox) = Mailbox::of(ui.ctx()) else {
            let text = "This app has no `egui_webview::WebViews`. Create one when the app \
                        starts, and call its `update` from `eframe::App::output_hook`";
            return placeholder(ui, id, size, Some(text), Vec::new());
        };
        let pass = ui.ctx().cumulative_pass_nr_for(ViewportId::ROOT);
        if mailbox.with(|inner| inner.is_update_overdue(pass)) {
            // Without `update`, no page is created, placed, or closed.
            let text = "`egui_webview::WebViews::update` doesn't run. Call it from \
                        `eframe::App::output_hook` in every frame";
            return placeholder(ui, id, size, Some(text), Vec::new());
        }

        let (page, events, status, pending_focus_change) = mailbox.with(|inner| {
            let fallback = inner.fallback.clone();
            let state = inner.webviews.entry(id).or_default();

            state.mark_shown(pass);
            // Only copy the source when it changed.
            let unchanged =
                new_source.is_some_and(|new| state.source.as_ref().is_some_and(|cur| new == cur));
            if *state.style != *style {
                state.style = Arc::new(style.clone());
            }
            state.trust = trust;
            if !unchanged {
                state.source = new_source.map(|source| Arc::new(source.into()));
            }

            (
                state.ui.widget.clone().or_else(|| fallback.map(Ok)),
                std::mem::take(&mut state.events),
                state.status.clone(),
                state.ui.pending_focus_change.take(),
            )
        });

        let widget = match page {
            Some(Ok(widget)) => widget,
            Some(Err(failed)) => {
                // A missing CEF gets the install UI in place of the error's text.
                let offer_install = cfg!(cef_backend) && is_cef_missing(&failed);
                let text = (!offer_install).then(|| failed.to_string());
                let mut response = placeholder(ui, id, size, text.as_deref(), events);
                #[cfg(cef_backend)]
                if offer_install {
                    missing_cef_ui(ui, response.response.rect);
                }
                response.error = Some(failed);
                return response;
            }
            // The page doesn't exist yet. `WebViews::update` creates it after this pass.
            None => return placeholder(ui, id, size, None, events),
        };

        if error_page_on_failure && let Some(shown) = error_page::show(ui, id, size, &status) {
            if let Some(recovery) = shown.recovery {
                mailbox.with_view_state(id, |state| state.push_command(recovery.into()));
            }
            return WebViewResponse {
                events,
                status,
                response: shown.response,
                error: None,
            };
        }

        let shown = show_widget(ui, id, size, &*widget, pending_focus_change);

        mailbox.with(|inner| {
            let state = inner.webviews.entry(id).or_default();
            // Tell the webview about any focus changes from the egui side.
            if let Some(change) = shown.focus_change {
                state.push_command(Command::ChangeFocus(change));
            }
        });

        WebViewResponse {
            events,
            status,
            response: shown.response,
            error: None,
        }
    }
}

/// These work on a page by its id, so you don't need the [`WebViewResponse`] for them.
///
/// They do nothing until [`Self::show`] has run for that id, and after the page is closed.
///
/// They run after the pass. If one fails, the page's next [`WebViewResponse::events`] have a
/// [`WebViewEvent::CommandFailed`].
impl WebView<'_> {
    /// Keeps the page of `id` for this frame without showing it.
    ///
    /// Call this in every frame in which the page is hidden but should keep its state, such as
    /// in a tab that isn't selected.
    #[must_use = "Calling this method consumes all pending events"]
    pub fn keep_alive(ctx: &Context, id: impl Into<Id>) -> Vec<WebViewEvent> {
        match Mailbox::of(ctx) {
            Some(mailbox) => mailbox
                .with_view_state(id.into(), |state| {
                    state.mark_alive(ctx.cumulative_pass_nr_for(ViewportId::ROOT))
                })
                .unwrap_or_default(),
            None => vec![],
        }
    }

    /// Loads `source` in the page of `id`, replacing the current page.
    pub fn load(ctx: &Context, id: impl Into<Id>, source: WebViewSource) {
        push_command(ctx, id.into(), Command::Load(source));
    }

    /// Loads the page at `url` in the page of `id`.
    pub fn load_url(ctx: &Context, id: impl Into<Id>, url: Url) {
        Self::load(ctx, id, WebViewSource::Url(url));
    }

    /// Runs `script` in the page of `id`. See [`WebViewInstance::evaluate_script`].
    pub fn evaluate_script(ctx: &Context, id: impl Into<Id>, script: impl Into<JavaScript>) {
        push_command(ctx, id.into(), Command::EvaluateScript(script.into()));
    }

    /// Reloads the page of `id`.
    pub fn reload(ctx: &Context, id: impl Into<Id>) {
        push_command(ctx, id.into(), Command::Reload);
    }

    /// Navigates back in the history of the page of `id`. See [`WebViewInstance::back`].
    pub fn back(ctx: &Context, id: impl Into<Id>) {
        push_command(ctx, id.into(), Command::Back);
    }

    /// Navigates forward in the history of the page of `id`.
    pub fn forward(ctx: &Context, id: impl Into<Id>) {
        push_command(ctx, id.into(), Command::Forward);
    }
}

fn push_command(ctx: &Context, id: Id, command: Command) {
    if let Some(mailbox) = Mailbox::of(ctx) {
        mailbox.with_view_state(id, |state| state.page_command_queue.push(command));
    }
}

/// Allocates the page's space without showing a page, with `text` in its place.
fn placeholder(
    ui: &mut Ui,
    id: Id,
    size: Vec2,
    text: Option<&str>,
    events: Vec<WebViewEvent>,
) -> WebViewResponse {
    let (_, rect) = ui.allocate_space(size);
    let response = ui.interact(rect, id, Sense::hover());
    if let Some(text) = text
        && ui.is_rect_visible(rect)
    {
        // Wrapped, because an error with a path in it is often wider than the page.
        let galley = ui.painter().layout(
            text.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().error_fg_color,
            rect.width(),
        );
        let pos = rect.center() - galley.size() / 2.0;
        ui.painter_at(rect)
            .galley(pos, galley, ui.visuals().error_fg_color);
    }
    WebViewResponse {
        events,
        status: PageStatus::default(),
        response,
        error: None,
    }
}

/// Shows [`cef_install_ui`] in the middle of `rect`, the rect of a page that waits for CEF.
#[cfg(cef_backend)]
fn missing_cef_ui(ui: &mut Ui, rect: egui::Rect) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let layout = egui::Layout::top_down(egui::Align::Center);
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink(8.0))
            .layout(layout),
    );
    ui.add_space((rect.height() * 0.4 - 24.0).max(0.0));
    if cef_install_ui(&mut ui).is_installed() {
        // The page is created after this pass.
        ui.spinner();
    }
}

/// Tells the user that CEF is missing, and lets them install it. Returns the status it showed.
///
/// - Not installed: a text, and a button that calls `cef_install`. The button needs a
///   `cef-download` feature, and a `CefInitOptions::cef_dir` to install into.
/// - Installing: the progress of the download.
/// - Failed: the error, and a button to try again.
/// - Installed: nothing.
///
/// A [`WebView`] shows this by itself in place of a page that waits for CEF. Use it with a
/// [`WebViewInstance`], or anywhere else in your app. The `minimal_instance` example is a whole
/// app that does this:
///
/// ```ignore
/// // In `eframe::App::ui`:
/// match &mut self.webview {
///     Some(webview) => {
///         webview.ui(ui, ui.available_size());
///     }
///     None => {
///         egui_webview::cef_install_ui(ui);
///     }
/// }
///
/// // In `eframe::App::output_hook`. `WebViewInstance::new` fails with
/// // `Error::CefNotInstalled` until CEF is there.
/// if self.webview.is_none() && egui_webview::cef_status().is_installed() {
///     self.webview = WebViewInstance::new(ctx, id, &source, &embedded_views).ok();
/// }
/// ```
#[cfg(cef_backend)]
pub fn cef_install_ui(ui: &mut Ui) -> crate::CefInstallStatus {
    use crate::CefInstallStatus;

    let status = crate::cef_status();
    match &status {
        CefInstallStatus::Installing { downloaded, total } => {
            #[expect(clippy::cast_precision_loss)] // Mebibytes for a progress text.
            let (downloaded, total) = (
                *downloaded as f32 / MIB as f32,
                total.map(|total| total as f32 / MIB as f32),
            );
            ui.label("Downloading Chromium (CEF)…");
            if let Some(total) = total.filter(|total| 0.0 < *total) {
                let text = format!("{downloaded:.0} of {total:.0} MiB");
                ui.add(
                    egui::ProgressBar::new(downloaded / total)
                        .desired_width(240.0_f32.min(ui.available_width()))
                        .text(text),
                );
            } else {
                ui.spinner();
            }
        }
        CefInstallStatus::InstallFailed(err) => {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Chromium (CEF) couldn't be installed. {err}"),
            );
            install_button(ui, "Try again");
        }
        CefInstallStatus::Installed => {}
        CefInstallStatus::NotInstalled => {
            ui.label("The webview needs Chromium (CEF), which isn't installed.");
            install_button(ui, "Download Chromium");
        }
    }
    status
}

/// A button that starts the CEF download, if this build can download.
#[cfg(cef_backend)]
fn install_button(ui: &mut Ui, text: &str) {
    cfg_select! {
        cef_download => {
            match crate::chromium::can_install() {
                Ok(()) => {
                    #[expect(clippy::cast_precision_loss)] // Mebibytes for a button text.
                    let mebibytes = crate::cef_download_size() as f64 / MIB as f64;
                    let text = format!("{text} ({mebibytes:.0} MiB)");

                    // The one thing the user can do here, so make it stand out.
                    ui.add_space(8.0);
                    let visuals = ui.visuals();
                    let text = egui::RichText::new(text)
                        .size(1.5 * egui::TextStyle::Button.resolve(ui.style()).size)
                        .color(visuals.selection.stroke.color)
                        .strong();
                    let button = egui::Button::new(text)
                        .fill(visuals.selection.bg_fill)
                        .corner_radius(8.0)
                        .min_size(egui::vec2(240.0, 48.0));
                    if ui.add(button).clicked() {
                        crate::cef_install(ui.ctx());
                    }
                }
                // A button could only fail. Only the app's developer can change that, so the
                // text is for them.
                Err(err) => {
                    ui.weak(err.to_string());
                }
            }
        }
        _ => {
            _ = (ui, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use egui::{FocusDirection, vec2};

    use super::*;
    use crate::{
        Backend, CommandKind, EmbeddedWidget, PageCrashError, PageCrashKind, PageLoadError,
        PageLoadErrorKind,
    };

    type Log = Rc<RefCell<Vec<String>>>;

    /// A page that only writes down what it is told.
    #[derive(Debug)]
    struct FakeBackend {
        log: Log,
        events: Rc<RefCell<Vec<WebViewEvent>>>,

        /// Whether the page has the keyboard focus.
        focused: Rc<Cell<bool>>,

        /// Makes the page fail at everything it is told to do while it is set.
        refuse: Rc<Cell<bool>>,
    }

    impl FakeBackend {
        /// Writes down `what` the page was told to do, and reports a failure if it refuses.
        fn told(&self, command: CommandKind, what: String) {
            self.log.borrow_mut().push(what);
            if self.refuse.get() {
                self.events.borrow_mut().push(WebViewEvent::CommandFailed {
                    command,
                    error: Error::Unsupported,
                });
            }
        }
    }

    impl Backend for FakeBackend {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn load(&mut self, source: &WebViewSource) {
            self.told(CommandKind::Load, format!("load {}", describe(source)));
        }

        fn evaluate_script(&mut self, JavaScript(script): &JavaScript) {
            self.told(CommandKind::EvaluateScript, format!("script {script}"));
        }

        fn reload(&mut self) {
            self.told(CommandKind::Reload, "reload".to_owned());
        }

        fn back(&mut self) {
            self.told(CommandKind::Back, "back".to_owned());
        }

        fn forward(&mut self) {
            self.told(CommandKind::Forward, "forward".to_owned());
        }

        fn can_go_back(&self) -> bool {
            true
        }

        fn can_go_forward(&self) -> bool {
            true
        }

        fn widget(&self) -> Arc<dyn PageWidget> {
            Arc::new(EmbeddedWidget::BELOW)
        }

        fn place(&mut self, _ctx: &Context, output: Option<&EmbeddedViewOutput>) {
            let what = if output.is_some() { "place" } else { "hide" };
            self.log.borrow_mut().push(what.to_owned());
        }

        fn focus(&mut self, direction: FocusDirection) {
            self.log.borrow_mut().push(format!("focus {direction:?}"));
            self.focused.set(true);
        }

        fn blur(&mut self) {
            self.log.borrow_mut().push("blur".to_owned());
            self.focused.set(false);
        }

        fn set_theme(&mut self, _theme: egui::Theme) {}

        fn set_document_start_script(&mut self, _script: Option<&JavaScript>) {}

        fn apply_style(&mut self, _script: &JavaScript) {}

        fn set_trust(&mut self, trust: PageTrust) {
            self.told(CommandKind::SetTrust, format!("trust {trust:?}"));
        }

        fn has_focus(&self) -> bool {
            self.focused.get()
        }

        fn poll_focus_left(&mut self) -> Option<FocusDirection> {
            None
        }

        fn take_events(&mut self) -> Vec<WebViewEvent> {
            std::mem::take(&mut self.events.borrow_mut())
        }
    }

    impl Drop for FakeBackend {
        fn drop(&mut self) {
            self.log.borrow_mut().push("close".to_owned());
        }
    }

    struct Harness {
        ctx: Context,
        webviews: WebViews,
        log: Log,
        events: Rc<RefCell<Vec<WebViewEvent>>>,

        /// Makes every attempt to create a page fail while it is set.
        fail: Rc<Cell<bool>>,

        /// Whether the page has the keyboard focus.
        focused: Rc<Cell<bool>>,

        /// Makes the page fail at everything it is told to do while it is set.
        refuse: Rc<Cell<bool>>,
    }

    impl Harness {
        /// `fail` makes every attempt to create a page fail, until [`Self::fail`] is cleared.
        fn new(fail: bool) -> Self {
            let ctx = Context::default();
            let log = Log::default();
            let events = Rc::<RefCell<Vec<WebViewEvent>>>::default();
            let fail = Rc::new(Cell::new(fail));
            let focused = Rc::<Cell<bool>>::default();
            let refuse = Rc::<Cell<bool>>::default();
            let create: Create = {
                let (log, events) = (Rc::clone(&log), Rc::clone(&events));
                let (fail, focused) = (Rc::clone(&fail), Rc::clone(&focused));
                let refuse = Rc::clone(&refuse);
                Box::new(move |_ctx, id, source| {
                    log.borrow_mut()
                        .push(format!("create {}", describe(source)));
                    if fail.get() {
                        return Err(Error::Unsupported);
                    }
                    let backend = FakeBackend {
                        log: Rc::clone(&log),
                        events: Rc::clone(&events),
                        focused: Rc::clone(&focused),
                        refuse: Rc::clone(&refuse),
                    };
                    Ok(WebViewInstance::with_backend(id, backend))
                })
            };
            let webviews =
                WebViews::from_parts(&ctx, Some(Arc::new(EmbeddedWidget::BELOW)), create);
            Self {
                ctx,
                webviews,
                log,
                events,
                fail,
                focused,
                refuse,
            }
        }

        /// Runs one frame: a pass with `add`, then [`WebViews::update`].
        fn frame(&mut self, events: Vec<egui::Event>, mut add: impl FnMut(&mut Ui)) {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| add(ui));
            self.webviews.update(&self.ctx, &output);
            // Nothing paints here, and egui panics when a texture delta is dropped unused.
            output.textures_delta.clear();
        }

        /// What the factory and the pages were told since the last call.
        fn log(&self) -> Vec<String> {
            std::mem::take(&mut self.log.borrow_mut())
        }
    }

    fn id() -> Id {
        Id::unique("page")
    }

    /// What the log says about `source`.
    fn describe(source: &WebViewSource) -> &str {
        match source {
            WebViewSource::Url(url) => url.as_str(),
            WebViewSource::Html(html) => html,
        }
    }

    /// `https://{name}.example/`.
    fn example_url(name: &str) -> Url {
        let url = format!("https://{name}.example/");
        Url::parse(&url).unwrap_or_else(|err| panic!("Invalid URL {url:?}: {err}"))
    }

    /// Shows the page at `https://{name}.example/`.
    fn show(ui: &mut Ui, name: &str) -> WebViewResponse {
        show_with_trust(ui, name, PageTrust::default())
    }

    /// Shows the page at `https://{name}.example/`, with `trust`.
    fn show_with_trust(ui: &mut Ui, name: &str, trust: PageTrust) -> WebViewResponse {
        let url = example_url(name);
        WebView::new(id())
            .url(&url)
            .trust(trust)
            .size(vec2(100.0, 100.0))
            .show(ui)
    }

    fn tab() -> egui::Event {
        key(egui::Key::Tab)
    }

    /// A press of `key`.
    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// The page at `https://{name}.example/` failed to load.
    fn load_failed(name: &str) -> WebViewEvent {
        WebViewEvent::LoadFailed {
            url: example_url(name),
            error: PageLoadError {
                kind: PageLoadErrorKind::NameNotResolved,
                message: "ERR_NAME_NOT_RESOLVED (-105)".to_owned(),
            },
        }
    }

    #[test]
    fn a_page_is_created_and_placed_in_its_first_frame() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["create https://a.example/", "place"]);
    }

    #[test]
    fn a_trusted_page_loads_its_source_only_once_it_has_its_trust() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show_with_trust(ui, "a", PageTrust::Full);
        });
        assert_eq!(
            harness.log(),
            ["create ", "trust Full", "load https://a.example/", "place"]
        );
    }

    #[test]
    fn a_page_gets_a_new_trust_without_being_created_again() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        harness.frame(vec![], |ui| {
            show_with_trust(ui, "a", PageTrust::OwnOrigin);
        });
        assert_eq!(harness.log(), ["trust OwnOrigin", "place"]);

        harness.frame(vec![], |ui| {
            show_with_trust(ui, "a", PageTrust::OwnOrigin);
        });
        assert_eq!(harness.log(), ["place"]);
    }

    #[test]
    fn the_factory_can_send_commands_to_the_page_it_creates() {
        let mut harness = Harness::new(false);
        let create: Create = {
            let (log, events) = (Rc::clone(&harness.log), Rc::clone(&harness.events));
            Box::new(move |ctx, id, _source| {
                // The mailbox must not be locked while the factory runs.
                WebView::evaluate_script(ctx, id, "init");
                let backend = FakeBackend {
                    log: Rc::clone(&log),
                    events: Rc::clone(&events),
                    focused: Rc::default(),
                    refuse: Rc::default(),
                };
                Ok(WebViewInstance::with_backend(id, backend))
            })
        };
        harness.webviews =
            WebViews::from_parts(&harness.ctx, Some(Arc::new(EmbeddedWidget::BELOW)), create);

        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["script init", "place"]);
    }

    #[test]
    fn a_page_that_is_not_shown_is_closed() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        harness.frame(vec![], |_ui| {});
        assert_eq!(harness.log(), ["close"]);

        // Showing it again starts from scratch.
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["create https://a.example/", "place"]);
    }

    #[test]
    #[expect(unused_must_use)]
    fn keep_alive_keeps_a_hidden_page() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        harness.frame(vec![], |ui| {
            WebView::keep_alive(ui.ctx(), id());
        });
        assert_eq!(harness.log(), ["hide"]);

        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["place"]);
    }

    #[test]
    #[expect(unused_must_use)]
    fn a_hidden_page_that_takes_the_focus_does_not_take_egui_focus_when_shown_again() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.frame(vec![], |ui| {
            WebView::keep_alive(ui.ctx(), id());
        });

        // The hidden page takes the focus by itself.
        harness.focused.set(true);
        harness.frame(vec![], |ui| {
            WebView::keep_alive(ui.ctx(), id());
        });

        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        assert!(!harness.ctx.memory(|mem| mem.has_focus(id())));
    }

    #[test]
    fn asking_for_where_the_page_already_is_does_not_load_it_again() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });

        // The user follows a link to b.
        harness.events.borrow_mut().push(WebViewEvent::Loading {
            url: example_url("b"),
        });
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        harness.frame(vec![], |ui| {
            show(ui, "b");
        });
        assert_eq!(harness.log(), ["place"]);

        harness.frame(vec![], |ui| {
            show(ui, "c");
        });
        assert_eq!(harness.log(), ["load https://c.example/", "place"]);
    }

    #[test]
    fn an_app_that_follows_the_page_late_does_not_load_it_again() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });

        // The page goes to b, and on to c before the app follows it to b.
        harness.events.borrow_mut().extend([
            WebViewEvent::Loading {
                url: example_url("b"),
            },
            WebViewEvent::Loading {
                url: example_url("c"),
            },
        ]);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        harness.frame(vec![], |ui| {
            show(ui, "b");
        });
        harness.frame(vec![], |ui| {
            show(ui, "c");
        });
        assert_eq!(harness.log(), ["place", "place"]);

        // b is behind the page now, so asking for it again is a navigation.
        harness.frame(vec![], |ui| {
            show(ui, "b");
        });
        assert_eq!(harness.log(), ["load https://b.example/", "place"]);
    }

    #[test]
    fn asking_for_a_url_that_the_page_left_long_ago_loads_it() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });

        // The page goes to b, and on to c. The app doesn't follow it.
        harness.events.borrow_mut().extend([
            WebViewEvent::Loading {
                url: example_url("b"),
            },
            WebViewEvent::Loading {
                url: example_url("c"),
            },
        ]);
        for _ in 0..=FOLLOW_LAG_PASSES {
            harness.frame(vec![], |ui| {
                show(ui, "a");
            });
        }
        harness.log();

        harness.frame(vec![], |ui| {
            show(ui, "b");
        });
        assert_eq!(harness.log(), ["load https://b.example/", "place"]);
    }

    #[test]
    fn a_page_that_could_not_be_created_is_not_created_again() {
        let mut harness = Harness::new(true);
        for _ in 0..5 {
            harness.frame(vec![], |ui| {
                show(ui, "a");
            });
        }
        assert_eq!(harness.log(), ["create https://a.example/"]);
    }

    #[test]
    fn a_page_that_could_not_be_created_fails_its_commands() {
        let mut harness = Harness::new(true);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.frame(vec![], |ui| {
            WebView::reload(ui.ctx(), id());
            WebView::back(ui.ctx(), id());
            show(ui, "a");
        });
        harness.log();

        // Each command fails on its own. The page created for the next source doesn't get them.
        harness.fail.set(false);
        let mut events = Vec::new();
        harness.frame(vec![], |ui| events = show(ui, "b").events);
        assert!(matches!(
            &events[..],
            [
                WebViewEvent::CommandFailed {
                    command: CommandKind::Reload,
                    ..
                },
                WebViewEvent::CommandFailed {
                    command: CommandKind::Back,
                    ..
                },
            ]
        ));
        assert_eq!(harness.log(), ["create https://b.example/", "hide"]);
    }

    #[test]
    fn commands_reach_the_page() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        // Before the page is shown in the pass, and without a response.
        harness.frame(vec![], |ui| {
            WebView::reload(ui.ctx(), id());
            WebView::evaluate_script(ui.ctx(), id(), "1 + 1");
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["reload", "script 1 + 1", "place"]);
    }

    #[test]
    fn a_new_source_that_the_page_refuses_is_sent_as_an_event() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        harness.refuse.set(true);
        harness.frame(vec![], |ui| {
            show(ui, "b");
        });
        let mut events = Vec::new();
        harness.frame(vec![], |ui| events = show(ui, "b").events);
        assert!(matches!(
            &events[..],
            [WebViewEvent::CommandFailed {
                command: CommandKind::Load,
                ..
            }]
        ));
        // The page stays, and isn't told the same source again.
        assert_eq!(harness.log(), ["load https://b.example/", "place", "place"]);
    }

    #[test]
    fn a_command_that_fails_is_sent_as_an_event() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });

        harness.refuse.set(true);
        harness.frame(vec![], |ui| {
            WebView::reload(ui.ctx(), id());
            show(ui, "a");
        });
        let mut events = Vec::new();
        harness.frame(vec![], |ui| events = show(ui, "a").events);
        assert!(matches!(
            &events[..],
            [WebViewEvent::CommandFailed {
                command: CommandKind::Reload,
                ..
            }]
        ));
    }

    #[test]
    fn a_command_for_a_page_that_is_not_shown_does_nothing() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| WebView::reload(ui.ctx(), id()));
        assert!(harness.log().is_empty());

        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["create https://a.example/", "place"]);
    }

    #[test]
    fn a_new_source_loads_and_the_same_one_does_not() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        harness.frame(vec![], |ui| {
            show(ui, "b");
        });
        assert_eq!(harness.log(), ["load https://b.example/", "place"]);
    }

    #[test]
    fn events_arrive_in_the_next_pass() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });

        harness
            .events
            .borrow_mut()
            .push(WebViewEvent::Message("hi".to_owned()));
        let mut seen = Vec::new();
        // This frame's `update` picks the event up, so the frame after it shows it.
        for _ in 0..2 {
            harness.frame(vec![], |ui| seen.push(show(ui, "a").events));
        }
        assert!(seen[0].is_empty());
        assert!(matches!(&seen[1][..], [WebViewEvent::Message(text)] if text == "hi"));
    }

    #[test]
    fn the_status_follows_the_loads_of_the_page() {
        let mut harness = Harness::new(false);
        let mut status = PageStatus::default();
        harness.frame(vec![], |ui| status = show(ui, "a").status);
        assert_eq!(status, PageStatus::Starting);

        harness.events.borrow_mut().extend([
            load_failed("a"),
            // Not a load, so the status stays.
            WebViewEvent::Message("hi".to_owned()),
        ]);
        for _ in 0..2 {
            harness.frame(vec![], |ui| status = show(ui, "a").status);
        }
        assert!(matches!(status, PageStatus::LoadFailed { url, .. } if url == example_url("a")));
    }

    #[test]
    fn a_failed_load_shows_the_error_page_until_the_page_loads_again() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        // The user follows a link to b, which fails to load.
        harness.events.borrow_mut().push(load_failed("b"));
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        // The error page takes the place of the page.
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["hide"]);

        // Tab goes to the button of the error page, and Enter clicks it.
        harness.frame(vec![tab()], |ui| {
            show(ui, "a");
        });
        harness.frame(vec![key(egui::Key::Enter)], |ui| {
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["hide", "load https://b.example/", "hide"]);

        let url = example_url("b");
        harness
            .events
            .borrow_mut()
            .push(WebViewEvent::Loading { url });
        for _ in 0..2 {
            harness.frame(vec![], |ui| {
                show(ui, "a");
            });
        }
        assert_eq!(harness.log(), ["hide", "place"]);
    }

    #[test]
    fn a_failed_load_keeps_the_page_of_an_app_that_shows_its_own_error() {
        let mut harness = Harness::new(false);
        let mut show = |ui: &mut Ui| {
            let url = example_url("a");
            WebView::new(id())
                .url(&url)
                .error_page_on_failure(false)
                .show(ui);
        };
        harness.frame(vec![], &mut show);
        harness.events.borrow_mut().push(load_failed("a"));
        harness.frame(vec![], &mut show);
        harness.log();

        harness.frame(vec![], &mut show);
        assert_eq!(harness.log(), ["place"]);
    }

    #[test]
    fn the_error_page_of_a_crashed_instance_reloads_it() {
        let ctx = Context::default();
        let log = Log::default();
        let events = Rc::<RefCell<Vec<WebViewEvent>>>::default();
        let refuse = Rc::<Cell<bool>>::default();
        let backend = FakeBackend {
            log: Rc::clone(&log),
            events: Rc::clone(&events),
            focused: Rc::default(),
            refuse: Rc::clone(&refuse),
        };
        let mut webview = WebViewInstance::with_backend(id(), backend);
        // Runs a pass, and returns the events of the page.
        let mut pass = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut page_events = Vec::new();
            let mut output = ctx.run_ui(input, |ui| {
                page_events = webview.ui(ui, vec2(100.0, 100.0)).events;
            });
            output.textures_delta.clear();
            page_events
        };

        events.borrow_mut().push(WebViewEvent::Crashed {
            error: PageCrashError {
                kind: PageCrashKind::Crashed,
                message: "SIGSEGV (code 11)".to_owned(),
            },
        });
        pass(vec![]);
        pass(vec![tab()]);
        assert!(pass(vec![key(egui::Key::Enter)]).is_empty());
        assert_eq!(*log.borrow(), ["reload"]);

        // The page hears of a reload that fails, in the next pass.
        refuse.set(true);
        pass(vec![key(egui::Key::Enter)]);
        assert!(matches!(
            &pass(vec![])[..],
            [WebViewEvent::CommandFailed {
                command: CommandKind::Reload,
                ..
            }]
        ));
    }

    #[test]
    fn tab_moves_the_focus_into_the_page_and_out_again() {
        let mut harness = Harness::new(false);
        let mut ui = |ui: &mut Ui| {
            _ = ui.button("Before");
            show(ui, "a");
        };
        harness.frame(vec![], &mut ui);
        harness.log();

        // The first Tab goes to the button, the second to the page.
        harness.frame(vec![tab()], &mut ui);
        assert_eq!(harness.log(), ["place"]);
        harness.frame(vec![tab()], &mut ui);
        assert_eq!(harness.log(), ["focus Next", "place"]);

        // The third Tab wraps around to the button, so the page is blurred.
        harness.frame(vec![tab()], &mut ui);
        harness.frame(vec![], &mut ui);
        assert!(harness.log().contains(&"blur".to_owned()));
    }

    #[test]
    fn a_missing_update_is_noticed() {
        let harness = Harness::new(false);
        let mailbox = Mailbox::of(&harness.ctx).expect("the registry installs the mailbox");
        let is_overdue = || {
            let pass = harness.ctx.cumulative_pass_nr_for(ViewportId::ROOT);
            mailbox.with(|inner| inner.is_update_overdue(pass))
        };
        for _ in 0..10 {
            let mut output = harness.ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
        }
        assert!(!is_overdue());
        let mut output = harness.ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        assert!(is_overdue());
    }

    #[test]
    fn a_page_that_cannot_be_created_is_tried_once_per_source() {
        let mut harness = Harness::new(true);
        for _ in 0..3 {
            harness.frame(vec![], |ui| {
                show(ui, "a");
            });
        }
        assert_eq!(harness.log(), ["create https://a.example/"]);

        harness.frame(vec![], |ui| {
            show(ui, "b");
        });
        assert_eq!(harness.log(), ["create https://b.example/"]);
    }

    #[test]
    fn a_page_that_cannot_be_created_says_why() {
        let mut harness = Harness::new(true);
        let failed = Cell::new(false);
        for _ in 0..2 {
            harness.frame(vec![], |ui| {
                let response = show(ui, "a");
                failed.set(matches!(response.error.as_ref(), Some(Error::Unsupported)));
            });
        }
        assert!(failed.get());
    }

    #[test]
    fn a_memory_reset_closes_the_pages() {
        let mut harness = Harness::new(false);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.log();

        // The widget finds no mailbox in this frame, so it can't say that it is shown.
        harness
            .ctx
            .memory_mut(|memory| *memory = Default::default());
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["close"]);

        // The mailbox is back, so the page is created again.
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        assert_eq!(harness.log(), ["create https://a.example/", "place"]);
    }
}
