//! App chrome derived from the active terminal theme, so the window reads as one
//! surface rather than a terminal inside a toolbox.

use egui::epaint::text::VariationCoords;
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Visuals};

use crate::themes::{Rgb8, Theme};

pub fn color(c: Rgb8) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

fn mix(a: Rgb8, b: Rgb8, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

/// Colors for everything around the terminal.
#[derive(Clone, Copy)]
pub struct Chrome {
    pub sidebar: Color32,
    pub raised: Color32,
    pub hover: Color32,
    /// Buttons, which must stand out from a raised card.
    pub control: Color32,
    pub selected: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub danger: Color32,
    pub success: Color32,
    pub warning: Color32,
}

/// WCAG contrast ratio between two colors.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    fn luminance(c: Color32) -> f32 {
        let f = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Moves a color toward black or white until it reads on every background given.
/// Terminal colors are left as the theme defines them; this is for window chrome,
/// where several themes' palettes would otherwise fall below WCAG AA.
pub(crate) fn readable(
    color: Color32,
    backgrounds: &[Color32],
    ratio: f32,
    light_theme: bool,
) -> Color32 {
    let target = if light_theme {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let passes = |c: Color32| backgrounds.iter().all(|b| contrast(c, *b) >= ratio);
    for step in 0..=50 {
        let t = step as f32 / 50.0;
        let channel =
            |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
        let candidate = Color32::from_rgb(
            channel(color.r(), target.r()),
            channel(color.g(), target.g()),
            channel(color.b(), target.b()),
        );
        if passes(candidate) {
            return candidate;
        }
    }
    target
}

/// The scrollback thumb. `active` is while the terminal is scrolled back or the pointer is
/// on the scrollbar. Themes' selection colours are too close to the background to find the
/// thumb by, so it is moved away until it reads.
pub fn scroll_thumb(theme: &Theme, active: bool) -> Color32 {
    let ratio = if active { 4.5 } else { 3.0 };
    readable(
        color(theme.selection),
        &[color(theme.background)],
        ratio,
        theme.light,
    )
}

/// The fill behind the current search match. Its text is drawn in the theme's background, so
/// a light theme's yellow is darkened until that reads.
pub fn current_match(theme: &Theme) -> Color32 {
    let yellow = color(theme.ansi[3]);
    if theme.light {
        readable(yellow, &[color(theme.background)], 4.5, true)
    } else {
        yellow
    }
}

impl Chrome {
    pub fn from_theme(theme: &Theme) -> Self {
        let (bg, fg) = (theme.background, theme.foreground);
        let sidebar = mix(bg, fg, 0.035);
        let raised = mix(bg, fg, 0.08);
        let hover = mix(bg, fg, 0.09);
        let control = mix(bg, fg, 0.15);
        let selected = mix(bg, theme.ansi[4], 0.28);
        let plain = [color(bg), sidebar, raised, hover];
        let every = [color(bg), sidebar, raised, hover, control, selected];
        let aa = |c: Color32, on: &[Color32]| readable(c, on, 4.5, theme.light);
        // Muted text also sits on controls and on the selected row, and so does a light
        // theme's tinted text.
        let tinted: &[Color32] = if theme.light { &every } else { &plain };
        // Folder names and a row's transfer mark are accent text on the selected row.
        let marked = [color(bg), sidebar, raised, hover, selected];
        let accented: &[Color32] = if theme.light { &every } else { &marked };
        Self {
            sidebar,
            raised,
            hover,
            selected,
            control,
            border: mix(bg, fg, 0.20),
            text: aa(mix(bg, fg, 0.92), &every),
            muted: aa(mix(bg, fg, 0.60), &every),
            accent: aa(color(theme.ansi[4]), accented),
            danger: aa(color(theme.ansi[1]), tinted),
            success: aa(color(theme.ansi[2]), tinted),
            warning: aa(color(theme.ansi[3]), tinted),
        }
    }
}

impl Chrome {
    /// The text colour for a label drawn on the accent colour.
    pub fn on_accent(&self) -> Color32 {
        if contrast(Color32::BLACK, self.accent) >= contrast(Color32::WHITE, self.accent) {
            Color32::BLACK
        } else {
            Color32::WHITE
        }
    }

    /// The button for the usual choice in a dialog or notice: filled with the accent colour.
    pub fn main_button<'a>(&self, text: &str) -> egui::Button<'a> {
        egui::Button::new(egui::RichText::new(text).color(self.on_accent())).fill(self.accent)
    }

    /// Adds a dialog's main button: the safe choice, the one Enter means, filled with the
    /// accent colour and named the default button so a screen reader says so.
    pub fn add_main_button(&self, ui: &mut egui::Ui, text: &str) -> egui::Response {
        let response = ui.add(self.main_button(text));
        mark_main(ui, &response);
        response
    }
}

/// Names a button already drawn as its dialog's default, for one styled some other way.
pub fn mark_main(ui: &egui::Ui, response: &egui::Response) {
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::DefaultButton);
    });
}

