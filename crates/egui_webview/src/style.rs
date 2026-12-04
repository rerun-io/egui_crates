//! Gives pages egui's look where they set no style of their own.

use std::fmt::{self, Write as _};

use egui::{Color32, Context, FontDefinitions, FontFamily, FontId, Style, TextStyle};

use crate::{Css, JavaScript};

/// The id of the `<style>` element that holds the [`PageStyle`].
const ELEMENT_ID: &str = "egui-webview-style";

/// The cascade layer of the [`PageStyle`].
const LAYER: &str = "egui-webview";

/// How a page looks where it sets no style of its own.
///
/// Set it with [`crate::WebViewInstance::set_page_style`] or [`crate::WebView::style`].
///
/// The style goes in a cascade layer at the start of each document, so every style of the page
/// itself wins over it, whatever its specificity. It only applies to the page's main frame.
///
/// The style is a `<style>` element that a script adds. A page whose content security policy
/// forbids inline styles doesn't get it. On the web, neither does a cross-origin page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PageStyle {
    /// The defaults of the engine: the user's browser on the web, and the backend's engine
    /// natively. The background follows egui's theme.
    #[default]
    EngineDefault,

    /// egui's global style: the background, text, link and selection colors, and the font
    /// families and sizes of [`TextStyle::Body`] and [`TextStyle::Monospace`]. The page follows
    /// changes to the style.
    ///
    /// One ui point is one CSS pixel, since pages zoom together with egui.
    ///
    /// The page gets the names of egui's fonts, not the fonts themselves. So it only shows
    /// a font that is installed on the system, and that the engine lets pages use. Otherwise it
    /// falls back to the system's default font.
    Egui,

    /// This CSS.
    ///
    /// Start from `PageStyle::Egui.css(ctx)` to extend egui's style. The page doesn't follow
    /// changes to egui's style then, unless you set the new CSS.
    Custom(Css),
}

impl PageStyle {
    /// The CSS of this style now, if it has any.
    pub fn css(&self, ctx: &Context) -> Option<Css> {
        match self {
            Self::EngineDefault => None,
            Self::Egui => {
                let style = ctx.global_style();
                Some(Css(
                    ctx.fonts(|fonts| style_sheet(&style, fonts.definitions()))
                ))
            }
            Self::Custom(css) => Some(css.clone()),
        }
    }
}

/// The CSS of [`PageStyle::Egui`].
fn style_sheet(style: &Style, fonts: &FontDefinitions) -> String {
    EguiStyleSheet { style, fonts }.to_string()
}

/// Displays the CSS of [`PageStyle::Egui`].
struct EguiStyleSheet<'a> {
    style: &'a Style,
    fonts: &'a FontDefinitions,
}

impl fmt::Display for EguiStyleSheet<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { style, fonts } = self;
        let visuals = &style.visuals;
        let body = style.text_styles.get(&TextStyle::Body);
        let monospace = style.text_styles.get(&TextStyle::Monospace);

        let mut font_names: Vec<&str> = [body, monospace]
            .into_iter()
            .flatten()
            .flat_map(|font| font_names(fonts, &font.family))
            .collect();
        font_names.sort_unstable();
        font_names.dedup();
        for name in font_names {
            // `font-family` matches family names, and `local()` matches full and `PostScript` names.
            // egui's fonts are named freely, so try the name as both.
            writeln!(
                f,
                "@font-face {{ font-family: {}; src: local({}); }}",
                CssString(&local_alias(name)),
                CssString(name),
            )?;
        }

        let color_scheme = if visuals.dark_mode { "dark" } else { "light" };
        writeln!(f, ":root {{")?;
        writeln!(f, "  color-scheme: {color_scheme};")?;
        writeln!(f, "  background-color: {};", color(visuals.panel_fill))?;
        writeln!(f, "  color: {};", color(visuals.text_color()))?;
        writeln!(f, "  accent-color: {};", color(visuals.selection.bg_fill))?;
        if let Some(body) = body {
            write_font(f, "  ", fonts, body)?;
        }
        writeln!(f, "}}")?;

        writeln!(
            f,
            "a:any-link {{ color: {}; }}",
            color(visuals.hyperlink_color)
        )?;
        writeln!(
            f,
            "::selection {{ background-color: {}; }}",
            color(visuals.selection.bg_fill)
        )?;
        if let Some(monospace) = monospace {
            writeln!(f, "code, kbd, pre, samp {{")?;
            write_font(f, "  ", fonts, monospace)?;
            writeln!(f, "}}")?;
        }
        // Browsers give form controls a font of their own.
        writeln!(f, "button, input, select, textarea {{ font: inherit; }}")
    }
}

/// The names that egui has for the fonts of `family`, most important first.
fn font_names<'a>(
    fonts: &'a FontDefinitions,
    family: &FontFamily,
) -> impl Iterator<Item = &'a str> + use<'a> {
    fonts
        .families
        .get(family)
        .into_iter()
        .flatten()
        .map(String::as_str)
}

/// The `@font-face` family that stands for the installed font whose full or `PostScript` name
/// is `name`.
fn local_alias(name: &str) -> String {
    format!("egui {name}")
}

