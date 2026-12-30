//! The list behind "Highlight states and addresses": which words and addresses are coloured,
//! your own words, and a line that shows the result.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText, Ui};
use linecon_config::{CustomKeyword, Inherited, KeywordGroup, Keywords};

use super::inspector::flow_row;
use crate::highlight::{self, Matcher, Tone};
use crate::style::Chrome;

/// What the preview line says.
const PREVIEW: &str = "Gi1/0/1 is up, line protocol is down";

/// The colours a theme gives the highlighting, and the colours of its screen.
pub(super) struct Palette {
    pub(super) good: Color32,
    pub(super) bad: Color32,
    pub(super) warn: Color32,
    pub(super) address: Color32,
    pub(super) hardware: Color32,
    pub(super) text: Color32,
    pub(super) background: Color32,
}

impl Palette {
    pub(super) fn of(theme: &crate::themes::Theme) -> Self {
        let c = |i: usize| crate::style::color(theme.ansi[i]);
        Self {
            good: c(2),
            bad: c(1),
            warn: c(3),
            address: c(6),
            hardware: c(5),
            text: crate::style::color(theme.foreground),
            background: crate::style::color(theme.background),
        }
    }

    fn tone(&self, tone: Tone) -> Color32 {
        match tone {
            Tone::Good => self.good,
            Tone::Bad => self.bad,
            Tone::Warn => self.warn,
            Tone::Address => self.address,
            Tone::Hardware => self.hardware,
        }
    }
}

fn open_id() -> egui::Id {
    egui::Id::unique("linecon-keyword-list-open")
}

/// The "Customize…" button, and the list under it while it is open. Returns whether the
/// words changed.
pub(super) fn keyword_list(
    ui: &mut Ui,
    resolved: &Inherited<Keywords>,
    own: &mut Option<Keywords>,
    palette: &Palette,
    chrome: &Chrome,
) -> bool {
    let mut open = ui.data(|d| d.get_temp::<bool>(open_id()).unwrap_or(false));
    ui.horizontal(|ui| {
        if ui.button("Customize\u{2026}").clicked() {
            open = !open;
        }
    });
    ui.data_mut(|d| d.insert_temp(open_id(), open));
    if !open {
        return false;
    }

    let mut current = own.clone().unwrap_or_else(|| resolved.value.clone());
    let before = current.clone();
    let mut reset = false;
    // A control used from the keyboard went away, so the field takes the keyboard.
    let mut to_field = false;
    egui::Frame::new()
        .fill(chrome.raised)
        .corner_radius(4.0)
        .inner_margin(8.0)
        .show(ui, |ui| {
            preview(ui, &current, palette);
            ui.add_space(6.0);
            for (group, title) in [
                (KeywordGroup::Good, "Good words"),
                (KeywordGroup::Warn, "Warning words"),
                (KeywordGroup::Bad, "Bad words"),
            ] {
                to_field |= words_of(ui, &mut current, group, title, chrome);
            }
            ui.add_space(4.0);
            ui.label(RichText::new("Addresses").size(12.0).color(chrome.muted));
            ui.horizontal_wrapped(|ui| {
                let mut ips = !current.no_ip;
                if ui.checkbox(&mut ips, "IP addresses").changed() {
                    current.no_ip = !ips;
                }
                let mut macs = !current.no_mac;
                if ui.checkbox(&mut macs, "MAC addresses").changed() {
                    current.no_mac = !macs;
                }
            });
            ui.add_space(4.0);
            let field = add_word(ui, &mut current, chrome);
            ui.add_space(6.0);
            let button = ui.add_enabled(own.is_some(), egui::Button::new("Reset to defaults"));
            if button.clicked() {
                reset = true;
                // It greys out now.
                to_field |= button.has_focus();
            }
            if to_field {
                field.request_focus();
            }
        });
    if reset {
        *own = None;
        return true;
    }
    if current != before {
        *own = Some(current);
        return true;
    }
    false
}

/// The sample line, drawn the way the terminal would draw it.
fn preview(ui: &mut Ui, words: &Keywords, palette: &Palette) {
    let row: Vec<char> = PREVIEW.chars().collect();
    let tones = highlight::row_tones(&row, &Matcher::new(words));
    let font = FontId::monospace(13.0);
    let mut job = LayoutJob::default();
    let mut start = 0;
    while start < row.len() {
        let tone = tones[start];
        let mut end = start + 1;
        while end < row.len() && tones[end] == tone {
            end += 1;
        }
        let text: String = row[start..end].iter().collect();
        job.append(
            &text,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: tone.map_or(palette.text, |t| palette.tone(t)),
                ..Default::default()
            },
        );
        start = end;
    }
    egui::Frame::new()
        .fill(palette.background)
        .corner_radius(3.0)
        .inner_margin(6.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(job);
        });
}