/// With no GPU these are paid for pixel by pixel, on every frame or forcing extra ones.
pub fn for_software_rendering(ctx: &egui::Context) {
    ctx.global_style_mut(|style| {
        style.animation_time = 0.0;
        style.visuals.popup_shadow = egui::Shadow::NONE;
        style.visuals.window_shadow = egui::Shadow::NONE;
        style.visuals.text_cursor.blink = false;
    });
}

pub fn apply(ctx: &egui::Context, theme: &Theme) {
    let chrome = Chrome::from_theme(theme);
    let mut visuals = if theme.light {
        Visuals::light()
    } else {
        Visuals::dark()
    };
    visuals.panel_fill = color(theme.background);
    visuals.window_fill = chrome.raised;
    visuals.extreme_bg_color = color(theme.background);
    visuals.faint_bg_color = chrome.sidebar;
    visuals.window_stroke = Stroke::new(1.0, chrome.border);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.override_text_color = Some(chrome.text);
    // The toolkit's faint text is the text at 60%, which is hard to read on many themes, so it
    // gets as much of the text as it needs. It stays see-through, so it also gains on the row
    // under the pointer, and fainter than muted text, so a shortcut doesn't look like part of
    // its label.
    let backgrounds = [visuals.panel_fill, visuals.window_fill, chrome.sidebar];
    let usual = (visuals.weak_text_alpha * 100.0).round() as u8;
    let readable_faint = (usual..=100)
        .map(|percent| chrome.text.gamma_multiply(f32::from(percent) / 100.0))
        .find(|faint| {
            backgrounds
                .iter()
                .all(|b| contrast(b.blend(*faint), *b) >= 4.5)
        });
    // On a mid-grey background even the full text can fall short. It is still the best there is.
    visuals.weak_text_color = Some(readable_faint.unwrap_or(chrome.text));
    visuals.selection.bg_fill = chrome.selected;
    visuals.selection.stroke = Stroke::new(1.0, chrome.accent);
    visuals.hyperlink_color = chrome.accent;
    for w in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(6);
        w.fg_stroke.color = chrome.text;
    }
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, chrome.border);
    visuals.widgets.inactive.weak_bg_fill = chrome.control;
    // Check boxes use these. A control has to be visible against the panel it is on.
    visuals.widgets.inactive.bg_fill = chrome.control;
    visuals.widgets.inactive.bg_stroke =
        Stroke::new(1.0, mix(theme.background, theme.foreground, 0.45));
    visuals.widgets.hovered.weak_bg_fill = chrome.border;
    visuals.widgets.hovered.bg_fill = chrome.hover;
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.widgets.active.weak_bg_fill = chrome.selected;
    visuals.widgets.active.bg_fill = chrome.selected;
    visuals.widgets.active.bg_stroke = Stroke::NONE;
    visuals.popup_shadow = egui::Shadow {
        offset: [0, 6],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(90),
    };
    visuals.window_shadow = visuals.popup_shadow;
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.spacing.interact_size.y = 26.0;
        // Keep check boxes and their hit areas at a usable size.
        style.spacing.icon_width = 18.0;
        // A scrollbar that floats over content covers the right edge of fields.
        style.spacing.scroll = egui::style::ScrollStyle::solid();
    });
}

/// The terminal's own families: the chosen font first, then the built-in one.
pub const MONO_REGULAR: &str = "mono-regular";
pub const MONO_BOLD: &str = "mono-bold";
pub const MONO_ITALIC: &str = "mono-italic";
pub const MONO_BOLD_ITALIC: &str = "mono-bold-italic";

