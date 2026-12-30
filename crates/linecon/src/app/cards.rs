//! The questions and failures shown on a pane.

use super::*;
use linecon_engine::hostkeys::type_label;

/// Who a host key question is for: the tab's name and the host the engine asked about, so
/// with several tabs connecting at once it is clear which one is asking.
pub(super) fn host_key_who(name: &str, key: &linecon_engine::HostKeyPrompt) -> String {
    let host = if key.port > 0 && key.port != 22 {
        format!("{} port {}", key.host, key.port)
    } else {
        key.host.clone()
    };
    if key.host.is_empty() || name.is_empty() {
        if key.host.is_empty() {
            name.to_string()
        } else {
            host
        }
    } else if name == key.host {
        host
    } else {
        format!("{name} ({host})")
    }
}

/// What a host key question is about, from least to most worrying, and who it is for.
pub(super) fn host_key_heading(
    key: &linecon_engine::HostKeyPrompt,
    who: &str,
    chrome: &Chrome,
) -> (String, Color32) {
    if key.changed {
        (format!("Host key has CHANGED for {who}"), chrome.danger)
    } else if !key.known_types.is_empty() {
        (format!("Different key type for {who}"), chrome.danger)
    } else if key.forgotten {
        (format!("Forgotten host key for {who}"), chrome.warning)
    } else if key.unread {
        (format!("Unchecked host key for {who}"), chrome.warning)
    } else {
        (format!("New host key for {who}"), chrome.warning)
    }
}

/// The SHA256 fingerprint from the engine's text, on its own.
fn sha256_fingerprint(key: &linecon_engine::HostKeyPrompt) -> Option<&str> {
    key.fingerprint()
        .split_whitespace()
        .find(|word| word.starts_with("SHA256:"))
}

/// The body of a host key question: what it means, the key type and fingerprint on their own
/// lines with a way to copy the fingerprint, and the engine's own text. For a host never seen
/// before that text folds away; for anything more worrying it stays in view.
pub(super) fn host_key_details(
    ui: &mut Ui,
    key: &linecon_engine::HostKeyPrompt,
    salt: egui::Id,
    chrome: &Chrome,
) {
    if key.is_new_host() {
        ui.label(
            "This is the first connection to this host, so there is no saved key to check it \
             against. If you can, check the fingerprint with the device.",
        );
    } else if !key.known_types.is_empty() {
        ui.label(
            RichText::new(format!(
                "This host is known with a different key. You have trusted its {} key before, \
                 and it is now offering {}. Only continue if you know why this changed: this \
                 is also what someone intercepting the connection would do.",
                key.known_types
                    .iter()
                    .map(|t| type_label(t))
                    .collect::<Vec<_>>()
                    .join(", "),
                type_label(&key.key_type)
            ))
            .color(chrome.danger),
        );
    } else if key.forgotten && !key.changed {
        ui.label(
            "Its remembered key was removed in settings. Check this fingerprint with the device \
             before trusting it.",
        );
    }
    if key.unread {
        ui.label(
            "The file with the remembered host keys could not be read, so this host may have a \
             saved key that is not shown here. Check this fingerprint with the device before \
             trusting it.",
        );
    }
    ui.add_space(4.0);
    let fingerprint = sha256_fingerprint(key);
    // Rows, not a Grid: a new Grid asks egui for a second layout pass, and a question that
    // arrives must not cost the user's field its keyboard focus on that pass.
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Key type").color(chrome.muted));
        ui.label(RichText::new(type_label(&key.key_type)).monospace());
    });
    if let Some(fingerprint) = fingerprint {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Fingerprint").color(chrome.muted));
            ui.add(egui::Label::new(RichText::new(fingerprint).monospace()).wrap());
            if ui.small_button("Copy fingerprint").clicked() {
                ui.ctx().copy_text(fingerprint.to_string());
            }
        });
    }
    ui.add_space(4.0);
    let engine_text = |ui: &mut Ui| {
        ui.add(
            egui::Label::new(
                RichText::new(&key.description)
                    .monospace()
                    .size(11.5)
                    .color(chrome.muted),
            )
            .wrap(),
        );
    };
    if key.is_new_host() && fingerprint.is_some() {
        egui::CollapsingHeader::new("Details")
            .id_salt(salt.with("details"))
            .show(ui, engine_text);
    } else {
        engine_text(ui);
    }
}

/// The tallest the text of a card grows before it scrolls.
const CARD_TEXT_MAX: f32 = 420.0;

/// A card's text over its buttons. The text scrolls and the buttons stay put, however small
/// the pane is.
fn text_over_buttons<R>(
    ui: &mut Ui,
    id: egui::Id,
    text: impl FnOnce(&mut Ui),
    buttons: impl FnOnce(&mut Ui) -> R,
) -> R {
    // What the buttons took last time. They can wrap, so it is measured rather than assumed.
    let below = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(80.0);
    let room = (ui.available_height() - below).clamp(36.0, CARD_TEXT_MAX);
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(room)
        .min_scrolled_height(room)
        .auto_shrink([false, true])
        .show(ui, text);
    let top = ui.cursor().top();
    let answer = buttons(ui);
    let taken = ui.min_rect().bottom() - top;
    if (taken - below).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(id, taken));
        ui.ctx().request_repaint();
    }
    answer
}

/// Tab from a card's last answer goes back to its first rather than out of the card, and
/// Shift+Tab still goes to the answer before it.
fn keep_tab_on_answers(ui: &mut Ui, answers: &[&egui::Response]) {
    let [first, .., last] = answers else {
        return;
    };
    if !last.has_focus() {
        return;
    }
    // The filter takes hold from the frame after the one that brought the focus here.
    if last.gained_focus() {
        ui.ctx().request_repaint();
        return;
    }
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(
            last.id,
            egui::EventFilter {
                tab: true,
                ..Default::default()
            },
        );
    });
    let (tab, back) = ui.input(|i| (i.key_pressed(Key::Tab), i.modifiers.shift));
    if tab {
        let next = if back {
            answers[answers.len() - 2]
        } else {
            first
        };
        next.request_focus();
    }
}

/// How long a question must have been on screen before Enter or Space can answer it.
const ANSWER_KEYS_SETTLE: f64 = 0.5;