/// One group: its built-in words with a box each, then the words added to it. Returns whether
/// the last added word was removed from the keyboard, which then has nowhere to go here.
fn words_of(
    ui: &mut Ui,
    current: &mut Keywords,
    group: KeywordGroup,
    title: &str,
    chrome: &Chrome,
) -> bool {
    ui.label(RichText::new(title).size(12.0).color(chrome.muted));
    let mut remove = None;
    let mut buttons = Vec::new();
    ui.horizontal_wrapped(|ui| {
        for word in highlight::built_in(group) {
            // A word added with the same text takes its place.
            if current
                .added
                .iter()
                .any(|k| k.word.eq_ignore_ascii_case(word))
            {
                continue;
            }
            let mut on = !current.off.iter().any(|o| o.eq_ignore_ascii_case(word));
            if ui.checkbox(&mut on, word).changed() {
                if on {
                    current.off.retain(|o| !o.eq_ignore_ascii_case(word));
                } else {
                    current.off.push(word.to_string());
                }
            }
        }
        for (i, added) in current.added.iter().enumerate() {
            if added.group != group {
                continue;
            }
            ui.label(RichText::new(&added.word).strong());
            let name = format!("Remove {}", added.word);
            // Its own id, so the keyboard stays on this word when one before it goes.
            let id = ui.scope_id().with(("remove", added.word.to_lowercase()));
            let button = ui
                .scope_builder(egui::UiBuilder::new().scope_id(id), |ui| {
                    ui.small_button("\u{d7}")
                })
                .inner
                .on_hover_text(&name);
            button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
            if button.clicked() {
                remove = Some((i, buttons.len(), button.has_focus()));
            }
            buttons.push(button);
        }
    });
    let Some((i, at, by_keyboard)) = remove else {
        return false;
    };
    current.added.remove(i);
    if !by_keyboard {
        return false;
    }
    // On to the next word, or the one before when this was the last.
    let next = buttons
        .get(at + 1)
        .or(at.checked_sub(1).map(|b| &buttons[b]));
    if let Some(next) = next {
        next.request_focus();
    }
    next.is_none()
}

/// The field and group picker for a word of your own. Returns the field.
fn add_word(ui: &mut Ui, current: &mut Keywords, chrome: &Chrome) -> egui::Response {
    let draft_id = egui::Id::unique("linecon-keyword-draft");
    let group_id = egui::Id::unique("linecon-keyword-draft-group");
    let mut draft = ui.data(|d| d.get_temp::<String>(draft_id).unwrap_or_default());
    let mut group = ui.data(|d| d.get_temp::<KeywordGroup>(group_id).unwrap_or_default());
    let label = ui.label(
        RichText::new("Word or phrase to add")
            .size(12.0)
            .color(chrome.muted),
    );
    let field = ui.add(
        egui::TextEdit::singleline(&mut draft)
            .hint_text("for example flapping")
            .desired_width(ui.available_width()),
    );
    let field = field.labelled_by(label.id);
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    flow_row(ui, |ui| {
        for (value, text) in [
            (KeywordGroup::Good, "Good"),
            (KeywordGroup::Warn, "Warning"),
            (KeywordGroup::Bad, "Bad"),
        ] {
            if ui.selectable_label(group == value, text).clicked() {
                group = value;
            }
        }
        let word = draft.trim().to_string();
        let new = !word.is_empty()
            && !current
                .added
                .iter()
                .any(|k| k.word.eq_ignore_ascii_case(&word));
        let button = ui.add_enabled(new, egui::Button::new("Add word"));
        if entered || (button.clicked() && button.has_focus()) {
            // Ready for the next word: Enter gives the field's keyboard up, and the button
            // greys out.
            field.request_focus();
        }
        if button.clicked() || (entered && new) {
            current.added.push(CustomKeyword { word, group });
            draft.clear();
        }
    });
    ui.data_mut(|d| {
        d.insert_temp(draft_id, draft);
        d.insert_temp(group_id, group);
    });
    field
}