/// Installs the app's fonts. `term` is the font chosen for the terminal, if any; the rest of
/// the window always uses the built-in fonts.
pub fn install_fonts(ctx: &egui::Context, term: Option<&crate::fonts::TermFaces>) {
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, bytes: &'static [u8]| {
        fonts
            .font_data
            .insert(name.to_string(), FontData::from_static(bytes).into());
    };
    add("inter", include_bytes!("../assets/fonts/Inter-Regular.otf"));
    add(
        "jetbrains",
        include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Regular.ttf"),
    );
    add(
        "jetbrains-bold",
        include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Bold.ttf"),
    );
    add(
        "jetbrains-italic",
        include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Italic.ttf"),
    );
    add(
        "jetbrains-bold-italic",
        include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-BoldItalic.ttf"),
    );

    let families = &mut fonts.families;
    families
        .get_mut(&FontFamily::Proportional)
        .unwrap()
        .insert(0, "inter".to_string());
    let mono = families.get_mut(&FontFamily::Monospace).unwrap();
    mono.insert(0, "jetbrains".to_string());
    let fallback = mono.clone();
    let chosen = term.map(|t| [&t.regular, &t.bold, &t.italic, &t.bold_italic]);
    for (i, (family, font)) in [
        (MONO_REGULAR, None),
        (MONO_BOLD, Some("jetbrains-bold")),
        (MONO_ITALIC, Some("jetbrains-italic")),
        (MONO_BOLD_ITALIC, Some("jetbrains-bold-italic")),
    ]
    .into_iter()
    .enumerate()
    {
        let mut list = Vec::new();
        if let Some(faces) = chosen {
            // A glyph the chosen font lacks comes from the built-in font.
            let name = format!("term-{family}");
            let mut data = FontData::from_owned(faces[i].bytes.clone());
            data.index = faces[i].index;
            if let Some(weight) = faces[i].weight {
                data.tweak.coords = VariationCoords::new([(b"wght", f32::from(weight))]);
            }
            fonts.font_data.insert(name.clone(), data.into());
            list.push(name);
        }
        list.extend(font.map(str::to_string));
        list.extend(fallback.iter().cloned());
        families.insert(FontFamily::Name(family.into()), list);
    }
    ctx.set_fonts(fonts);
}

/// A menu's items, scrolling where the window is too short to hold them all. The scroll
/// follows the keyboard, and a menu opens at its top again.
pub(crate) fn scrolling_menu<R>(ui: &mut egui::Ui, items: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let room = ui.ctx().content_rect().height() - menu_frame_height(ui);
    scroll_in(ui, room, items)
}

/// [`scrolling_menu`] for a menu that opens from a title or a button: it ends at the bottom of
/// the window and never moves up over `opener`, where a second click would choose an item.
pub(crate) fn scrolling_menu_below<R>(
    ui: &mut egui::Ui,
    opener: egui::Rect,
    items: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let room = room_below(ui, opener);
    scroll_in(ui, room, items)
}

/// The height a menu's items can take between `opener` and the bottom of the window.
pub(crate) fn room_below(ui: &egui::Ui, opener: egui::Rect) -> f32 {
    // A point to spare: egui moves a menu that misses the space by a rounding error.
    let room = ui.ctx().content_rect().bottom() - opener.bottom() - menu_frame_height(ui) - 1.0;
    // Half an item can still be clicked in a window with hardly any space left.
    room.max(ui.spacing().interact_size.y / 2.0)
}

fn menu_frame_height(ui: &egui::Ui) -> f32 {
    ui.spacing().menu_margin.sum().y + 2.0 * ui.visuals().window_stroke.width
}

fn scroll_in<R>(ui: &mut egui::Ui, room: f32, items: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let mut area = egui::ScrollArea::vertical()
        .max_height(room)
        .min_scrolled_height(room);
    let opening = ui.is_sizing_pass();
    if opening {
        area = area.vertical_scroll_offset(0.0);
    }
    area.show(ui, |ui| {
        let out = items(ui);
        let last = ui.scope_id().with("menu-focus");
        if opening {
            ui.data_mut(|d| d.remove::<egui::Id>(last));
        }
        // Asking egui about a widget on the frame of a click takes the keyboard from it,
        // one that the click just gave it included.
        let clicking = ui.input(|i| i.pointer.any_pressed() || i.pointer.any_click());
        let focused = ui
            .memory(|m| m.focused())
            .filter(|_| !clicking)
            .and_then(|id| ui.ctx().read_response(id))
            .filter(|r| r.layer_id == ui.layer_id());
        // Only as the keyboard moves, so that the mouse wheel is left alone.
        if let Some(r) = focused {
            if ui.data(|d| d.get_temp::<egui::Id>(last)) != Some(r.id) {
                ui.data_mut(|d| d.insert_temp(last, r.id));
                ui.scroll_to_rect(r.rect, None);
            }
        }
        out
    })
    .inner
}

