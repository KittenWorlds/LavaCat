//! Translate trusted winit events to UI Events data. The page returns a key
//! serial and the result of cancelable dispatch, never a browser command.
use super::*;
use winit::{event::KeyEvent, keyboard::PhysicalKey};

impl BrowserApp {
    pub(super) fn pointer(&self) -> Pointer {
        Pointer {
            client: [self.cursor.0, self.cursor.1 - BAR_HEIGHT],
            scroll_y: self.tab.scroll,
            modifiers: self.modifiers,
        }
    }

    pub(super) fn cancel_gesture(&mut self) {
        self.container_drag = None;
        self.scrollbar.on_release();
        if std::mem::take(&mut self.pressed) {
            self.tasks.push(Input::CancelPointer);
        }
    }

    pub(super) fn modal_input(&mut self, event: WindowEvent) {
        let cancel = match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                event.state == ElementState::Pressed
                    && event.logical_key == Key::Named(NamedKey::Escape)
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let [w, h] = self.viewport();
                self.credentials
                    .prompt()
                    .is_some_and(|p| p.cancel_hit(w, h + BAR_HEIGHT, self.cursor))
            }
            _ => false,
        };
        if cancel {
            self.credentials.cancel();
            self.update_cursor_icon();
            self.repaint();
        }
    }

    fn command(&self) -> bool {
        self.modifiers.ctrl || (cfg!(target_os = "macos") && self.modifiers.meta)
    }

    // Browser process controls cannot be vetoed by a hung page.
    fn browser_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) -> bool {
        let down = event.state == ElementState::Pressed && !event.repeat;
        let action = match &event.logical_key {
            Key::Named(NamedKey::F6) => Action::Cycle,
            Key::Named(NamedKey::F7) => Action::Profile(match self.metrics.mode {
                Mode::Interactive => Mode::Economy,
                Mode::Economy => Mode::Interactive,
            }),
            Key::Named(NamedKey::F8) => Action::Upgrade,
            Key::Named(NamedKey::F12) => {
                if down {
                    self.panel = !self.panel;
                    if self.frame.is_some() {
                        self.failure = None;
                    }
                    self.repaint();
                }
                return true;
            }
            Key::Named(NamedKey::Tab) if self.command() => {
                if down {
                    self.activate(false, false);
                }
                return true;
            }
            Key::Character(c) if self.command() && c.eq_ignore_ascii_case("t") => {
                if down {
                    self.activate(true, false);
                }
                return true;
            }
            Key::Character(c) if self.command() && c.eq_ignore_ascii_case("w") => {
                if down {
                    if self.inactive.is_empty() {
                        event_loop.exit()
                    } else {
                        self.activate(false, true);
                    }
                }
                return true;
            }
            _ => return false,
        };
        if down && self.frame.is_some() && self.pending.is_none() {
            self.pending = Some(action);
        }
        true
    }

    pub(super) fn key(&mut self, event_loop: &ActiveEventLoop, event: KeyEvent) {
        if self.browser_key(event_loop, &event) {
            return;
        }
        let down = event.state == ElementState::Pressed;
        let key = ui_key(&event.logical_key);
        let mods = ui::Modifiers {
            alt: self.modifiers.alt,
            shift: self.modifiers.shift,
            ctrl: self.command(),
        };
        let shortcut = key.and_then(|k| ui::shortcut(k, mods));
        if self.bar.is_focused() || self.frame.is_none() {
            if !down {
                return;
            }
            if let Some(shortcut) = shortcut {
                self.apply_shortcut(shortcut, None);
                return;
            }
            if let Some(direction) = key.and_then(caret_direction) {
                let _ = self.bar.handle(UiEvent::MoveCaret {
                    direction,
                    extend: mods.shift,
                });
            }
            if let Some(text) = &event.text {
                for character in text.chars() {
                    let _ = self.bar.handle(UiEvent::Character(character));
                }
            }
            match event.logical_key {
                Key::Named(NamedKey::Backspace) => {
                    let _ = self.bar.handle(UiEvent::Backspace);
                }
                Key::Named(NamedKey::Delete) => {
                    let _ = self.bar.handle(UiEvent::Delete);
                }
                Key::Named(NamedKey::Enter) => {
                    let action = self.bar.handle(UiEvent::Submit);
                    if let Some(url) = action.navigate {
                        self.bar.blur();
                        self.navigate(&url);
                    }
                }
                _ => {}
            }
            if let Some(window) = &self.window {
                window.request_redraw();
            }
            return;
        }
        let default = if down {
            shortcut
                .map(DefaultAction::Shortcut)
                .or_else(|| self.scroll_default(&event.logical_key))
        } else {
            None
        };
        let action = match default {
            Some(DefaultAction::Shortcut(ui::Shortcut::Copy)) => KeyAction::Copy,
            Some(DefaultAction::Shortcut(ui::Shortcut::SelectAll)) => KeyAction::SelectAll,
            _ => KeyAction::None,
        };
        let (key, fallback) = match &event.logical_key {
            Key::Character(c) => (
                c.to_string(),
                key.map(dom_key_names).map(|n| n.1).unwrap_or_default(),
            ),
            Key::Named(n) => (
                n.to_text()
                    .filter(|s| *s == " ")
                    .map_or_else(|| format!("{n:?}"), str::to_owned),
                format!("{n:?}"),
            ),
            Key::Dead(_) => ("Dead".into(), String::new()),
            _ => ("Unidentified".into(), String::new()),
        };
        let code = match event.physical_key {
            PhysicalKey::Code(c) => format!("{c:?}"),
            _ => fallback,
        };
        self.tasks.key(
            KeyInput {
                serial: 0,
                key,
                code,
                down,
                repeat: event.repeat,
                modifiers: self.modifiers,
                action,
            },
            default,
        );
    }

    fn scroll_default(&self, key: &Key) -> Option<DefaultAction> {
        let g = self.geometry()?;
        let step = g.page_step() * 0.9;
        Some(DefaultAction::Scroll(match key {
            Key::Named(NamedKey::PageDown) => step,
            Key::Named(NamedKey::PageUp) => -step,
            Key::Named(NamedKey::ArrowDown) => WHEEL_LINE_PX,
            Key::Named(NamedKey::ArrowUp) => -WHEEL_LINE_PX,
            Key::Named(NamedKey::Home) => -self.tab.scroll,
            Key::Named(NamedKey::End) => g.max_scroll() - self.tab.scroll,
            _ => return None,
        }))
    }

    pub(super) fn apply_shortcut(&mut self, shortcut: ui::Shortcut, text: Option<String>) {
        match shortcut {
            ui::Shortcut::Back => self.go_back(),
            ui::Shortcut::Forward => self.go_forward(),
            ui::Shortcut::Reload => self.reload(),
            ui::Shortcut::FocusAddressBar => {
                let _ = self.bar.handle(UiEvent::FocusAndSelect);
            }
            ui::Shortcut::SelectAll => {
                if self.bar.is_focused() {
                    let _ = self.bar.handle(UiEvent::SelectAll);
                }
            }
            ui::Shortcut::Copy => {
                if let Some(text) = text
                    && !self.bar.is_focused()
                    && !text.is_empty()
                    && text.len() <= 1024 * 1024
                    && let Err(error) = crate::selection::write_clipboard(&text)
                {
                    eprintln!("clipboard write failed: {error}");
                }
            }
            ui::Shortcut::Escape => {
                self.bar.blur();
                self.bar.set_url(self.tab.history.current());
            }
        }
        self.repaint();
    }
}
/// winit 逻辑键 → UI 抽象键（仅本层关心的键）。
fn ui_key(key: &Key) -> Option<ui::Key> {
    match key {
        Key::Named(NamedKey::ArrowLeft) => Some(ui::Key::Left),
        Key::Named(NamedKey::ArrowRight) => Some(ui::Key::Right),
        Key::Named(NamedKey::Home) => Some(ui::Key::Home),
        Key::Named(NamedKey::End) => Some(ui::Key::End),
        Key::Named(NamedKey::F5) => Some(ui::Key::F5),
        Key::Named(NamedKey::Escape) => Some(ui::Key::Escape),
        Key::Character(text) => text.chars().next().map(ui::Key::Character),
        _ => None,
    }
}

