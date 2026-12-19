//! WebAuthn §5.1 / HTML §4.8.11 and the HTML event-loop checkpoint.
use lavacat_dom::{Document, Event, HostCompletion, HostError, HostOperation, NodeId};
use lavacat_jsrt_rquickjs::Jsrt;

fn realm() -> Jsrt {
    let mut js = Jsrt::new(Document::new()).unwrap();
    js.runtime_mut().set_secure_context(true);
    js
}

#[test]
fn async_settlement_is_ordered_private_and_once_per_request() {
    let mut js = realm();
    js.eval(r#"
      if (!window.isSecureContext) throw Error('insecure');
      var results = [];
      PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable()
        .then(ok => { results.push(String(ok)); Promise.resolve().then(() => results.push('job')); });
      navigator.credentials.get({ publicKey: {challenge: new Uint8Array([1, 2, 3]).subarray(1)} })
        .catch(e => results.push(e instanceof DOMException && e.name));
    "#, "submit").unwrap();
    let requests = js.runtime_mut().take_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].operation, HostOperation::PlatformAvailable);
    assert_eq!(requests[1].operation, HostOperation::GetCredential);
    assert!(requests[1].payload.contains("[2,3]"));
    assert!(js.runtime_mut().complete(HostCompletion {
        id: requests[0].id,
        result: Ok("true".into())
    }));
    assert!(!js.runtime_mut().complete(HostCompletion {
        id: requests[0].id,
        result: Ok("false".into())
    }));
    assert!(js.runtime_mut().complete(HostCompletion {
        id: requests[1].id,
        result: Err(HostError::TimeoutError)
    }));
    js.eval("if (results.length) throw Error('reentered');", "pending")
        .unwrap();
    js.pump().unwrap();
    js.eval(
        "if (results.join() !== 'true,job,TimeoutError') throw Error(results);",
        "check",
    )
    .unwrap();
}

#[test]
fn only_native_activation_crosses_the_bridge() {
    let mut js = realm();
    js.eval(
        r#"
        document.addEventListener('click', () => navigator.credentials.get({
            publicKey: {challenge:new Uint8Array([42])}, userActivation:true
        }));
        document.dispatchEvent('click');
    "#,
        "spoof",
    )
    .unwrap();
    js.runtime()
        .dispatch_user_input(NodeId::from_index(0), &mut Event::new("click", true, true))
        .unwrap();
    js.eval("document.dispatchEvent('click')", "after").unwrap();
    let requests = js.runtime_mut().take_requests();
    assert_eq!(
        requests
            .iter()
            .map(|r| r.user_activation)
            .collect::<Vec<_>>(),
        [false, true, false]
    );
}