#[cfg(test)]
mod main_button_tests {
    use super::*;

    #[test]
    fn the_main_button_label_reads_on_every_built_in_theme() {
        for theme in crate::themes::builtin() {
            let chrome = Chrome::from_theme(&theme);
            let ratio = contrast(chrome.on_accent(), chrome.accent);
            assert!(ratio >= 4.5, "{}: {ratio:.2}", theme.name);
        }
    }

    /// What `top`, which may be see-through, looks like painted over `under`.
    fn over(top: Color32, under: Color32) -> Color32 {
        let keep = 1.0 - f32::from(top.a()) / 255.0;
        let channel = |t: u8, u: u8| (f32::from(t) + f32::from(u) * keep).round() as u8;
        Color32::from_rgb(
            channel(top.r(), under.r()),
            channel(top.g(), under.g()),
            channel(top.b(), under.b()),
        )
    }

    #[test]
    fn our_own_colours_have_enough_contrast_in_light_themes() {
        let mut low = Vec::new();
        for theme in crate::themes::builtin().into_iter().filter(|t| t.light) {
            let chrome = Chrome::from_theme(&theme);
            let bg = color(theme.background);
            let mut need = |what: String, top: Color32, under: Color32, ratio: f32| {
                let got = contrast(over(top, under), under);
                if got < ratio {
                    low.push(format!("{}: {what} is {got:.2}, needs {ratio}", theme.name));
                }
            };
            let backgrounds = [
                ("background", bg),
                ("sidebar", chrome.sidebar),
                ("raised", chrome.raised),
                ("hover", chrome.hover),
                ("control", chrome.control),
                ("selected", chrome.selected),
            ];
            for (under_name, under) in backgrounds {
                for (name, top) in [
                    ("text", chrome.text),
                    ("muted", chrome.muted),
                    ("accent", chrome.accent),
                    ("danger", chrome.danger),
                    ("success", chrome.success),
                    ("warning", chrome.warning),
                ] {
                    need(format!("{name} on {under_name}"), top, under, 4.5);
                }
            }
            need(
                "the idle scroll thumb".into(),
                scroll_thumb(&theme, false),
                bg,
                3.0,
            );
            need(
                "the active scroll thumb".into(),
                scroll_thumb(&theme, true),
                bg,
                4.5,
            );
            need("the current match".into(), current_match(&theme), bg, 3.0);
            need(
                "text on the current match".into(),
                bg,
                current_match(&theme),
                4.5,
            );
        }
        assert!(low.is_empty(), "too faint:\n{}", low.join("\n"));
    }

    /// The toolkit's faint text is the shortcut beside a menu item, a field's hint and the
    /// small notes.
    #[test]
    fn faint_text_is_readable_in_every_theme() {
        let mut low = Vec::new();
        for theme in crate::themes::builtin() {
            let ctx = egui::Context::default();
            apply(&ctx, &theme);
            let visuals = ctx.global_style().visuals.clone();
            for (under_name, under) in [
                ("a panel", visuals.panel_fill),
                ("the sidebar", visuals.faint_bg_color),
                ("a menu", visuals.window_fill),
                ("a field", visuals.extreme_bg_color),
            ] {
                let got = contrast(over(visuals.weak_text_color(), under), under);
                if got < 4.5 {
                    low.push(format!("{}: on {under_name} is {got:.2}", theme.name));
                }
            }
        }
        assert!(low.is_empty(), "too faint:\n{}", low.join("\n"));
    }

    /// Faint text still has to look fainter than a label, and what is disabled fainter again.
    #[test]
    fn labels_faint_text_and_disabled_items_look_different_in_every_theme() {
        let mut close = Vec::new();
        for theme in crate::themes::builtin() {
            let ctx = egui::Context::default();
            apply(&ctx, &theme);
            let visuals = ctx.global_style().visuals.clone();
            let menu = visuals.window_fill;
            let on_menu = |c: Color32| over(c, menu);
            let label = visuals.text_color();
            let faint = visuals.weak_text_color();
            for (name, strong, weak) in [
                ("a label and its shortcut", label, faint),
                ("a label on and off", label, visuals.disable(label)),
                ("a shortcut on and off", faint, visuals.disable(faint)),
                (
                    "a shortcut and a label that is off",
                    faint,
                    visuals.disable(label),
                ),
            ] {
                let got = contrast(on_menu(strong), menu) / contrast(on_menu(weak), menu);
                if got < 1.2 {
                    close.push(format!("{}: {name} differ by {got:.2}", theme.name));
                }
            }
        }
        assert!(close.is_empty(), "too alike:\n{}", close.join("\n"));
    }

