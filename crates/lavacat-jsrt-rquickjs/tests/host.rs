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