/// Enter and Space, out of the input while a question draws its buttons. Dropping this puts
/// them back for whatever is drawn afterwards, such as a terminal in the other half of a split.
pub(super) struct HeldBackKeys {
    ctx: egui::Context,
    events: Vec<egui::Event>,
}

impl Drop for HeldBackKeys {
    fn drop(&mut self) {
        let events = std::mem::take(&mut self.events);
        self.ctx.input_mut(|i| i.events = events);
    }
}

/// The one rule for every question a key can answer (host key, certificate, password and
/// the rest): a key answers only when it is pressed after the question appeared. The repeats
/// of a key already down never count, and neither does a press in the first moment, which was
/// meant for whatever had the keyboard before. `id` is where the question is asked and
/// `question` tells one question there from the next.
pub(super) fn hold_back_answer_keys(
    ctx: &egui::Context,
    id: egui::Id,
    question: &str,
) -> HeldBackKeys {
    let pass = ctx.cumulative_pass_nr();
    let (now, returned) = ctx.input(|i| {
        let returned = i
            .events
            .iter()
            .any(|e| matches!(e, egui::Event::WindowFocused(true)));
        (i.time, returned)
    });
    let state = id.with(("linecon-answer-keys", question));
    let since = ctx.data_mut(|d| {
        let since = match d.get_temp::<(f64, u64)>(state) {
            // Still on screen since the last pass.
            Some((since, last)) if pass <= last + 1 && !returned => since,
            _ => now,
        };
        d.insert_temp(state, (since, pass));
        since
    });
    let settling = now - since < ANSWER_KEYS_SETTLE;
    let events = ctx.input_mut(|i| {
        let events = i.events.clone();
        i.events.retain(|event| {
            !matches!(
                event,
                egui::Event::Key {
                    key: Key::Enter | Key::Space,
                    pressed: true,
                    repeat,
                    ..
                } if *repeat || settling
            )
        });
        events
    });
    HeldBackKeys {
        ctx: ctx.clone(),
        events,
    }
}

/// The terminal of the pane a question is on.
#[derive(Clone, Copy)]
pub(super) struct AskingPane {
    terminal: egui::Id,
    /// The keyboard was on that terminal, or nowhere with that pane focused.
    had_keyboard: bool,
    /// A menu or a dialog lay over the window, and takes Escape itself.
    covered: bool,
}

/// Whether Escape was pressed for a question: with the keyboard on its pane, or on one of
/// its own `widgets`. Escape in another pane or field, or for something on top, is left to them.
fn escaped(ui: &Ui, pane: Option<AskingPane>, widgets: &[&egui::Response]) -> bool {
    !pane.is_some_and(|p| p.covered)
        && ui.input(|i| i.key_pressed(Key::Escape))
        && (pane.is_some_and(|p| p.had_keyboard) || widgets.iter().any(|w| w.lost_focus()))
}

/// The three answers. Enter takes the highlighted one: trusting a host never seen before, or
/// backing out of a key that contradicts what is remembered. That one takes a deliberate click.
/// The `pane`'s terminal may be typing when the question arrives; any other field keeps the keyboard.
pub(super) fn host_key_buttons(
    ui: &mut Ui,
    key: &linecon_engine::HostKeyPrompt,
    pane: Option<AskingPane>,
    chrome: &Chrome,
) -> Option<HostKeyVerdict> {
    let terminal = pane.map(|p| p.terminal);
    let mut answer = None;
    let new_host = key.is_new_host();
    ui.horizontal_wrapped(|ui| {
        let trust = if new_host {
            chrome.add_main_button(ui, "Trust and remember")
        } else {
            ui.button("Trust and remember")
        };
        if trust.clicked() {
            answer = Some(HostKeyVerdict::AcceptAndStore);
        }
        let once = ui.button("Connect once");
        if once.clicked() {
            answer = Some(HostKeyVerdict::AcceptOnce);
        }
        let cancel = if new_host {
            ui.button("Cancel")
        } else {
            chrome.add_main_button(ui, "Cancel")
        };
        if cancel.clicked() || escaped(ui, pane, &[&trust, &once, &cancel]) {
            answer = Some(HostKeyVerdict::Reject);
        }
        // The file browser's question sits in a panel, which Tab moves through as usual.
        if terminal.is_some() {
            keep_tab_on_answers(ui, &[&trust, &once, &cancel]);
        }
        let idle = ui
            .ctx()
            .memory(|m| m.focused().is_none_or(|f| Some(f) == terminal));
        if idle && answer.is_none() {
            if new_host {
                trust.request_focus();
            } else {
                cancel.request_focus();
            }
        }
    });
    answer
}

