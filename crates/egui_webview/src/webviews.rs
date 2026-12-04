//! [`WebView`], a web page you show with one call, and [`WebViews`], which owns the pages.

use std::sync::Arc;

use eframe::EmbeddedViews;
use egui::{Context, EmbeddedViewOutput, Id, Sense, Ui, Vec2, ViewportId};

use crate::instance::show_widget;
use crate::mailbox::{Command, Mailbox};
use crate::{
    Error, PageStyle, PageTrust, PageWidget, Url, WebViewEvent, WebViewInstance, WebViewResponse,
    WebViewSource, warn,
};

type Create = Box<dyn FnMut(&Context, Id, &WebViewSource) -> Result<WebViewInstance, Error>>;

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
///         _ = egui_webview::WebView::new(egui::Id::unique("docs"))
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

    /// The URL of the document in the page, from its latest load. It differs from `source`
    /// once the user follows a link.
    url: Option<Url>,

    /// The page, or why it couldn't be created. A failed page is tried again when the source
    /// changes, or when it failed because CEF was missing and CEF is installed now.
    instance: Result<WebViewInstance, Arc<Error>>,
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

        for id in alive {
            self.update_page(ctx, id, pass, views);
        }
    }

    /// Does one page's work for this frame. `pass` is the number of the root viewport's next
    /// pass.
    fn update_page(&mut self, ctx: &Context, id: Id, pass: u64, views: &[EmbeddedViewOutput]) {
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
            let cef_arrived =
                matches!(&page.instance, Err(err) if is_cef_missing(err)) && cef_is_installed();
            if cef_arrived {
                is_new_page = true;
                page.instance = create_page(create, ctx, id, page.source.as_deref(), trust);
            }
            if let Ok(instance) = &mut page.instance {
                instance.set_trust(trust);
            }
            if let Some(new) = &source
                && page.source.as_ref() != Some(new)
            {
                // The builder was told to show something else.
                if let Ok(instance) = &mut page.instance {
                    // An app that follows the page, such as by showing the URL of a link that
                    // the user clicked, asks for where the page already is.
                    let already_there =
                        matches!(&**new, WebViewSource::Url(url) if page.url.as_ref() == Some(url));
                    if !already_there {
                        warn(
                            format_args!("load the new source of {id:?}"),
                            instance.load(new),
                        );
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
                url: None,
            })
        };

        let new_widget = is_new_page.then(|| match &page.instance {
            Ok(instance) => Ok(instance.widget()),
            Err(failed) => Err(Arc::clone(failed)),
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
                        warn(
                            format_args!("load a page in {id:?}"),
                            instance.load(&source),
                        );
                    }
                    Command::EvaluateScript(script) => warn(
                        format_args!("run a script in {id:?}"),
                        instance.evaluate_script(&script),
                    ),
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
                if let WebViewEvent::Loading { url } | WebViewEvent::Loaded { url } = event {
                    page.url = Some(url.clone());
                }
            }

            instance.place(ctx, views);
        } else if let Err(err) = &page.instance {
            // There is no page to run the commands. Say so, because the app's developer
            // otherwise only sees that nothing happened. Focus changes come from the widget,
            // not from the app, so they don't count.
            let dropped = commands
                .iter()
                .filter(|command| !matches!(command, Command::ChangeFocus(_)))
                .count();
            if 0 < dropped {
                log::warn!(
                    "egui_webview: dropped {dropped} command(s) for {id:?}, which failed: {err}"
                );
            }
        }

        mailbox.with_view_state(id, |state| {
            if let Some(widget) = new_widget {
                state.set_page_widget(ctx, widget);
            }
            state.set_pending_focus_change(ctx, pending_focus_change);
            state.extend_events(ctx, events);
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
) -> Result<WebViewInstance, Arc<Error>> {
    let failed = |err: Error| {
        // A missing CEF is no surprise before the user has downloaded it, and `WebView` says so
        // in the page's place.
        if !is_cef_missing(&err) {
            log::warn!("egui_webview: failed to create the page of {id:?}: {err}");
        }
        Arc::new(err)
    };
    let empty = WebViewSource::Html(String::new());
    if trust == PageTrust::default() {
        return create(ctx, id, source.unwrap_or(&empty)).map_err(failed);
    }
    // Load the source only once the page has its trust.
    let mut instance = create(ctx, id, &empty).map_err(failed)?;
    instance.set_trust(trust);
    if let Some(source) = source {
        instance.load(source).map_err(failed)?;
    }
    Ok(instance)
}

/// Whether a page couldn't be created because CEF's files aren't on this machine.
fn is_cef_missing(err: &Error) -> bool {
    matches!(err, Error::CefNotInstalled)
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
    size: Option<Vec2>,
    cef_install_ui: bool,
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
            size: None,
            cef_install_ui: true,
        }
    }

    /// Whether to show `egui_webview::cef_install_ui` in place of a page that can't be
    /// created because CEF isn't installed. The default is `true`.
    ///
    /// With `false`, the page's rect stays empty, and [`WebViewResponse::error`] is
    /// [`Error::CefNotInstalled`]. Show your own UI in the rect, and call `cef_install` when
    /// the user agrees. The page appears once CEF is there.
    ///
    /// This does nothing without the `cef` feature.
    #[inline]
    pub fn cef_install_ui(mut self, show: bool) -> Self {
        self.cef_install_ui = show;
        self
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
    /// that downloads CEF if the `cef-download` feature is on, and then the progress. The page
    /// appears when CEF is there. To ask the user in your own way, turn that off with
    /// [`Self::cef_install_ui`].
    ///
    /// In both cases, [`WebViewResponse::error`] says why there is no page.
    pub fn show(self, ui: &mut Ui) -> WebViewResponse {
        let Self {
            id,
            source: new_source,
            style,
            trust,
            size,
            cef_install_ui: show_cef_install_ui,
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

        let (page, events, pending_focus_change) = mailbox.with(|inner| {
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
                state.ui.pending_focus_change.take(),
            )
        });

        let widget = match page {
            Some(Ok(widget)) => widget,
            #[cfg(cef_backend)]
            Some(Err(failed)) if is_cef_missing(&failed) => {
                let mut response = placeholder(ui, id, size, None, events);
                if show_cef_install_ui {
                    missing_cef_ui(ui, response.response.rect);
                }
                response.error = Some(failed);
                return response;
            }
            Some(Err(failed)) => {
                _ = show_cef_install_ui;
                let mut response = placeholder(ui, id, size, Some(&failed.to_string()), events);
                response.error = Some(failed);
                return response;
            }
            // The page doesn't exist yet. `WebViews::update` creates it after this pass.
            None => return placeholder(ui, id, size, None, events),
        };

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
            response: shown.response,
            error: None,
        }
    }
}

