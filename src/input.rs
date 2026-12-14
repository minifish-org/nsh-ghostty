//! NSH owns native text editing. Only committed text crosses the boundary.
//! Physical controls and mode-dependent key sequences go through Ghostty.
use crate::{Session, Widget};
use ghostty_vt::{
    error::Result,
    focus,
    key::{self, Action, Key, KittyKeyFlags, Mods},
    terminal::Mode,
};
use nsh_core::{
    element::{Composition, PasteEvent, input},
    keymap::{Keystroke, Modifiers, When},
    prelude::*,
};

pub fn modifiers(m: Modifiers) -> Mods {
    let mut bits = Mods::empty();
    bits.set(Mods::CTRL, m.ctrl);
    bits.set(Mods::ALT, m.alt);
    bits.set(Mods::SHIFT, m.shift);
    bits.set(Mods::SUPER, m.cmd);
    bits
}

fn physical(code: &str) -> Key {
    use Key::*;
    const LETTERS: [Key; 26] = [
        A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
    ];
    const DIGITS: [Key; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    const FUNCTIONS: [Key; 24] = [
        F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19, F20,
        F21, F22, F23, F24,
    ];
    match code {
        "Enter" => Enter,
        "NumpadEnter" => NumpadEnter,
        "Escape" => Escape,
        "Tab" => Tab,
        "Backspace" => Backspace,
        "Delete" => Delete,
        "Insert" => Insert,
        "ArrowLeft" => ArrowLeft,
        "ArrowRight" => ArrowRight,
        "ArrowUp" => ArrowUp,
        "ArrowDown" => ArrowDown,
        "Home" => Home,
        "End" => End,
        "PageUp" => PageUp,
        "PageDown" => PageDown,
        "ControlLeft" => ControlLeft,
        "ControlRight" => ControlRight,
        "ShiftLeft" => ShiftLeft,
        "ShiftRight" => ShiftRight,
        "AltLeft" => AltLeft,
        "AltRight" => AltRight,
        "Space" | " " => Space,
        "Backslash" | "\\" => Backslash,
        "BracketLeft" | "[" => BracketLeft,
        "BracketRight" | "]" => BracketRight,
        "Slash" | "/" => Slash,
        "Minus" | "-" => Minus,
        "Equal" | "=" => Equal,
        "Period" | "." => Period,
        "Comma" | "," => Comma,
        "Quote" | "'" => Quote,
        "Semicolon" | ";" => Semicolon,
        "Backquote" | "`" => Backquote,
        code if code.starts_with('F') && code.len() > 1 => code[1..]
            .parse::<usize>()
            .ok()
            .and_then(|n| FUNCTIONS.get(n.checked_sub(1)?))
            .copied()
            .unwrap_or(Unidentified),
        _ => match code
            .trim_start_matches("Key")
            .trim_start_matches("Digit")
            .as_bytes()
        {
            [b] if b.is_ascii_alphabetic() => LETTERS[(b.to_ascii_lowercase() - b'a') as usize],
            [b] if b.is_ascii_digit() => DIGITS[(b - b'0') as usize],
            _ => Unidentified,
        },
    }
}

impl Session {
    pub fn encode(
        &mut self,
        key: &str,
        code: &str,
        mods: Modifiers,
        action: Action,
        option_as_alt: bool,
    ) -> Result<Vec<u8>> {
        // Legacy shells understand Emacs word motion. An application that
        // negotiated the Kitty keyboard protocol gets its actual arrow key.
        let (key, code) = if option_as_alt
            && mods.alt
            && !mods.ctrl
            && !mods.shift
            && self.vt.kitty_keyboard_flags()? == KittyKeyFlags::DISABLED
        {
            match code {
                "ArrowLeft" => ("b", "KeyB"),
                "ArrowRight" => ("f", "KeyF"),
                _ => (key, code),
            }
        } else {
            (key, code)
        };
        let mut event = key::Event::new()?;
        let name = if code.is_empty() { key } else { code };
        let physical = physical(name);
        event
            .set_action(action)
            .set_key(physical)
            .set_mods(modifiers(mods));
        let base = name
            .strip_prefix("Key")
            .or_else(|| name.strip_prefix("Digit"))
            .unwrap_or(key);
        if base.chars().count() == 1
            && let Some(c) = base.chars().next()
        {
            event.set_unshifted_codepoint(c.to_ascii_lowercase());
        }
        if key.chars().count() == 1
            && !key.starts_with(char::is_control)
            && action != Action::Release
        {
            event.set_utf8(Some(key));
            if mods.shift {
                event.set_consumed_mods(Mods::SHIFT);
            }
        }
        let mut out = Vec::new();
        self.keys
            .set_options_from_terminal(&self.vt)
            .set_macos_option_as_alt(if cfg!(target_vendor = "apple") && !option_as_alt {
                key::OptionAsAlt::False
            } else {
                key::OptionAsAlt::True
            })
            .encode_to_vec(&event, &mut out)?;
        Ok(out)
    }
}

// NSH reports the input's entire value. A marked edit can be revised or
// cancelled several times before it commits; never send provisional text.
#[derive(Default)]
pub(crate) struct TextEdit {
    sent: String,
    marked: Option<String>,
}

impl TextEdit {
    // Keep only a small editing context. NSH can skip an update if it
    // receives a newer native edit before applying the controlled value.
    // Keep diffing against the last observed value until the reset lands.
    const LIMIT: usize = 256;

    fn needs_reset(&self) -> bool {
        self.sent.len() >= Self::LIMIT
    }

    pub fn change(&mut self, value: &str, composing: bool) -> Vec<u8> {
        if composing {
            self.marked = Some(value.to_owned());
            return Vec::new();
        }
        let prefix = if value.starts_with(&self.sent) {
            self.sent.len()
        } else if self.needs_reset() && value.len() < Self::LIMIT / 2 {
            0
        } else {
            value
                .chars()
                .zip(self.sent.chars())
                .take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8())
                .sum()
        };
        let mut chunk = &value[prefix..];
        // UIKit may replace the preceding space with a period on double-space.
        if cfg!(target_os = "ios") && self.sent[prefix..] == " "[..] && chunk == ". " {
            chunk = " ";
        }
        let bytes = chunk.as_bytes().to_vec();
        value.clone_into(&mut self.sent);
        bytes
    }

    pub fn commit(&mut self) -> Vec<u8> {
        self.marked
            .take()
            .map(|s| self.change(&s, false))
            .unwrap_or_default()
    }
}