/// UI 抽象键 → 光标移动方向（非方向键返回 `None`）。
fn caret_direction(key: ui::Key) -> Option<CaretDirection> {
    match key {
        ui::Key::Left => Some(CaretDirection::Left),
        ui::Key::Right => Some(CaretDirection::Right),
        ui::Key::Home => Some(CaretDirection::Home),
        ui::Key::End => Some(CaretDirection::End),
        _ => None,
    }
}

/// Fallback for platforms without physical key information.
pub(super) fn dom_key_names(key: ui::Key) -> (String, String) {
    match key {
        ui::Key::Character(character) => {
            let key = character.to_string();
            let code = format!("Key{}", character.to_ascii_uppercase());
            (key, code)
        }
        ui::Key::Left => ("ArrowLeft".to_owned(), "ArrowLeft".to_owned()),
        ui::Key::Right => ("ArrowRight".to_owned(), "ArrowRight".to_owned()),
        ui::Key::Home => ("Home".to_owned(), "Home".to_owned()),
        ui::Key::End => ("End".to_owned(), "End".to_owned()),
        ui::Key::F5 => ("F5".to_owned(), "F5".to_owned()),
        ui::Key::Escape => ("Escape".to_owned(), "Escape".to_owned()),
    }
}

#[cfg(test)]
#[path = "native_events.rs"]
mod native_events;