/// These work on a page by its id, so you don't need the [`WebViewResponse`] for them.
///
/// They do nothing until [`Self::show`] has run for that id, and after the page is closed.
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
    pub fn evaluate_script(ctx: &Context, id: impl Into<Id>, script: impl Into<String>) {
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
/// - Not installed: a text, and a button that calls `cef_install`. The button needs the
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
///         _ = webview.ui(ui, ui.available_size());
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
            const MB: f32 = 1_000_000.0;
            #[expect(clippy::cast_precision_loss)] // Megabytes for a progress text.
            let (downloaded, total) = (
                *downloaded as f32 / MB,
                total.map(|total| total as f32 / MB),
            );
            ui.label("Downloading Chromium (CEF)…");
            if let Some(total) = total.filter(|total| 0.0 < *total) {
                let text = format!("{downloaded:.0} of {total:.0} MB");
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
        // `CefInstallStatus` is non-exhaustive for apps, so the fallback arm covers `NotInstalled`.
        _ => {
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
        feature = "cef-download" => {
            if crate::chromium::can_install() {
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
            } else {
                // The download has nowhere to go, so a button could only fail. Only the
                // app's developer can change that, so the text is for them.
                ui.weak("Set CefInitOptions::cef_dir to offer the download here.");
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
    use crate::{Backend, EmbeddedWidget, JavaScript};

    type Log = Rc<RefCell<Vec<String>>>;

    /// A page that only writes down what it is told.
    #[derive(Debug)]
    struct FakeBackend {
        log: Log,
        events: Rc<RefCell<Vec<WebViewEvent>>>,

        /// Whether the page has the keyboard focus.
        focused: Rc<Cell<bool>>,
    }

    impl Backend for FakeBackend {
        fn load(&mut self, source: &WebViewSource) -> Result<(), Error> {
            self.log
                .borrow_mut()
                .push(format!("load {}", describe(source)));
            Ok(())
        }

        fn evaluate_script(&mut self, script: &str) -> Result<(), Error> {
            self.log.borrow_mut().push(format!("script {script}"));
            Ok(())
        }

        fn reload(&mut self) {
            self.log.borrow_mut().push("reload".to_owned());
        }

        fn back(&mut self) {
            self.log.borrow_mut().push("back".to_owned());
        }

        fn forward(&mut self) {
            self.log.borrow_mut().push("forward".to_owned());
        }

        fn can_go_back(&self) -> bool {
            true
        }

        fn can_go_forward(&self) -> bool {
            true
        }

        fn widget(&self) -> Arc<dyn PageWidget> {
            Arc::new(EmbeddedWidget)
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

        fn set_trust(&mut self, trust: PageTrust) {
            self.log.borrow_mut().push(format!("trust {trust:?}"));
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
    }

    impl Harness {
        /// `fail` makes every attempt to create a page fail, until [`Self::fail`] is cleared.
        fn new(fail: bool) -> Self {
            let ctx = Context::default();
            let log = Log::default();
            let events = Rc::<RefCell<Vec<WebViewEvent>>>::default();
            let fail = Rc::new(Cell::new(fail));
            let focused = Rc::<Cell<bool>>::default();
            let create: Create = {
                let (log, events) = (Rc::clone(&log), Rc::clone(&events));
                let (fail, focused) = (Rc::clone(&fail), Rc::clone(&focused));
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
                    };
                    Ok(WebViewInstance::with_backend(id, backend))
                })
            };
            let webviews = WebViews::from_parts(&ctx, Some(Arc::new(EmbeddedWidget)), create);
            Self {
                ctx,
                webviews,
                log,
                events,
                fail,
                focused,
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

    /// Shows the page at `https://{name}.example/`.
    fn show(ui: &mut Ui, name: &str) {
        show_with_trust(ui, name, PageTrust::default());
    }

    /// Shows the page at `https://{name}.example/`, with `trust`.
    fn show_with_trust(ui: &mut Ui, name: &str, trust: PageTrust) {
        _ = show_response(ui, name, trust);
    }

    /// `https://{name}.example/`.
    fn example_url(name: &str) -> Url {
        let url = format!("https://{name}.example/");
        Url::parse(&url).unwrap_or_else(|err| panic!("Invalid URL {url:?}: {err}"))
    }

    /// Shows the page at `https://{name}.example/`, with `trust`, and returns the response.
    fn show_response(ui: &mut Ui, name: &str, trust: PageTrust) -> WebViewResponse {
        let url = example_url(name);
        WebView::new(id())
            .url(&url)
            .trust(trust)
            .size(vec2(100.0, 100.0))
            .show(ui)
    }

    fn tab() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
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
                };
                Ok(WebViewInstance::with_backend(id, backend))
            })
        };
        harness.webviews =
            WebViews::from_parts(&harness.ctx, Some(Arc::new(EmbeddedWidget)), create);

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
    fn a_page_that_could_not_be_created_drops_its_commands() {
        let mut harness = Harness::new(true);
        harness.frame(vec![], |ui| {
            show(ui, "a");
        });
        harness.frame(vec![], |ui| {
            WebView::reload(ui.ctx(), id());
            show(ui, "a");
        });
        harness.log();

        // The page created for the next source doesn't get the failed page's commands.
        harness.fail.set(false);
        harness.frame(vec![], |ui| {
            show(ui, "b");
        });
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
            harness.frame(vec![], |ui| {
                seen.push(show_response(ui, "a", PageTrust::default()).events);
            });
        }
        assert_eq!(seen[0], []);
        assert_eq!(seen[1], [WebViewEvent::Message("hi".to_owned())]);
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
                let response = show_response(ui, "a", PageTrust::default());
                failed.set(matches!(
                    response.error.as_deref(),
                    Some(Error::Unsupported)
                ));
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
