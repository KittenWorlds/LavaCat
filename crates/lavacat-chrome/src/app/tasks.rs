//! HTML §8 task scheduling at the browser end of the page IPC channel.
//! Allow one outstanding transaction. Clock wakes must not spin while the
//! worker is busy. Device completions keep their order across input bursts.

use crate::ui::Shortcut;
use lavacat_jsrunner::{Input, KeyInput, PointerPhase};
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum DefaultAction {
    Shortcut(Shortcut),
    Scroll(f32),
}

#[derive(Default)]
pub(super) struct Tasks {
    queue: VecDeque<Input>,
    serial: u64,
    queued: HashMap<u64, DefaultAction>,
    sent: HashMap<u64, DefaultAction>,
}

impl Tasks {
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn clear(&mut self) {
        self.queued.clear();
        self.sent.clear();
        self.queue.clear();
    }

    pub fn rebind(&mut self) {
        self.sent.clear();
        self.queue
            .retain(|input| !matches!(input, Input::Complete(_) | Input::Media(_)));
    }

    pub fn key(&mut self, mut input: KeyInput, default: Option<DefaultAction>) {
        if self.queue.len() >= 1024 {
            return;
        }
        self.serial = self.serial.wrapping_add(1);
        input.serial = self.serial;
        if let Some(action) = default {
            self.queued.insert(input.serial, action);
        }
        self.queue.push_back(Input::Key(input));
    }

    pub fn push(&mut self, input: Input) {
        // Only replace adjacent samples. Never move a resize or a pointer
        // across a key, click, host completion or media event.
        if let Some(last) = self.queue.back_mut() {
            let replace = match (&*last, &input) {
                (Input::Pointer(PointerPhase::Move, _), Input::Pointer(PointerPhase::Move, _))
                | (Input::Resize(_), Input::Resize(_)) => true,
                (Input::ScrollContainer(a, _), Input::ScrollContainer(b, _)) => a == b,
                _ => false,
            };
            if replace {
                *last = input;
                return;
            }
        }
        // Drop excess untrusted event volume while the runner is stalled.
        // A release/cancel and a device reply must still reach their consumer.
        if self.queue.len() >= 1024
            && matches!(
                input,
                Input::Pointer(PointerPhase::Move | PointerPhase::Down, _)
                    | Input::Wheel { .. }
                    | Input::ScrollContainer(..)
            )
        {
            return;
        }
        self.queue.push_back(input);
    }

    pub fn batch(&mut self) -> Vec<Input> {
        self.sent.clear();
        let inputs: Vec<_> = self.queue.drain(..self.queue.len().min(256)).collect();
        for input in &inputs {
            if let Input::Key(k) = input
                && let Some(action) = self.queued.remove(&k.serial)
            {
                self.sent.insert(k.serial, action);
            }
        }
        inputs
    }

    pub fn default_action(&mut self, serial: u64, allowed: bool) -> Option<DefaultAction> {
        self.sent.remove(&serial).filter(|_| allowed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lavacat_jsrunner::{KeyAction, Pointer};
    fn copy() -> KeyInput {
        KeyInput {
            serial: 0,
            key: "c".into(),
            code: "KeyC".into(),
            down: true,
            repeat: false,
            modifiers: Default::default(),
            action: KeyAction::Copy,
        }
    }
    #[test]
    fn clipboard_only_on_one_uncanceled_sent_key_in_the_same_document() {
        let mut q = Tasks::default();
        let copy_action = Some(DefaultAction::Shortcut(Shortcut::Copy));
        for _ in 0..3 {
            q.key(copy(), copy_action);
        }
        assert_eq!(q.default_action(1, true), None);
        assert_eq!(q.batch().len(), 3);
        assert_eq!(q.default_action(2, false), None);
        assert_eq!(q.default_action(2, true), None);
        assert_eq!(q.default_action(1, true), copy_action);
        assert_eq!(q.default_action(1, true), None);
        q.clear();
        assert_eq!(q.default_action(3, true), None);
    }
    #[test]
    fn coalescing_and_realm_changes_preserve_input_order_but_forget_old_promises() {
        let mut q = Tasks::default();
        for i in 0..300 {
            q.push(Input::Pointer(
                PointerPhase::Move,
                Pointer {
                    scroll_y: i as f32,
                    ..Default::default()
                },
            ));
        }
        q.push(Input::Complete(lavacat_dom::HostCompletion {
            id: 1,
            result: Ok("null".into()),
        }));
        q.push(Input::Resize([120., 150.]));
        q.push(Input::Resize([180., 160.]));
        q.key(copy(), Some(DefaultAction::Shortcut(Shortcut::Copy)));
        q.rebind();
        assert!(matches!(
            q.batch().as_slice(),
            [
                Input::Pointer(PointerPhase::Move, Pointer { scroll_y: 299., .. }),
                Input::Resize([180., 160.]),
                Input::Key(_)
            ]
        ));
        assert_eq!(
            q.default_action(1, true),
            Some(DefaultAction::Shortcut(Shortcut::Copy))
        );
        assert!(q.is_empty());
    }
    #[test]
    fn batches_respect_the_wire_limit() {
        let mut q = Tasks::default();
        for _ in 0..300 {
            q.key(copy(), None);
        }
        assert_eq!(q.batch().len(), 256);
        assert_eq!(q.batch().len(), 44);
    }
}