    /// The row under the pointer has its own background, and must not lose what a menu gains.
    #[test]
    fn faint_text_on_the_row_under_the_pointer_is_never_fainter_than_the_toolkits() {
        let mut low = Vec::new();
        for theme in crate::themes::builtin() {
            let ctx = egui::Context::default();
            apply(&ctx, &theme);
            let visuals = ctx.global_style().visuals.clone();
            let row = visuals.widgets.hovered.weak_bg_fill;
            let usual = visuals.text_color().gamma_multiply(visuals.weak_text_alpha);
            let before = contrast(over(usual, row), row);
            let got = contrast(over(visuals.weak_text_color(), row), row);
            if got < before {
                low.push(format!("{}: {got:.2}, was {before:.2}", theme.name));
            }
        }
        assert!(low.is_empty(), "fainter:\n{}", low.join("\n"));
    }

    /// On a mid-grey background even white or black text can stay under the mark, so nothing may
    /// be taken off it.
    #[test]
    fn faint_text_that_cannot_be_readable_gets_the_full_text_colour() {
        let mut faint = Vec::new();
        for (light, grey, text) in [(false, 128, 255), (true, 110, 0)] {
            let mut theme = crate::themes::builtin()
                .into_iter()
                .find(|t| t.light == light)
                .expect("a theme of each kind");
            theme.background = Rgb8(grey, grey, grey);
            theme.foreground = Rgb8(text, text, text);
            let ctx = egui::Context::default();
            apply(&ctx, &theme);
            let visuals = ctx.global_style().visuals.clone();
            let full = visuals.text_color();
            assert!(contrast(full, visuals.panel_fill) < 4.5, "light {light}");
            if visuals.weak_text_color() != full {
                faint.push(format!("light {light}: {:?}", visuals.weak_text_color()));
            }
        }
        assert!(
            faint.is_empty(),
            "weaker than the text:\n{}",
            faint.join("\n")
        );
    }

    /// A theme whose faint text already reads well keeps it as it is.
    #[test]
    fn faint_text_that_is_readable_already_is_left_alone() {
        let mut theme = crate::themes::builtin()
            .into_iter()
            .find(|t| !t.light)
            .expect("a dark theme");
        theme.background = Rgb8(0, 0, 0);
        theme.foreground = Rgb8(255, 255, 255);
        let ctx = egui::Context::default();
        apply(&ctx, &theme);
        let visuals = ctx.global_style().visuals.clone();
        let usual = visuals.text_color().gamma_multiply(visuals.weak_text_alpha);
        assert_eq!(visuals.weak_text_color(), usual);
    }

    #[test]
    fn muted_text_and_the_idle_thumb_are_readable_in_dark_themes() {
        let mut low = Vec::new();
        for theme in crate::themes::builtin().into_iter().filter(|t| !t.light) {
            let chrome = Chrome::from_theme(&theme);
            let bg = color(theme.background);
            let mut need = |what: String, top: Color32, under: Color32, ratio: f32| {
                let got = contrast(over(top, under), under);
                if got < ratio {
                    low.push(format!("{}: {what} is {got:.2}, needs {ratio}", theme.name));
                }
            };
            for (under_name, under) in [
                ("background", bg),
                ("sidebar", chrome.sidebar),
                ("raised", chrome.raised),
                ("hover", chrome.hover),
                ("control", chrome.control),
                ("selected", chrome.selected),
            ] {
                need(format!("muted on {under_name}"), chrome.muted, under, 4.5);
            }
            // Folder names and a row's transfer mark are drawn in the accent colour.
            need(
                "accent on selected".into(),
                chrome.accent,
                chrome.selected,
                4.5,
            );
            let idle = scroll_thumb(&theme, false);
            let active = scroll_thumb(&theme, true);
            need("the idle scroll thumb".into(), idle, bg, 3.0);
            need("the active scroll thumb".into(), active, bg, 4.5);
        }
        assert!(low.is_empty(), "too faint:\n{}", low.join("\n"));
    }
}
