//! A hidden text field with a button to show what was typed.

use super::*;

/// What the field remembers between frames: is the text on show, and the last pass it was drawn.
type View = (bool, u64);

/// A password or passphrase field with a "Show password" button at its right end. The text goes
/// back to hidden when the field was not drawn since the last pass (the prompt closed or was
/// answered) or when [`hide_secret`] is called. The button is reached with Tab and is never what
/// Enter does. Returns the response of the text field.
pub(super) fn secret_edit(
    ui: &mut Ui,
    text: &mut String,
    id: egui::Id,
    enabled: bool,
) -> egui::Response {
    let key = id.with("show-secret");
    let pass = ui.ctx().cumulative_pass_nr();
    let (mut show, last) = ui
        .data(|d| d.get_temp::<View>(key))
        .unwrap_or((false, pass));
    if pass.saturating_sub(last) > 1 {
        show = false;
    }
    let response = ui
        .horizontal(|ui| {
            let button = 64.0;
            let edit = TextEdit::singleline(text)
                .password(!show)
                .id(id)
                .desired_width(
                    (ui.available_width() - button - ui.spacing().item_spacing.x).max(60.0),
                );
            let response = ui.add_enabled(enabled, edit);
            let name = if show {
                "Hide password"
            } else {
                "Show password"
            };
            let toggle = ui
                .add_enabled(
                    enabled,
                    egui::Button::new(if show { "Hide" } else { "Show" })
                        .min_size(egui::vec2(button, 0.0)),
                )
                .on_hover_text(name);
            toggle.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
            if toggle.clicked() {
                show = !show;
                response.request_focus();
            }
            response
        })
        .inner;
    ui.data_mut(|d| d.insert_temp(key, (show, pass)));
    if !show && response.has_focus() && crate::caps_lock::is_on() {
        ui.colored_label(ui.visuals().warn_fg_color, "Caps Lock is on");
    }
    response
}

/// Puts a field back to hidden, for when its prompt is answered.
pub(super) fn hide_secret(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|d| d.remove::<View>(id.with("show-secret")));
}
