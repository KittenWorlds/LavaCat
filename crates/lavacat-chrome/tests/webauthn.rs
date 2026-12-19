//! WebAuthn §§5.1–5.5 integration through the actual acceptance document.
#![cfg(feature = "test-authenticator")]

use lavacat_chrome::{
    resources::collect_script_resources,
    script::{self, ScriptSession},
    webauthn::Credentials,
};
use lavacat_dom::{Document, Event, NodeId, NodeKind};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const HTML: &str = include_str!("../../../tools/acceptance/pages/webauthn.html");
const URL: &str = "http://localhost:8472/webauthn.html";

fn page(url: &str) -> (ScriptSession, Credentials, Rc<RefCell<Document>>) {
    let document = Rc::new(RefCell::new(lavacat_html::parse_document(
        HTML,
        Default::default(),
    )));
    let scripts = collect_script_resources(&document.borrow());
    let js = script::install_for_context(
        &document,
        &scripts,
        &Default::default(),
        &|_| None,
        &[],
        lavacat_webauthn::is_secure_context(url),
        |_, err| panic!("{err}"),
    )
    .unwrap()
    .unwrap();
    let mut device = Credentials::for_tests();
    device.navigate(url);
    (js, device, document)
}

fn click(js: &mut ScriptSession, doc: &RefCell<Document>, id: &str) {
    let node = {
        let document = doc.borrow();
        (0..document.node_count())
            .map(NodeId::from_index)
            .find(|n| {
                let Some(NodeKind::Element(el)) = document.node(*n) else {
                    return false;
                };
                el.attributes
                    .iter()
                    .any(|a| a.name == "id" && a.value == id)
            })
            .unwrap()
    };
    js.dispatch_user_input(node, &mut Event::new("click", true, true))
        .unwrap();
}

fn settle(js: &mut ScriptSession, device: &mut Credentials) {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < until);
        js.pump().unwrap();
        let requests = js.take_requests();
        if requests.is_empty() && !device.busy() {
            break;
        }
        for r in requests {
            device.submit(r);
        }
        for c in device.poll() {
            assert!(js.complete(c));
        }
        if device.busy() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn creation_assertion_security_and_abort() {
    let (mut js, mut device, doc) = page(URL);
    for (id, expected) in [
        ("create", "注册成功"),
        ("get", "登录成功"),
        ("wrong", "SecurityError"),
        ("cancel", "AbortError"),
    ] {
        click(&mut js, &doc, id);
        settle(&mut js, &mut device);
        js.eval(
            &format!("if (result.textContent != '{expected}') throw Error(result.textContent)"),
            "result",
        )
        .unwrap();
    }
}

#[test]
fn insecure_context_and_invalid_rp_do_not_call_devices() {
    let (mut js, _, _) = page("http://example.com");
    js.eval("if (window.isSecureContext) throw Error(); navigator.credentials.create(options()).catch(e=>result.textContent=e.name)", "insecure").unwrap();
    js.eval(
        "if(result.textContent!=='SecurityError')throw Error(result.textContent)",
        "security",
    )
    .unwrap();
    assert!(js.take_requests().is_empty());
    let (mut js, mut host, doc) = page(URL);
    click(&mut js, &doc, "wrong");
    host.submit(js.take_requests().pop().unwrap());
    assert!(host.prompt().is_none());
    let reply = host.poll().pop().unwrap();
    assert_eq!(reply.result, Err(lavacat_dom::HostError::SecurityError));
}

#[test]
fn modal_cancel_and_navigation_discard_late_results() {
    let (mut js, mut host, doc) = page(URL);
    for nav in [false, true] {
        click(&mut js, &doc, "create");
        host.submit(js.take_requests().pop().unwrap());
        let p = host.prompt().unwrap();
        assert_eq!(p.origin, "http://localhost:8472");
        assert_eq!(p.rp, "localhost");
        assert!(p.creating);
        if nav {
            host.navigate("https://example.com");
            assert!(host.poll().is_empty());
        } else {
            host.cancel();
            settle(&mut js, &mut host);
            js.eval(
                "if (result.textContent !== 'AbortError') throw Error(result.textContent)",
                "cancel",
            )
            .unwrap();
        }
        assert!(host.prompt().is_none());
    }
}