impl Widget {
    pub fn key(self, key: &str, code: &str, mods: Modifiers, action: Action) {
        if self.composition.get_untracked().is_some() {
            return;
        }
        let option = self.option_as_alt.get_untracked();
        if let Some(bytes) = self.run(|s| s.encode(key, code, mods, action, option)) {
            self.typed(bytes);
        }
    }

    pub fn paste(self, text: String) {
        if let Some(bytes) = self.run(|s| s.paste(text)) {
            self.typed(bytes);
        }
    }

    pub fn hardware(self, event: &KeyEvent, release: bool) {
        let m = event.modifiers;
        let name = event.key.as_str();
        if m.cmd || m.alt_graph || matches!(name, "Dead" | "Compose" | "Process" | "Unidentified") {
            return;
        }
        let flags = self
            .run(|s| s.vt.kitty_keyboard_flags())
            .unwrap_or(KittyKeyFlags::DISABLED);
        if release && !flags.contains(KittyKeyFlags::REPORT_EVENTS) {
            return;
        }
        let printable = name.chars().count() == 1;
        if !release
            && printable
            && !m.ctrl
            && (!m.alt || cfg!(target_vendor = "apple"))
            && (!flags.contains(KittyKeyFlags::REPORT_ALL) || !event.default_prevented)
        {
            return;
        }
        if !printable
            && physical(&event.code) == Key::Unidentified
            && physical(name) == Key::Unidentified
        {
            return;
        }
        let action = if release {
            Action::Release
        } else if event.repeat {
            Action::Repeat
        } else {
            Action::Press
        };
        self.key(name, &event.code, m, action);
    }

    fn focus_change(self, focused: bool) {
        if self.focused.get_untracked() == focused {
            return;
        }
        self.focused.set(focused);
        self.cx
            .emit(crate::GhosttyTerminalEvent::FocusChanged(focused));
        if !self.external_reports && self.run(|s| s.vt.mode(Mode::FOCUS_EVENT)) == Some(true) {
            let report = if focused {
                focus::Event::Gained
            } else {
                focus::Event::Lost
            };
            let mut buf = [0; 8];
            if let Ok(n) = report.encode(&mut buf) {
                self.input(buf[..n].to_vec());
            }
        }
    }

    // Native fields consume these keys before an ancestor's key listener.
    // Scope the shortcuts to focus and leave IME candidate navigation alone.
    fn bind_keys(self) {
        effect(move || {
            if !self.focused.get() || self.composition.get().is_some() {
                return;
            }
            let opts = KeyOptions {
                when: When::Always,
                for_focus: true,
                repeat: true,
                ..Default::default()
            };
            let bind = |stroke: &str, logical: &str| {
                let Ok(parsed) = Keystroke::parse_with(stroke, apple_keys()) else {
                    return;
                };
                if parsed.reserved(os()).is_some() {
                    return;
                }
                let name = logical.to_owned();
                on_key_with(stroke, opts, move |_| {
                    self.key(&name, &name, parsed.modifiers, Action::Press)
                });
            };
            for key in [
                "Enter",
                "Tab",
                "Escape",
                "Backspace",
                "Delete",
                "Insert",
                "ArrowUp",
                "ArrowDown",
                "ArrowLeft",
                "ArrowRight",
                "Home",
                "End",
                "PageUp",
                "PageDown",
            ] {
                for prefix in ["", "shift+", "ctrl+", "alt+", "ctrl+shift+", "alt+shift+"] {
                    bind(&format!("{prefix}{key}"), key);
                }
            }
            for n in 1..=24 {
                let key = format!("F{n}");
                bind(&key, &key);
            }
            for c in "abcdefghijklmnopqrstuvwxyz0123456789[]\\-=/".chars() {
                bind(&format!("ctrl+{c}"), &c.to_string());
                if !apple_keys() || self.option_as_alt.get() {
                    bind(&format!("alt+{c}"), &c.to_string());
                    if c.is_ascii_alphabetic() && apple_keys() {
                        bind(
                            &format!("alt+shift+{c}"),
                            &c.to_ascii_uppercase().to_string(),
                        );
                    }
                }
            }
            bind("ctrl+space", " ");
            if cfg!(target_os = "macos") {
                bind("space", " ");
            }
            if apple_keys() {
                for (shortcut, key) in [
                    ("cmd+left", "a"),
                    ("cmd+right", "e"),
                    ("cmd+backspace", "u"),
                ] {
                    on_key_with(shortcut, opts, move |_| {
                        self.key(
                            key,
                            key,
                            Modifiers {
                                ctrl: true,
                                ..Default::default()
                            },
                            Action::Press,
                        )
                    });
                }
            }
        });
    }
}

