//! Bind browser actions to the one request in flight. The service controls
//! DOM cancellation, but cannot invent a native shortcut or user activation
//! in a timer, navigation or recovery reply.
use crate::{Input, KeyAction, MAX_COPY_BYTES, PageEffects, PointerPhase, protocol::Request};

#[derive(Default)]
pub(super) struct Grant {
    keys: Vec<(u64, bool)>,
    activation: bool,
    link: bool,
    wheel: bool,
    initial: bool,
    pub(super) pressed: bool,
}

impl Grant {
    pub(super) fn for_request(request: &Request, pressed: bool) -> Self {
        let mut grant = Self::default();
        let Request::Turn(inputs) = request else {
            grant.initial = matches!(
                request,
                Request::Open { .. } | Request::RestorePage { .. } | Request::Promote(_)
            );
            return grant;
        };
        grant.pressed = pressed;
        for input in inputs {
            match input {
                Input::Key(key) => {
                    grant.keys.push((
                        key.serial,
                        key.down && matches!(key.action, KeyAction::Copy),
                    ));
                    grant.activation |= key.activates();
                }
                Input::Pointer(PointerPhase::Down, _) => {
                    grant.pressed = true;
                    grant.activation = true;
                }
                Input::Pointer(PointerPhase::Up, _) => {
                    grant.activation |= grant.pressed;
                    grant.link |= grant.pressed;
                    grant.pressed = false;
                }
                Input::CancelPointer => grant.pressed = false,
                Input::Wheel { .. } => grant.wheel = true,
                _ => {}
            }
        }
        grant
    }

    pub(super) fn allows(&self, effects: &PageEffects) -> bool {
        if effects.keys.len() != self.keys.len()
            || (effects.navigate.is_some() && !self.link)
            || (effects.favicon.is_some() && !self.initial)
            || !effects.scroll_by.is_finite()
            || (effects.scroll_by != 0. && !self.wheel)
        {
            return false;
        }
        for ((serial, allowed, copied), (sent, copy)) in effects.keys.iter().zip(&self.keys) {
            if serial != sent
                || copied.as_ref().is_some_and(|text| {
                    !allowed || !copy || text.is_empty() || text.len() > MAX_COPY_BYTES
                })
            {
                return false;
            }
        }

        // Mirror the DOM request queue's nonzero IDs, per-message budget
        // and maximum outstanding count before dispatching to device brokers.
        if effects.requests.len() > 64
            || effects.requests.iter().enumerate().any(|(i, request)| {
                request.id == 0
                    || request.payload.len() > 128 * 1024
                    || (request.user_activation && !self.activation)
                    || effects.requests[..i]
                        .iter()
                        .any(|other| other.id == request.id)
            })
        {
            return false;
        }

        // HTML §4.8.11. The browser must enforce the descriptor limits
        // independently of the page's source selection.
        effects.media.as_ref().is_none_or(|media| {
            media.len() <= 64
                && media.iter().enumerate().all(|(i, element)| {
                    element.node < effects.node_count
                        && media[..i].iter().all(|other| other.node != element.node)
                        && (element.specified || element.urls.is_empty())
                        && element.urls.len() <= 16
                        && element.urls.iter().all(|url| url.len() <= 8192)
                })
        })
    }
}