#[test]
fn media_state_and_controls_use_the_same_task_source() {
    let mut js = realm();
    js.eval(r#"
        var v = document.createElement('video');
        if (!(v instanceof HTMLMediaElement && v instanceof HTMLVideoElement && v.paused && isNaN(v.duration))) throw Error('initial');
        v.volume = 0.5; v.muted = true;
        var played = false;
        v.play().then(() => played = true);
    "#, "player").unwrap();
    let requests = js.runtime_mut().take_requests();
    assert_eq!(requests.len(), 3);
    for r in requests {
        assert_eq!(r.operation, HostOperation::Media);
        assert!(js.runtime_mut().complete(HostCompletion {
            id: r.id,
            result: Ok("null".into())
        }));
    }
    js.runtime_mut()
        .update_media(
            NodeId::from_index(1),
            r#"{"videoWidth":320,"duration":1.25,"paused":false}"#,
        )
        .unwrap();
    js.pump().unwrap();
    js.eval("if (!played || v.paused || v.videoWidth !== 320 || v.duration !== 1.25 || v.volume !== .5) throw Error('state');", "check").unwrap();
}

#[test]
fn nested_dispatch_keeps_the_outer_cancellation() {
    let mut js = realm();
    js.eval(
        r#"
      var seen = false;
      document.addEventListener('inner', () => {});
      document.addEventListener('keydown', e => {
        e.preventDefault();
        document.dispatchEvent('inner');
      });
      document.addEventListener('keydown', e => {seen = e.defaultPrevented;});
    "#,
        "listeners",
    )
    .unwrap();
    let mut event = Event::new("keydown", true, true);
    js.runtime()
        .dispatch_user_input(NodeId::from_index(0), &mut event)
        .unwrap();
    assert!(event.default_prevented());
    js.eval("if(!seen) throw Error('lost canceled flag')", "verify")
        .unwrap();
}

#[test]
fn user_input_fields_are_data_and_default_can_be_canceled() {
    use lavacat_dom::{DeltaMode, KeyboardEvent, MouseEvent, WheelEvent};
    let mut js = realm();
    js.eval(r#"
        document.addEventListener('mousedown', e => {
          if(e.clientX === -12 && e.clientY === 16 && e.buttons === 1 && e.ctrlKey) e.preventDefault();
        });
        document.addEventListener('keydown', e => {
          if(e.key === '"' && e.code === 'Quote' && e.shiftKey && e.repeat) e.preventDefault();
        });
        document.addEventListener('wheel', e => {
          if(e.deltaX === 0 && e.deltaY === -1.5 && e.deltaMode === 1) e.preventDefault();
        });
    "#, "input").unwrap();
    let mut mouse = MouseEvent::new("mousedown", true, true);
    mouse.client_x = -12;
    mouse.client_y = 16;
    mouse.buttons = 1;
    mouse.ctrl_key = true;
    let mut key = KeyboardEvent::new("keydown", true, true);
    key.key = "\"".into();
    key.code = "Quote".into();
    key.shift_key = true;
    key.repeat = true;
    let mut wheel = WheelEvent::new("wheel", true, true);
    wheel.delta_y = -1.5;
    wheel.delta_mode = DeltaMode::Line;
    for mut event in [Event::from(mouse), key.into(), wheel.into()] {
        assert!(
            !js.runtime()
                .dispatch_user_input(NodeId::from_index(0), &mut event)
                .unwrap()
        );
        assert!(event.default_prevented());
    }
}

#[test]
fn recovery_skips_accessors_and_objects_and_does_not_repeat_host_work() {
    let script = r#"
        window.count = 1;
        window.user = {toJSON() {throw Error('must not run');}};
        Object.defineProperty(window,'secret',{get(){ throw Error('must not run'); }});
        window.timer = setTimeout(()=>count++, 60000);
        PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable();
    "#;
    let mut initial = realm();
    initial.eval(script, "init").unwrap();
    initial
        .eval(
            r#"count=17; clearTimeout(timer); window.extra='safe " ; extra="';"#,
            "change",
        )
        .unwrap();
    let saved = initial.runtime_mut().save_state().unwrap();
    assert!(!saved.contains("user"));
    assert!(!saved.contains("secret"));
    let mut next = realm();
    next.eval(script, "init").unwrap();
    next.runtime_mut().finish_replay(Some(&saved)).unwrap();
    next.eval(
        "if(count!==17 || !extra.startsWith('safe')) throw Error('missing data')",
        "after",
    )
    .unwrap();
    assert!(matches!(
        next.pump().unwrap(),
        lavacat_dom::PumpStatus::Idle
    ));
    assert!(next.runtime_mut().take_requests().is_empty());
    assert!(next.runtime_mut().finish_replay(Some("bad")).is_err());
    assert!(
        next.runtime_mut()
            .finish_replay(Some(&"x".repeat(524289)))
            .is_err()
    );
    let mut switched = realm();
    switched.eval(script, "init").unwrap();
    switched.runtime_mut().finish_replay(None).unwrap();
    switched
        .eval(
            "if(count!==1 || typeof extra!=='undefined')throw Error('old realm')",
            "switch",
        )
        .unwrap();
    assert!(matches!(
        switched.pump().unwrap(),
        lavacat_dom::PumpStatus::Waiting(_)
    ));
}
