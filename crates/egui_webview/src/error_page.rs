//! What a webview shows in place of a page that failed to load, or that crashed.

use egui::{Align, Id, Label, Layout, Rect, Response, RichText, Sense, TextStyle, Ui, UiBuilder};
use egui::{Vec2, vec2};

use crate::mailbox::Command;
use crate::{PageStatus, Url, WebViewSource};

/// How to get the page back. The user asks for it with the button of the error page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Recovery {
    /// Load the URL that failed to load.
    Load(Url),

    /// Reload the page that crashed.
    Reload,
}

impl From<Recovery> for Command {
    fn from(recovery: Recovery) -> Self {
        match recovery {
            Recovery::Load(url) => Self::Load(WebViewSource::Url(url)),
            Recovery::Reload => Self::Reload,
        }
    }
}

/// What [`show`] did in a pass.
pub(crate) struct Shown {
    /// The response for the page's rect.
    pub response: Response,

    /// What the user asked for in this pass, if anything.
    pub recovery: Option<Recovery>,
}

/// Shows the error page of `status` in a rect of `size`, in place of the page of `id`.
///
/// Returns `None`, and shows nothing, if the page has no failure to report.
pub(crate) fn show(ui: &mut Ui, id: Id, size: Vec2, status: &PageStatus) -> Option<Shown> {
    let (title, detail, button, recovery) = match status {
        PageStatus::Starting | PageStatus::Loading { .. } | PageStatus::Loaded { .. } => {
            return None;
        }
        PageStatus::LoadFailed { url, error } => (
            format!("Failed to load {url}"),
            error.to_string(),
            "Try again",
            Recovery::Load(url.clone()),
        ),
        PageStatus::Crashed { error } => (
            "The page crashed".to_owned(),
            error.to_string(),
            "Reload",
            Recovery::Reload,
        ),
    };

    let (_, rect) = ui.allocate_space(size);
    let response = ui.interact(rect, id, Sense::hover());
    // There is no page that could use the keyboard.
    response.surrender_focus();

    let clicked = ui.is_rect_visible(rect) && content(ui, rect, title, detail, button);
    Some(Shown {
        response,
        recovery: clicked.then_some(recovery),
    })
}

/// Shows the texts and the button in the middle of `rect`. Returns whether the button was
/// clicked.
fn content(ui: &mut Ui, rect: Rect, title: String, detail: String, button: &str) -> bool {
    // Each text is one row, so the height is known, and the content can be centered.
    let spacing = ui.spacing().item_spacing;
    let text_height = ui.text_style_height(&TextStyle::Body);
    let height = 2.0 * text_height + ui.spacing().interact_size.y + 2.0 * spacing.y;
    let width = rect.width() - 2.0 * spacing.x;
    let content = Rect::from_center_size(rect.center(), vec2(width, height));

    let layout = Layout::top_down(Align::Center);
    let mut ui = ui.new_child(UiBuilder::new().max_rect(content).layout(layout));
    ui.shrink_clip_rect(rect);
    let title = RichText::new(title).color(ui.visuals().error_fg_color);
    ui.add(Label::new(title).truncate());
    ui.add(Label::new(RichText::new(detail).weak()).truncate());
    ui.button(button).clicked()
}