/// Writes the `font-family` and `font-size` of `font`.
fn write_font(
    f: &mut fmt::Formatter<'_>,
    indent: &str,
    fonts: &FontDefinitions,
    font: &FontId,
) -> fmt::Result {
    let FontId { size, family } = font;
    write!(f, "{indent}font-family: ")?;
    for name in font_names(fonts, family) {
        write!(
            f,
            "{}, {}, ",
            CssString(&local_alias(name)),
            CssString(name)
        )?;
    }
    let generic = match family {
        FontFamily::Monospace => "ui-monospace, monospace",
        FontFamily::Proportional | FontFamily::Name(_) => "system-ui, sans-serif",
    };
    writeln!(f, "{generic};")?;
    writeln!(f, "{indent}font-size: {size}px;")
}

fn color(color: Color32) -> String {
    color.to_hex()
}

/// Displays a text as a CSS string.
struct CssString<'a>(&'a str);

impl fmt::Display for CssString<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        for c in self.0.chars() {
            match c {
                '"' | '\\' => write!(f, "\\{c}")?,
                // A CSS string can't span lines, and the escape of a code point ends with a space.
                c if c.is_control() => write!(f, "\\{:x} ", u32::from(c))?,
                c => f.write_char(c)?,
            }
        }
        f.write_char('"')
    }
}

/// Displays a text as a `JavaScript` string literal, which is also safe inside a `<script>`
/// element.
struct JsString<'a>(&'a str);

impl fmt::Display for JsString<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        for c in self.0.chars() {
            match c {
                '"' | '\\' => write!(f, "\\{c}")?,
                // `<` could end a `<script>` element, and the separators end a line in JavaScript.
                c if matches!(c, '<' | '\u{2028}' | '\u{2029}') || c.is_control() => {
                    write!(f, "\\u{:04x}", u32::from(c))?;
                }
                c => f.write_char(c)?,
            }
        }
        f.write_char('"')
    }
}

/// A script that gives the current document the style sheet `css`, in place of the one from
/// an earlier run. `None` removes the style sheet.
///
/// The script works at any time in the life of a document, including before the document has
/// its root element.
pub(crate) fn script(css: Option<&Css>) -> JavaScript {
    let id = JsString(ELEMENT_ID);
    let Some(Css(css)) = css else {
        return JavaScript(format!("document.getElementById({id})?.remove();"));
    };
    // The layer is the first of the document, so the page's own layers win over it too.
    let css = format!("@layer {LAYER} {{\n{css}\n}}");
    let css = JsString(&css);
    JavaScript(format!(
        r"(() => {{
    const css = {css};
    const apply = () => {{
        let style = document.getElementById({id});
        if (!style) {{
            style = document.createElement('style');
            style.id = {id};
            (document.head ?? document.documentElement).prepend(style);
        }}
        if (style.textContent !== css) {{
            style.textContent = css;
        }}
    }};
    if (document.documentElement) {{
        apply();
    }} else {{
        new MutationObserver((_, observer) => {{
            if (document.documentElement) {{
                observer.disconnect();
                apply();
            }}
        }}).observe(document, {{ childList: true }});
    }}
}})();"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_cannot_escape_their_quotes() {
        assert_eq!(CssString("a\"b\\c\nd").to_string(), r#""a\"b\\c\a d""#);
        assert_eq!(
            JsString("</script>\"\\\n\u{2028}").to_string(),
            r#""\u003c/script>\"\\\u000a\u2028""#
        );
    }

    #[test]
    fn fonts_are_tried_by_both_kinds_of_name() {
        let mut fonts = FontDefinitions::empty();
        fonts.families.insert(
            FontFamily::Proportional,
            vec!["Ubuntu-Light".to_owned(), "Emoji".to_owned()],
        );
        // Monospace falls back to a font that the proportional family also uses.
        fonts.families.insert(
            FontFamily::Monospace,
            vec!["Hack".to_owned(), "Ubuntu-Light".to_owned()],
        );
        let css = style_sheet(&Style::default(), &fonts);

        assert_eq!(
            css.matches("@font-face").count(),
            3,
            "One per font, not per use:\n{css}"
        );
        assert!(
            css.contains(
                r#"font-family: "egui Ubuntu-Light", "Ubuntu-Light", "egui Emoji", "Emoji", system-ui, sans-serif;"#
            ),
            "{css}"
        );
        assert!(
            css.contains(
                r#"font-family: "egui Hack", "Hack", "egui Ubuntu-Light", "Ubuntu-Light", ui-monospace, monospace;"#
            ),
            "{css}"
        );
    }

    #[test]
    fn a_style_without_fonts_still_has_colors() {
        let mut style = Style::default();
        style.text_styles.clear();
        let css = style_sheet(&style, &FontDefinitions::empty());
        assert!(!css.contains("font-family"), "{css}");
        assert!(css.contains("background-color"), "{css}");
    }

    #[test]
    fn no_style_removes_the_element() {
        assert!(script(None).0.contains("remove()"));
        let css = Css("</style>".to_owned());
        assert!(script(Some(&css)).0.contains(r"\u003c/style>"));
    }
}