pub fn sink(widget: Widget) -> impl IntoElement {
    widget.bind_keys();
    let edit = stored(TextEdit::default());
    let value = signal(String::new());
    let pending = stored(false);
    let committed = move |bytes| {
        let (text, clear) = edit.with(|e| {
            let clear = e.needs_reset() || (cfg!(target_os = "macos") && !e.sent.is_empty());
            (e.sent.clone(), clear)
        });
        value.set(text);
        if clear && !pending.replace(true) {
            // Give NSH a frame to acknowledge native text before clearing it.
            // A newer edit will retry if the platform ignores a stale reset.
            set_timeout(std::time::Duration::from_millis(32), move || {
                pending.replace(false);
                if widget.composition.get_untracked().is_none() {
                    value.set(String::new());
                }
            });
        }
        widget.typed(bytes);
    };
    let at = computed(move || {
        widget.revision.get();
        widget
            .run(|s| s.screen.read(&s.vt, |f| f.cursor.viewport))
            .flatten()
    });
    let field = input()
        .element_ref(&widget.sink)
        .absolute()
        .left(move || {
            px(at
                .get()
                .map_or(0., |p| p.x as f32 * widget.metrics.get().width))
        })
        .top(move || {
            px(at
                .get()
                .map_or(0., |p| p.y as f32 * widget.metrics.get().height))
        })
        .w(px(1.))
        .h(move || px(widget.metrics.get().height))
        .p_0()
        .border(px(0.))
        .pointer_events(PointerEvents::None)
        .bg(AdaptiveColor::TRANSPARENT)
        .text_color(AdaptiveColor::TRANSPARENT)
        .opacity(0.02)
        .caret(false)
        .label("Terminal input")
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .paste_behavior(PasteBehavior::Report)
        .value(value)
        .on_focus(move || widget.focus_change(true))
        .on_blur(move || widget.focus_change(false))
        .on_change(move |value: &str| {
            let composing = widget.composition.get_untracked().is_some();
            let bytes = edit.with(|e| e.change(value, composing));
            if !composing {
                committed(bytes);
            }
        })
        .on_composition_change(move |c: &Composition| {
            widget.composition.set(c.composing.then(|| c.text.clone()));
            if !c.composing {
                committed(edit.with(TextEdit::commit));
            }
        })
        .on_paste(move |e: &PasteEvent| widget.paste(e.text.clone()));
    // AppKit input methods use the field's previous text to decide whether
    // to insert spaces. Discard committed context, but only reset the diff
    // after the editor actually moved its caret back to the empty start.
    #[cfg(target_os = "macos")]
    let field = field.on_selection_change(move |caret: &nsh_core::element::Selection| {
        if caret.start == 0
            && caret.end == 0
            && value.with_untracked(String::is_empty)
            && widget.composition.get_untracked().is_none()
        {
            edit.with(|e| e.sent.clear());
        }
    });
    #[cfg(target_os = "ios")]
    let field = field
        .on_key_press(move |key: &str| {
            if key == "Backspace" {
                widget.key(key, key, Modifiers::default(), Action::Press);
            }
        })
        .submit_behavior(nsh_core::element::SubmitBehavior::Submit)
        .on_submit(move |_: &str| widget.key("Enter", "Enter", Modifiers::default(), Action::Press))
        .on(
            nsh_core::element::EventKind::EditAction,
            move |p: &nsh_core::element::EventPayload| widget.edit_action(p),
        );
    field
}

#[cfg(test)]
mod tests {
    use super::TextEdit;

    #[test]
    fn field_reset_accepts_both_late_and_fresh_changes() {
        let mut edit = TextEdit::default();
        let fragment = "ab".repeat(TextEdit::LIMIT / 2);
        assert_eq!(edit.change(&fragment, false), fragment.as_bytes());
        assert!(edit.needs_reset());
        assert_eq!(edit.change(&format!("{fragment}x"), false), b"x");
        assert!(edit.needs_reset());
        assert_eq!(edit.change("ab", false), b"ab");
        assert!(!edit.needs_reset());
    }
}