// Treat an unusable URL like a failed icon or a skipped source candidate.
// Device brokers must never see embedded credentials or a local file URL.
pub(super) fn filter_sources(effects: &mut PageEffects) {
    let anonymous = |url: &String| {
        url.len() <= crate::MAX_URL_BYTES
            && lavacat_network::Url::parse(url).is_ok_and(|url| url.is_anonymous_http())
    };
    effects.favicon = effects.favicon.take().filter(anonymous);
    if let Some(media) = &mut effects.media {
        for element in media {
            element.urls.retain(anonymous);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{KeyInput, Modifiers, Pointer};
    use lavacat_dom::{HostOperation, HostRequest};
    use lavacat_page::media::MediaElement;

    fn fresh(request: &Request) -> Grant {
        Grant::for_request(request, false)
    }

    fn key(serial: u64, down: bool, action: KeyAction) -> Input {
        Input::Key(KeyInput {
            serial,
            key: "c".into(),
            code: "KeyC".into(),
            down,
            repeat: false,
            modifiers: Modifiers {
                ctrl: !matches!(action, KeyAction::None),
                ..Default::default()
            },
            action,
        })
    }

    fn host(id: u32, user_activation: bool) -> HostRequest {
        HostRequest {
            id,
            operation: HostOperation::Media,
            payload: "{}".into(),
            user_activation,
        }
    }

    #[test]
    fn copy_requires_the_exact_uncanceled_key_in_order() {
        let batch = Request::Turn(vec![
            key(3, true, KeyAction::Copy),
            key(4, false, KeyAction::Copy),
        ]);
        let grant = fresh(&batch);
        let mut effects = PageEffects {
            keys: vec![(3, true, Some("selection".into())), (4, true, None)],
            ..Default::default()
        };
        assert!(grant.allows(&effects));
        effects.keys.swap(0, 1);
        assert!(!grant.allows(&effects));
        effects.keys.swap(0, 1);
        effects.keys[0].1 = false;
        assert!(!grant.allows(&effects));
        effects.keys[0].2 = None;
        assert!(grant.allows(&effects));
        effects.keys[1].2 = Some("keyup".into());
        assert!(!grant.allows(&effects));
        effects.keys.pop();
        assert!(!grant.allows(&effects));
        effects.keys.push((3, true, None));
        assert!(!grant.allows(&effects));
        effects.keys[1].0 = 4;
        effects.keys[0] = (3, true, Some("x".repeat(1024 * 1024 + 1)));
        assert!(!grant.allows(&effects));
    }

    #[test]
    fn activation_and_navigation_require_eligible_input_in_this_turn() {
        let timer = fresh(&Request::Turn(vec![]));
        let mut effects = PageEffects {
            requests: vec![host(1, true)],
            ..Default::default()
        };
        assert!(!timer.allows(&effects));
        effects.requests[0].user_activation = false;
        assert!(timer.allows(&effects));
        effects.navigate = Some("https://example.org/".into());
        assert!(!timer.allows(&effects));
        let pointer = |phase| {
            fresh(&Request::Turn(vec![Input::Pointer(
                phase,
                Pointer::default(),
            )]))
        };
        assert!(!pointer(PointerPhase::Up).allows(&effects));
        assert!(!pointer(PointerPhase::Down).allows(&effects));
        let up = Request::Turn(vec![Input::Pointer(PointerPhase::Up, Pointer::default())]);
        let pressed = pointer(PointerPhase::Down).pressed;
        let click = Grant::for_request(&up, pressed);
        assert!(click.allows(&effects));
        assert!(!Grant::for_request(&up, click.pressed).allows(&effects));
        let cancel = Grant::for_request(&Request::Turn(vec![Input::CancelPointer]), pressed);
        assert!(!Grant::for_request(&up, cancel.pressed).allows(&effects));
        assert!(!Grant::for_request(&Request::Promote(1), pressed).pressed);
        effects.navigate = None;
        effects.requests[0].user_activation = true;
        assert!(pointer(PointerPhase::Down).allows(&effects));
        assert!(!pointer(PointerPhase::Move).allows(&effects));
        effects.keys.push((3, true, None));
        for (down, action, activate) in [
            (false, KeyAction::None, false),
            (true, KeyAction::Copy, false),
            (true, KeyAction::None, true),
        ] {
            let grant = fresh(&Request::Turn(vec![key(3, down, action)]));
            assert_eq!(grant.allows(&effects), activate);
        }
    }

    #[test]
    fn only_wheels_scroll_and_only_initial_layout_returns_a_favicon() {
        let mut effects = PageEffects {
            favicon: Some("https://example.org/icon".into()),
            ..Default::default()
        };
        assert!(fresh(&Request::Promote(1)).allows(&effects));
        let timer = fresh(&Request::Turn(vec![]));
        assert!(!timer.allows(&effects));
        effects.favicon = None;
        effects.scroll_by = 30.;
        assert!(!timer.allows(&effects));
        let wheel = fresh(&Request::Turn(vec![Input::Wheel {
            at: Pointer::default(),
            delta: [0., 30.],
            lines: false,
            pixels: 30.,
        }]));
        assert!(wheel.allows(&effects));
        effects.scroll_by = f32::INFINITY;
        assert!(!wheel.allows(&effects));
    }

    #[test]
    fn browser_checks_descriptor_and_request_budgets() {
        let grant = fresh(&Request::Turn(vec![]));
        let mut effects = PageEffects {
            node_count: 10,
            media: Some(vec![MediaElement {
                node: 9,
                urls: vec!["https://example.org/file.ogg".into(); 16],
                specified: true,
                video: false,
                poster: false,
                muted: true,
                autoplay: false,
                looped: false,
            }]),
            requests: (1..=64).map(|id| host(id, false)).collect(),
            ..Default::default()
        };
        assert!(grant.allows(&effects));
        effects.requests.push(host(65, false));
        assert!(!grant.allows(&effects));
        effects.requests.pop();
        effects.requests[1].id = 1;
        assert!(!grant.allows(&effects));
        effects.requests[1].id = 0;
        assert!(!grant.allows(&effects));
        effects.requests = vec![host(1, false)];
        effects.requests[0].payload = "x".repeat(128 * 1024 + 1);
        assert!(!grant.allows(&effects));
        effects.requests.clear();
        effects.node_count = 9;
        assert!(!grant.allows(&effects));
        effects.node_count = 10;
        let desc = effects.media.as_ref().unwrap()[0].clone();
        effects.media = Some(vec![desc.clone(), desc.clone()]);
        assert!(!grant.allows(&effects));
        effects.media = Some(vec![desc]);
        effects.media.as_mut().unwrap()[0]
            .urls
            .push("https://example.org/".into());
        assert!(!grant.allows(&effects));
        effects.media.as_mut().unwrap()[0].urls = vec!["x".repeat(8193)];
        assert!(!grant.allows(&effects));
    }
}