/// The question for a server certificate that cannot be trusted unasked. `Some(true)` is
/// trust it, `Some(false)` is refuse it. Only a first sight of a certificate can be taken
/// with Enter; anything that contradicts what is remembered or checked has to be clicked.
pub(super) fn cert_card(
    ui: &mut Ui,
    decision: &linecon_engine::tls::CertDecision,
    who: &str,
    pane: AskingPane,
    chrome: &Chrome,
) -> Option<bool> {
    let terminal = pane.terminal;
    use linecon_engine::tls::Reason;
    let (heading, color, text) = match decision.reason {
        Reason::Unknown => (
            format!("New certificate for {who}"),
            chrome.warning,
            "This is the first connection to this server, and no authority vouches for its \
             certificate. If you can, check the fingerprint with the device.",
        ),
        Reason::Changed => (
            format!("Certificate has CHANGED for {who}"),
            chrome.danger,
            "This server offers a different certificate from the one you trusted. Only \
             continue if you know why: this is also what someone intercepting the \
             connection would do.",
        ),
        Reason::NameMismatch => (
            format!("Certificate is for a different name: {who}"),
            chrome.danger,
            "The certificate is not valid for the name this session connects to.",
        ),
        Reason::Expired => (
            format!("Certificate has expired for {who}"),
            chrome.danger,
            "The certificate is out of date.",
        ),
        Reason::UntrustedAuthority => (
            format!("Certificate is not from a trusted authority for {who}"),
            chrome.warning,
            "The certificate's issuer is not one this computer trusts.",
        ),
    };
    let details = |ui: &mut Ui| {
        ui.label(RichText::new(heading).color(color).size(15.0));
        ui.add_space(4.0);
        ui.label(text);
        ui.add_space(4.0);
        ui.label(RichText::new("Public key (SHA-256)").color(chrome.muted));
        ui.label(RichText::new(&decision.spki).monospace());
        ui.label(RichText::new("Certificate (SHA-256)").color(chrome.muted));
        ui.label(RichText::new(&decision.cert).monospace());
        if let Some(previous) = &decision.previous {
            ui.label(RichText::new("Previously trusted public key (SHA-256)").color(chrome.muted));
            ui.label(RichText::new(previous).monospace());
        }
    };
    let first_sight = decision.reason == Reason::Unknown;
    let mut answer = None;
    text_over_buttons(ui, terminal.with("linecon-cert-text"), details, |ui| {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            let trust = if first_sight {
                chrome.add_main_button(ui, "Trust and remember")
            } else {
                ui.button("Trust and remember")
            };
            if trust.clicked() {
                answer = Some(true);
            }
            let cancel = if first_sight {
                ui.button("Cancel")
            } else {
                chrome.add_main_button(ui, "Cancel")
            };
            if cancel.clicked() || escaped(ui, Some(pane), &[&trust, &cancel]) {
                answer = Some(false);
            }
            keep_tab_on_answers(ui, &[&trust, &cancel]);
            let idle = ui
                .ctx()
                .memory(|m| m.focused().is_none_or(|f| f == terminal));
            if idle && answer.is_none() {
                if first_sight {
                    trust.request_focus();
                } else {
                    cancel.request_focus();
                }
            }
        });
    });
    answer
}

pub(super) fn entry_policy(
    entry: Option<&PaneEntry>,
) -> linecon_engine::algorithms::AlgorithmPolicy {
    entry
        .map(|e| e.pane.spec.policy.clone())
        .unwrap_or_else(linecon_engine::algorithms::AlgorithmPolicy::legacy)
}
pub(super) use crate::pane::{is_password_field, is_username_field, Refusal};

/// The label for a prompt field and its hover text. PuTTY asks for a key's passphrase with the
/// whole path in the label, which wraps in a narrow pane, so that becomes "Passphrase" with the
/// path on hover.
fn field_label(field: &linecon_engine::PromptField) -> (String, Option<String>) {
    let text = field.text.trim_end_matches([' ', ':']);
    if field.hover.is_none() {
        if let Some(path) = text
            .strip_prefix("Passphrase for key \"")
            .and_then(|rest| rest.strip_suffix('"'))
        {
            return ("Passphrase".to_string(), Some(path.to_string()));
        }
    }
    (text.to_string(), field.hover.clone())
}

/// Why the prompt card is asking, so it can say so.
#[derive(Clone, Copy)]
pub(super) struct CardWhy {
    pub refusal: Refusal,
    pub via_jump_host: bool,
}

pub(super) enum CardAction {
    None,
    Answer,
    Cancel,
    HostKey(HostKeyVerdict),
    /// Telnet over TLS: trust the certificate being shown, or refuse it.
    Cert {
        trust: bool,
    },
    Reconnect,
    StopRetrying,
    /// Put what was typed in the quick connect box back, for editing.
    EditTyped,
    /// Open on this serial device for this connection only.
    UseSerialPort(String),
    Close,
    EnableLegacy,
}

/// What the box under a prompt's fields offers to save.
pub(super) enum Remember<'a> {
    /// The username and password, as a login.
    Login(&'a mut bool),
    /// The key file's passphrase. `stale` when the saved one was sent and did not open it.
    KeyPassphrase { tick: &'a mut bool, stale: bool },
}

/// The prompt's title, the server's text and the note that it came from the server.
pub(super) fn prompt_header(ui: &mut Ui, prompt: &linecon_engine::Prompt, chrome: &Chrome) {
    if let Some(name) = prompt.name.as_ref().filter(|n| !n.is_empty()) {
        ui.label(RichText::new(name).size(15.0));
    }
    if let Some(instruction) = prompt.instruction.as_ref().filter(|i| !i.is_empty()) {
        // A long banner scrolls inside the card, so the fields and buttons stay in view.
        let room = (ui.available_height() * 0.4).clamp(48.0, 220.0);
        egui::ScrollArea::vertical()
            .id_salt("linecon-prompt-instruction")
            .max_height(room)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.label(RichText::new(instruction).color(chrome.muted));
            });
    }
    if prompt.from_server {
        ui.label(
            RichText::new("This text came from the server.")
                .color(chrome.muted)
                .size(12.0),
        );
    }
}

pub(super) fn prompt_card(
    ui: &mut Ui,
    prompt: &linecon_engine::Prompt,
    answers: &mut Vec<String>,
    remember: Option<Remember<'_>>,
    why: CardWhy,
    pane: AskingPane,
    chrome: &Chrome,
) -> CardAction {
    let terminal = pane.terminal;
    let CardWhy {
        refusal,
        via_jump_host,
    } = why;
    let mut action = CardAction::None;
    answers.resize(prompt.fields.len(), String::new());
    prompt_header(ui, prompt, chrome);
    match refusal {
        Refusal::None => {}
        Refusal::Saved => {
            ui.label(
                RichText::new("The saved password was refused. Type the current one.")
                    .color(chrome.warning),
            );
        }
        Refusal::Typed => {
            ui.label(RichText::new("That password was refused. Try again.").color(chrome.warning));
        }
    }
    ui.add_space(4.0);
    let mut submit = false;
    // Whether the keyboard was on a field or box of this card when Escape was pressed.
    let mut left = false;
    // Room for the checkbox and the buttons below stays reserved; many fields scroll.
    let room = (ui.available_height() - if remember.is_some() { 80.0 } else { 56.0 }).max(60.0);
    egui::ScrollArea::vertical()
        .id_salt("linecon-prompt-fields")
        .max_height(room)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (index, field) in prompt.fields.iter().enumerate() {
                let (text, hover) = field_label(field);
                let mut label = ui.label(text);
                if let Some(hover) = hover {
                    label = label.on_hover_text(hover);
                }
                let label = label.id;
                let field_id = terminal.with(("linecon-prompt", index));
                let response = if field.echo {
                    ui.add(
                        TextEdit::singleline(&mut answers[index])
                            .id(field_id)
                            .desired_width(f32::INFINITY),
                    )
                } else {
                    secret_edit(ui, &mut answers[index], field_id, true)
                }
                .labelled_by(label);
                left |= response.lost_focus();
                if index + 1 == prompt.fields.len() {
                    if let Some(error) = &prompt.error {
                        ui.label(RichText::new(format!("\u{26a0} {error}")).color(chrome.danger));
                    }
                }
                // Check Enter first. It takes focus from the field, and refocusing an
                // unfocused field below would hide that it was ever pressed.
                if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    submit = true;
                }
                // Whoever was typing in the terminal is now being asked something.
                let idle = ui
                    .ctx()
                    .memory(|m| m.focused().is_none_or(|f| f == terminal));
                if index == 0 && idle && !submit {
                    response.request_focus();
                }
            }
        });
    match remember {
        Some(Remember::Login(tick)) => {
            ui.add_space(2.0);
            let label = if refusal == Refusal::Saved {
                "Update the saved password"
            } else {
                "Remember this login"
            };
            let tick = ui.checkbox(tick, label).on_hover_text(
                "Saved only if the device accepts it. Passwords go in the secure store.",
            );
            left |= tick.lost_focus();
        }
        Some(Remember::KeyPassphrase { tick, stale }) => {
            if stale {
                ui.label(
                    RichText::new("The saved passphrase did not open the key.")
                        .color(chrome.danger),
                );
            }
            ui.add_space(2.0);
            let tick = ui.checkbox(tick, "Remember this passphrase").on_hover_text(
                "Saved only if the session connects. It goes in the secure store, with this \
                     login.",
            );
            left |= tick.lost_focus();
        }
        None => {}
    }
    if via_jump_host {
        ui.add_space(2.0);
        ui.label(
            RichText::new(
                "Saved passwords are not used through a jump host, because either machine \
                 could be asking.",
            )
            .color(chrome.muted)
            .size(12.0),
        );
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let go = chrome.add_main_button(ui, "Continue");
        if go.clicked() || submit {
            action = CardAction::Answer;
        }
        let cancel = ui.button("Cancel");
        let pane = Some(AskingPane {
            had_keyboard: pane.had_keyboard || left,
            ..pane
        });
        if cancel.clicked() || escaped(ui, pane, &[&go, &cancel]) {
            action = CardAction::Cancel;
        }
    });
    if !matches!(action, CardAction::None) {
        for index in 0..prompt.fields.len() {
            hide_secret(ui.ctx(), terminal.with(("linecon-prompt", index)));
        }
    }
    action
}

/// What a session waits for before it can connect, along the bottom of its pane where the
/// disconnected bar would be. There is nothing on it to press, and it leaves the keyboard alone.
fn waiting_bar(ui: &mut Ui, rect: Rect, says: String, chrome: &Chrome) {
    let height = ui.spacing().interact_size.y + 8.0;
    let top = (rect.bottom() - height).max(rect.top());
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(pos2(rect.left(), top), rect.max))
            .layout(egui::Layout::top_down(Align::Min)),
    );
    Frame::new()
        .fill(chrome.raised)
        .stroke(Stroke::new(1.0, chrome.border))
        .inner_margin(Margin::symmetric(8, 3))
        .show(&mut child, |ui| {
            ui.set_width(rect.width() - 18.0);
            ui.set_min_height(ui.spacing().interact_size.y);
            let says = RichText::new(says).color(chrome.text);
            ui.add(egui::Label::new(says).truncate().selectable(false));
        });
}

/// The pane's status, with an ended session's reason in the plain words of its card, cut
/// short for a tab's name and the hovers. PuTTY's own wording stays on the card.
pub(super) fn plain_status(pane: &crate::pane::Pane) -> Status {
    let status = pane.status();
    let Status::Closed { reason } = &status else {
        return status;
    };
    if pane.shared.failure.lock().unwrap().is_some() {
        return Status::Closed {
            reason: Some("the device only offers older encryption".to_string()),
        };
    }
    match reason
        .as_deref()
        .and_then(crate::serial_ports::OpenFailure::parse)
    {
        Some(open) => Status::Closed {
            reason: Some(open.short()),
        },
        None => status,
    }
}

/// Why the connection failed, in plain words: what the device offers that is not used by
/// default, and what the button changes. PuTTY's message and the full lists sit behind
/// Details, each item marked in words as well as colour.
pub(super) fn failure_card(
    ui: &mut Ui,
    failure: &NegotiationFailure,
    name: &str,
    saved: bool,
    pane: AskingPane,
    chrome: &Chrome,
) -> CardAction {
    let salt = pane.terminal;
    let mut action = CardAction::None;
    ui.label(
        RichText::new("Could not agree on algorithms")
            .color(chrome.danger)
            .size(15.0),
    );
    let details = |ui: &mut Ui| {
        ui.label(format!(
            "{name} only offers older encryption that linecon0 does not use by default."
        ));
        let unusable = failure.unusable();
        if !unusable.is_empty() {
            ui.add_space(2.0);
            for (kind, names) in &unusable {
                ui.label(RichText::new(format!("{kind}: {names}")).monospace());
            }
        }
        ui.add_space(4.0);
        let empty = linecon_engine::negotiation::ServerOffer::default();
        let offer = failure.offer.as_ref().unwrap_or(&empty);
        egui::CollapsingHeader::new("Details")
            .id_salt(salt.with("failure-details"))
            .show(ui, |ui| {
                ui.label(RichText::new(&failure.reason).color(chrome.muted));
                match &failure.offer {
                    Some(offer) => ui.label(
                        RichText::new(&offer.banner)
                            .monospace()
                            .size(12.0)
                            .color(chrome.muted),
                    ),
                    None => ui.label(
                        RichText::new("The device's full offer could not be read.")
                            .color(chrome.muted),
                    ),
                };
                ui.add_space(4.0);
                let rows = [
                    ("Key exchange", &offer.kex, &failure.allowed_kex),
                    ("Host key", &offer.host_keys, &failure.allowed_host_keys),
                    ("Cipher", &offer.ciphers_c2s, &failure.allowed_ciphers),
                    ("MAC", &offer.macs_c2s, &failure.allowed_macs),
                ];
                for (label, offered, allowed) in rows {
                    ui.label(RichText::new(label).size(13.0));
                    let mut job = egui::text::LayoutJob::default();
                    let mono = FontId::monospace(11.5);
                    let mut push = |text: &str, color: Color32| {
                        job.append(text, 0.0, egui::TextFormat::simple(mono.clone(), color));
                    };
                    push("device  ", chrome.muted);
                    if offered.is_empty() {
                        push("(not read)", chrome.muted);
                    }
                    for (index, name) in offered.iter().enumerate() {
                        if index > 0 {
                            push(", ", chrome.muted);
                        }
                        if allowed.contains(name) {
                            push(&format!("{name} (ok)"), chrome.success);
                        } else {
                            push(&format!("{name} (not allowed)"), chrome.danger);
                        }
                    }
                    push("\nallowed ", chrome.muted);
                    push(&allowed.join(", "), chrome.muted);
                    ui.label(job);
                    ui.add_space(4.0);
                }
            });
    };
    text_over_buttons(ui, salt.with("failure-text"), details, |ui| {
        ui.add_space(6.0);
        // Wraps, so in a narrow pane Close goes under the retry button rather than off the edge.
        ui.horizontal_wrapped(|ui| {
            let allow = ui.button("Allow for this session and retry");
            if allow.clicked() {
                action = CardAction::EnableLegacy;
            }
            let close = chrome.add_main_button(ui, "Close");
            if close.clicked() || escaped(ui, Some(pane), &[&allow, &close]) {
                action = CardAction::Close;
            }
            keep_tab_on_answers(ui, &[&allow, &close]);
            // The dead terminal would otherwise keep the keyboard, and Tab with it.
            let idle = ui
                .ctx()
                .memory(|m| m.focused().is_none_or(|f| f == pane.terminal));
            if idle && matches!(action, CardAction::None) {
                close.request_focus();
            }
        });
        ui.label(
            RichText::new(if saved {
                "This turns on Legacy algorithms in this session's saved settings."
            } else {
                "This applies to this connection only."
            })
            .color(chrome.muted)
            .size(12.0),
        );
    });
    action
}

/// Gives the controls of a row a number each. egui names a control by its place in the row, so
/// where controls come and go, the keyboard would pass from one to the next.
#[derive(Default)]
pub(super) struct Slots {
    next: usize,
}

impl Slots {
    /// The next control drawn in `ui` is number `slot`.
    pub(super) fn take(&mut self, ui: &mut Ui, slot: usize) {
        ui.skip_ahead_auto_ids(slot.wrapping_sub(self.next));
        self.next = slot.wrapping_add(1);
    }

    /// The number of a control known by a name.
    pub(super) fn named(name: &str) -> usize {
        egui::Id::unique(name).value() as usize
    }
}

/// A serial port that would not open: what it means, what to try, and the
/// system's own words underneath for searching.
fn serial_open_card(
    ui: &mut Ui,
    open: &crate::serial_ports::OpenFailure,
    system_text: &str,
    enter_tries: bool,
    salt: egui::Id,
    chrome: &Chrome,
) -> CardAction {
    use crate::serial_ports::OpenProblem;
    let mut action = CardAction::None;
    ui.label(RichText::new("Could not open the serial port").size(15.0));
    let text = |ui: &mut Ui| {
        ui.label(open.explain());
        ui.label(RichText::new(system_text).color(chrome.muted).size(12.0));
    };
    text_over_buttons(ui, salt.with("serial-text"), text, |ui| {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let mut slots = Slots::default();
            let mut button = |ui: &mut Ui, slot: usize, text: &str| {
                slots.take(ui, slot);
                ui.button(text).clicked()
            };
            if button(ui, 0, "Try again") {
                action = CardAction::Reconnect;
            }
            if open.problem == OpenProblem::Missing {
                for port in crate::serial_ports::list_ports(ui.ctx())
                    .into_iter()
                    .flatten()
                    .filter(|p| p.name != open.port)
                    .take(3)
                {
                    if button(
                        ui,
                        Slots::named(&port.name),
                        &format!("Use {} instead", port.name),
                    ) {
                        action = CardAction::UseSerialPort(port.name);
                    }
                }
            }
            if button(ui, 1, "Close") {
                action = CardAction::Close;
            }
        });
        if enter_tries {
            ui.label(
                RichText::new("Press Enter to try again")
                    .color(chrome.muted)
                    .size(12.0),
            );
        }
    });
    action
}

/// The narrowest a question card is drawn in its pane.
const MIN_CARD_WIDTH: f32 = 240.0;

impl App {
    /// Questions and failures appear as a card on the pane they belong to.
    pub(super) fn connection_card(
        &mut self,
        ui: &mut Ui,
        id: PaneId,
        rect: Rect,
        multiple: bool,
        chrome: &Chrome,
    ) {
        let Some(entry) = self.panes.get(&id) else {
            return;
        };
        if let Some(says) = entry.pane.slow_key() {
            waiting_bar(ui, rect, says, chrome);
            return;
        }
        let asking = entry.pane.shared.pending.lock().unwrap().is_some();
        let visible = asking || matches!(entry.pane.status(), Status::Closed { .. });
        if !visible {
            return;
        }
        // A plain disconnect leaves what is on the screen to read: a bar along the bottom says so.
        if !asking
            && entry.pane.shared.failure.lock().unwrap().is_none()
            && !entry
                .pane
                .status_reason()
                .is_some_and(|r| crate::serial_ports::OpenFailure::parse(&r).is_some())
        {
            self.disconnected_bar(ui, id, rect, chrome);
            return;
        }
        // A split pane too narrow for a usable card gets the card centred on the window and in
        // front of every pane, so the pane beside it cannot clip it.
        let narrow = multiple && rect.width() - 40.0 < MIN_CARD_WIDTH;
        let (area, wide) = if narrow {
            let screen = ui.ctx().content_rect();
            let wide = (screen.width() - 40.0).clamp(MIN_CARD_WIDTH.min(screen.width()), 560.0);
            let top = rect.top() + 24.0;
            let high = (screen.bottom() - top - 16.0).max(40.0);
            (
                Rect::from_min_size(pos2(screen.center().x - wide / 2.0, top), vec2(wide, high)),
                wide,
            )
        } else {
            let wide = (rect.width() - 40.0).clamp(200.0_f32.min(rect.width() - 20.0), 560.0);
            // A short pane gives up the space around the card so the card has it.
            let (above, below) = if rect.height() < 260.0 {
                (8.0, 8.0)
            } else {
                (24.0, 16.0)
            };
            (
                Rect::from_min_size(
                    pos2(rect.center().x - wide / 2.0, rect.top() + above),
                    vec2(wide, (rect.height() - above - below).max(40.0)),
                ),
                wide,
            )
        };
        let card_rect = area;
        // The settings sheet would cover a question and keep it from being answered, so
        // the question is drawn over the sheet instead, once the sheet is drawn.
        if narrow || asking && self.inspector.is_some() && !self.manager_open {
            self.sheet_prompts.push((id, card_rect));
            return;
        }
        // An id of its own: a strip appearing above the panes adds widgets before this one,
        // and ids counted from them would move the keyboard from one answer to another.
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(card_rect)
                .scope_id(egui::Id::unique("linecon-card").with(id)),
        );
        child.set_max_width(wide);
        self.card_contents(&mut child, id, wide, chrome);
    }

    /// The disconnected state as one row along the bottom of the pane, so no output is hidden
    /// behind it.
    fn disconnected_bar(&mut self, ui: &mut Ui, id: PaneId, rect: Rect, chrome: &Chrome) {
        let Some(entry) = self.panes.get(&id) else {
            return;
        };
        let reason = entry.pane.status_reason();
        // Nothing was ever connected: say so, and say where it tried.
        let never_live = !entry
            .pane
            .shared
            .ever_live
            .load(std::sync::atomic::Ordering::SeqCst);
        let can_edit = never_live && entry.typed.is_some();
        let mut text = if never_live && reason.is_none() {
            // No reason means the user stopped it (a cancelled card or prompt), not that the
            // device failed to answer.
            format!(
                "Session ended before it connected to {}",
                tried_target(&entry.pane.spec.settings)
            )
        } else if never_live {
            format!(
                "Couldn't connect to {}: {}",
                tried_target(&entry.pane.spec.settings),
                reason.as_deref().unwrap_or_default()
            )
        } else {
            format!(
                "Disconnected: {}",
                reason.as_deref().unwrap_or("session ended")
            )
        };
        if let Some(at) = entry.pane.reconnect_at {
            let left = at.saturating_duration_since(std::time::Instant::now());
            text.push_str(&format!(". Reconnecting in {}s", left.as_secs() + 1));
        } else if entry.pane.retry_stopped {
            text.push_str(". Auto reconnect stopped");
        }
        let retrying = entry.pane.reconnect_at.is_some();
        let hint = self.enter_reconnects(id).then_some(if never_live {
            "Press Enter to try again"
        } else {
            "Press Enter to reconnect"
        });
        // The bar sits on the bottom of the pane at the height it took when last laid out. It
        // cannot be laid out upward from the bottom: a wrapped row or a reason of several
        // lines grows downward, and takes the buttons out of the window.
        let width = rect.width() - 18.0;
        let height_id = egui::Id::unique("linecon-disconnected-bar").with(id);
        let before: f32 = ui
            .ctx()
            .data(|d| d.get_temp(height_id))
            .unwrap_or_else(|| ui.spacing().interact_size.y + 8.0);
        let top = (rect.bottom() - before).max(rect.top());
        // Its own id, as for the cards.
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(pos2(rect.left(), top), rect.max))
                .layout(egui::Layout::top_down(Align::Min))
                .scope_id(height_id.with("ui")),
        );
        // A reason of more than one row gets rows of its own above the buttons, and scrolls
        // if it is taller than the pane has room for.
        let font = egui::TextStyle::Body.resolve(ui.style());
        let tall = text.contains('\n')
            || ui
                .painter()
                .layout(text.clone(), font, chrome.text, width)
                .rows
                .len()
                > 1;
        let mut action = CardAction::None;
        let shown = Frame::new()
            .fill(chrome.raised)
            .stroke(Stroke::new(1.0, chrome.border))
            .inner_margin(Margin::symmetric(8, 3))
            .show(&mut child, |ui| {
                ui.set_width(width);
                let label = RichText::new(text).color(chrome.text);
                if tall {
                    egui::ScrollArea::vertical()
                        .id_salt(height_id)
                        .max_height((rect.height() * 0.4).max(ui.spacing().interact_size.y))
                        .show(ui, |ui| ui.add(egui::Label::new(label.clone()).wrap()));
                }
                ui.horizontal_wrapped(|ui| {
                    if !tall {
                        ui.label(label);
                    }
                    let again = if never_live { "Try again" } else { "Reconnect" };
                    if ui.button(again).clicked() {
                        action = CardAction::Reconnect;
                    }
                    if can_edit && ui.button("Edit…").clicked() {
                        action = CardAction::EditTyped;
                    }
                    if retrying && ui.button("Stop retrying").clicked() {
                        action = CardAction::StopRetrying;
                    }
                    if ui.button("Close").clicked() {
                        action = CardAction::Close;
                    }
                    if let Some(hint) = hint {
                        ui.label(RichText::new(hint).color(chrome.muted));
                    }
                });
            });
        let height = shown.response.rect.height();
        if (height - before).abs() > 0.5 {
            ui.ctx().data_mut(|d| d.insert_temp(height_id, height));
            ui.ctx()
                .request_discard("the disconnected bar changed height");
        }
        match action {
            CardAction::Reconnect => {
                if let Some(entry) = self.panes.get_mut(&id) {
                    entry.pane.connect();
                }
            }
            CardAction::StopRetrying => {
                if let Some(entry) = self.panes.get_mut(&id) {
                    entry.pane.stop_retrying();
                }
                // The button goes, and "Close" takes its place in the row. The keyboard goes to
                // the terminal, where Enter reconnects as the bar says.
                ui.memory_mut(|m| {
                    if let Some(held) = m.focused() {
                        m.surrender_focus(held);
                    }
                });
            }
            CardAction::EditTyped => {
                // The attempt is replaced by the corrected one, so the dead tab goes.
                if let Some(typed) = self.panes.get_mut(&id).and_then(|e| e.typed.take()) {
                    self.closing.push(id);
                    self.edit_quick_connect(ui.ctx(), typed);
                }
            }
            CardAction::Close => self.closing.push(id),
            _ => {}
        }
    }

    /// Questions raised while the settings sheet is open, each in a dialog over it, where
    /// the pane would show them.
    pub(super) fn sheet_prompt_cards(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        for (id, card_rect) in std::mem::take(&mut self.sheet_prompts) {
            let area_id = egui::Id::unique("linecon-sheet-prompt").with(id);
            // The question takes the keyboard from the sheet when it first appears, so its
            // own default answer gets it.
            let pass = ctx.cumulative_pass_nr();
            let shown_last = ctx.data(|d| d.get_temp::<u64>(area_id));
            if shown_last != Some(pass.saturating_sub(1)) && shown_last != Some(pass) {
                ctx.memory_mut(|m| {
                    if let Some(held) = m.focused() {
                        m.surrender_focus(held);
                    }
                });
            }
            ctx.data_mut(|d| d.insert_temp(area_id, pass));
            let area = egui::Modal::default_area(area_id)
                .anchor(Align2::LEFT_TOP, card_rect.min.to_vec2())
                .default_width(card_rect.width());
            egui::Modal::new(area_id)
                .area(area)
                .frame(Frame::NONE)
                .backdrop_color(Color32::TRANSPARENT)
                .show(ctx, |ui| {
                    ui.set_max_width(card_rect.width());
                    ui.set_max_height(card_rect.height());
                    self.card_contents(ui, id, card_rect.width(), chrome);
                });
        }
    }

    /// The card itself: the question or failure, and what its answers do.
    fn card_contents(&mut self, ui: &mut Ui, id: PaneId, wide: f32, chrome: &Chrome) {
        // A key passphrase can be saved only with a saved login that names the key file.
        let key_login = self
            .panes
            .get(&id)
            .and_then(|e| e.pane.spec.session_id)
            .and_then(|s| self.config.resolve(s))
            .and_then(|r| r.identity(&self.config).map(|i| !i.key_file.is_empty()))
            .unwrap_or(false);
        let enter_reconnects = self.enter_reconnects(id);
        let held = self.focus_last_frame(ui.ctx());
        let asking_pane = AskingPane {
            terminal: terminal_id(id),
            had_keyboard: held == Some(terminal_id(id))
                || held.is_none() && self.focused_pane() == Some(id),
            covered: self.covered_last_frame(ui.ctx(), ui.layer_id()),
        };
        let Some(entry) = self.panes.get_mut(&id) else {
            return;
        };
        let pending = entry.pane.shared.pending.lock().unwrap().clone();
        let refusal = *entry.pane.shared.refusal.lock().unwrap();
        let status = entry.pane.status();
        let failure = entry.pane.shared.failure.lock().unwrap().clone();

        let mut action = CardAction::None;
        let shadow = ui.visuals().popup_shadow;
        let held_back = match (&pending, &failure) {
            (Some(question), _) => Some(format!("{question:?}")),
            (None, Some(failure)) => Some(failure.reason.clone()),
            (None, None) => None,
        }
        .map(|question| hold_back_answer_keys(ui.ctx(), terminal_id(id), &question));
        Frame::new()
            .fill(chrome.raised)
            .stroke(Stroke::new(1.0, chrome.border))
            .corner_radius(10)
            .inner_margin(Margin::same(16))
            .shadow(shadow)
            .show(ui, |ui| {
                ui.set_width(wide - 34.0);
                match (&pending, &status) {
                    (Some(Pending::Prompt(prompt)), _) => {
                        // A jump host's prompt could be saved as the target's login, so it is not offered.
                        let via_jump_host = entry.pane.spec.settings.get("ProxyHost").is_some();
                        // After a refused saved password the box starts ticked, once, so the
                        // right one replaces it. Unticking it keeps the old one.
                        let offers_login = !via_jump_host
                            && !crate::pane::is_key_passphrase_prompt(prompt)
                            && prompt
                                .fields
                                .iter()
                                .any(|f| is_password_field(f) || is_username_field(f));
                        if refusal != entry.ticked_for {
                            entry.ticked_for = refusal;
                            if offers_login && refusal == Refusal::Saved {
                                entry.remember_login = true;
                            }
                        }
                        let remember = if via_jump_host {
                            None
                        } else if crate::pane::is_key_passphrase_prompt(prompt) {
                            let stale = entry.pane.saved_key_failed();
                            // A new answer is most likely meant to replace the one that failed.
                            if stale && !entry.stale_key_ticked {
                                entry.remember_key = true;
                                entry.stale_key_ticked = true;
                            }
                            (key_login && !entry.quick).then_some(Remember::KeyPassphrase {
                                tick: &mut entry.remember_key,
                                stale,
                            })
                        } else if prompt
                            .fields
                            .iter()
                            .any(|f| is_password_field(f) || is_username_field(f))
                        {
                            Some(Remember::Login(&mut entry.remember_login))
                        } else {
                            None
                        };
                        action = prompt_card(
                            ui,
                            prompt,
                            &mut entry.answers,
                            remember,
                            CardWhy {
                                refusal,
                                via_jump_host,
                            },
                            asking_pane,
                            chrome,
                        );
                    }
                    (Some(Pending::HostKey(key)), _) => {
                        let who = host_key_who(&entry.pane.spec.name, key);
                        let (heading, color) = host_key_heading(key, &who, chrome);
                        // The heading scrolls with the text: a long name wraps it onto
                        // lines a small window needs for the answers.
                        let text = |ui: &mut Ui| {
                            ui.label(RichText::new(heading).color(color).size(15.0));
                            ui.add_space(4.0);
                            host_key_details(
                                ui,
                                key,
                                terminal_id(id).with("linecon-hostkey"),
                                chrome,
                            );
                        };
                        let salt = terminal_id(id).with("linecon-hostkey-text");
                        text_over_buttons(ui, salt, text, |ui| {
                            ui.add_space(8.0);
                            if let Some(verdict) =
                                host_key_buttons(ui, key, Some(asking_pane), chrome)
                            {
                                action = CardAction::HostKey(verdict);
                            }
                        });
                    }
                    (Some(Pending::Cert(decision)), _) => {
                        let who = entry.pane.spec.name.clone();
                        if let Some(trust) = cert_card(ui, decision, &who, asking_pane, chrome) {
                            action = CardAction::Cert { trust };
                        }
                    }
                    (None, Status::Closed { reason }) => {
                        if let Some(failure) = &failure {
                            action = failure_card(
                                ui,
                                failure,
                                &entry.pane.spec.name,
                                entry.pane.spec.session_id.is_some(),
                                asking_pane,
                                chrome,
                            );
                        } else if let Some(open) = reason
                            .as_deref()
                            .and_then(crate::serial_ports::OpenFailure::parse)
                        {
                            action = serial_open_card(
                                ui,
                                &open,
                                reason.as_deref().unwrap_or(""),
                                enter_reconnects,
                                terminal_id(id),
                                chrome,
                            );
                        } else {
                            let text = reason.as_deref().unwrap_or("Session ended");
                            ui.label(RichText::new("Disconnected").size(15.0));
                            ui.label(RichText::new(text).color(chrome.muted));
                            if let Some(at) = entry.pane.reconnect_at {
                                let left = at.saturating_duration_since(std::time::Instant::now());
                                ui.label(
                                    RichText::new(format!(
                                        "Reconnecting in {}s",
                                        left.as_secs() + 1
                                    ))
                                    .color(chrome.muted),
                                );
                            }
                            if entry.pane.retry_stopped {
                                ui.label(
                                    RichText::new(
                                        "Auto reconnect stopped for this tab. Reconnect to start again.",
                                    )
                                    .color(chrome.muted),
                                );
                            }
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Reconnect").clicked() {
                                    action = CardAction::Reconnect;
                                }
                                if entry.pane.reconnect_at.is_some()
                                    && ui.button("Stop retrying").clicked()
                                {
                                    action = CardAction::StopRetrying;
                                }
                                if ui.button("Close").clicked() {
                                    action = CardAction::Close;
                                }
                            });
                        }
                    }
                    _ => {}
                }
            });

        drop(held_back);

        let session_id = entry.pane.spec.session_id;
        match action {
            CardAction::None => {}
            CardAction::Answer => {
                if entry.remember_login {
                    if let Some(Pending::Prompt(prompt)) = &pending {
                        let login = entry
                            .pending_login
                            .get_or_insert_with(PendingLogin::default);
                        for (field, answer) in prompt.fields.iter().zip(&entry.answers) {
                            if is_password_field(field) {
                                login.password = Some(Zeroizing::new(answer.clone()));
                            } else if is_username_field(field) {
                                login.username = Some(answer.clone());
                            }
                        }
                    }
                } else {
                    entry.pending_login = None;
                }
                let key_prompt = matches!(&pending, Some(Pending::Prompt(p))
                    if crate::pane::is_key_passphrase_prompt(p));
                if key_prompt {
                    entry.pending_key_passphrase = (entry.remember_key && key_login).then(|| {
                        Zeroizing::new(entry.answers.first().cloned().unwrap_or_default())
                    });
                }
                let answers: Vec<&str> = entry.answers.iter().map(String::as_str).collect();
                entry.pane.answer_prompt(&answers);
                entry.ticked_for = Refusal::None;
                // Secrets do not linger in UI state.
                entry.answers.clear();
            }
            CardAction::Cancel => {
                entry.pane.cancel_prompt();
                entry.ticked_for = Refusal::None;
                entry.answers.clear();
            }
            CardAction::HostKey(verdict) => entry.pane.answer_hostkey(verdict),
            CardAction::Cert { trust: true } => entry.pane.trust_certificate(),
            CardAction::Cert { trust: false } => entry.pane.refuse_certificate(),
            CardAction::Reconnect => entry.pane.connect(),
            CardAction::StopRetrying => entry.pane.stop_retrying(),
            // Only the bar offers it.
            CardAction::EditTyped => {}
            CardAction::UseSerialPort(port) => {
                // This connection only: the saved session keeps its device.
                entry.pane.spec.settings.set("SerialLine", port);
                entry.pane.connect();
            }
            // Not now: this runs while the layout is being drawn.
            CardAction::Close => self.closing.push(id),
            CardAction::EnableLegacy => {
                if let Some(session) = session_id {
                    if let Some(o) = self.config.overrides_mut(session) {
                        o.legacy_algorithms = Some(true);
                    }
                    self.dirty = true;
                }
                let new_policy = linecon_engine::algorithms::AlgorithmPolicy {
                    legacy: true,
                    ..entry_policy(self.panes.get(&id))
                };
                if let Some(entry) = self.panes.get_mut(&id) {
                    entry.pane.spec.settings.algorithms(&new_policy);
                    entry.pane.spec.policy = new_policy;
                    entry.pane.spec.accept_weak = true;
                    entry.pane.connect();
                }
            }
        }
    }
}

/// Where a connection that never came up was trying to go, such as `admin@10.20.0.9 port 22`
/// or `/dev/ttyUSB0`.
fn tried_target(settings: &linecon_engine::settings::Settings) -> String {
    let protocol = settings.get("Protocol").unwrap_or("ssh");
    if protocol == "serial" {
        return settings.get("SerialLine").unwrap_or_default().to_string();
    }
    let host = settings.get("HostName").unwrap_or_default();
    let mut text = String::new();
    if protocol == "ssh" {
        if let Some(user) = settings.get("UserName").filter(|u| !u.is_empty()) {
            text.push_str(user);
            text.push('@');
        }
    }
    text.push_str(host);
    if let Some(port) = settings.get("PortNumber").filter(|p| !p.is_empty()) {
        text.push_str(&format!(" port {port}"));
    }
    text
}
