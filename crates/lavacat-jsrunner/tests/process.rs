#![cfg(feature = "process-tests")]

#[path = "process/input_recovery.rs"]
mod input_recovery;

#[path = "process/svg_inert.rs"]
mod svg_inert;

#[cfg(feature = "svg")]
#[path = "process/svg_images.rs"]
mod svg_images;

#[cfg(feature = "svg")]
#[path = "process/svg_inline.rs"]
mod svg_inline;

#[cfg(debug_assertions)]
#[path = "process/svg_icon.rs"]
mod svg_icon;

use lavacat_jsrunner::{Isolation, RunnerController};
use std::time::Duration;
fn executable() -> &'static str {
    env!("CARGO_BIN_EXE_lavacat-jsrunner-quickjs")
}
fn policy() -> Isolation {
    if cfg!(target_os = "linux") && std::env::var_os("LAVACAT_REQUIRE_LINUX_SANDBOX").is_some() {
        Isolation::Required
    } else {
        Isolation::Trusted
    }
}
fn launch(path: &str, seconds: u64) -> RunnerController {
    let runner =
        RunnerController::spawn_with_isolation(path, Duration::from_secs(seconds), policy())
            .unwrap();
    assert_eq!(runner.is_isolated(), policy() == Isolation::Required);
    runner
}
fn controller() -> RunnerController {
    launch(executable(), 5)
}

#[test]
fn event_constructor_and_phase_constants_are_shared_by_both_engines() {
    for binary in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(binary, 15);
        runner
            .create_context("<!doctype html><div id='target'></div>", "")
            .unwrap();
        runner
            .evaluate(
                r#"
            function mustThrow(fn) {
                try { fn(); } catch (e) { if (e instanceof TypeError) return; throw e; }
                throw Error("expected TypeError");
            }
            mustThrow(() => Event("trigger"));
            mustThrow(() => new Event());
            mustThrow(() => new Event(Symbol()));
            mustThrow(() => new Event("trigger", false));
            const seen = [];
            const ev = new Event({toString() { seen.push("type"); return "trigger"; }}, {
                get bubbles() { seen.push("bubbles"); return 1; },
                get cancelable() { seen.push("cancelable"); return 0; }
            });
            if (seen.join(",") !== "type,bubbles,cancelable" || ev.type !== "trigger" ||
                !ev.bubbles || ev.cancelable || !(ev instanceof Event)) throw Error("conversion");
            if (new Event(undefined, null).type !== "undefined") throw Error("explicit undefined");
            class Derived extends Event {}
            if (!(new Derived("trigger") instanceof Derived)) throw Error("subclass");
            const names = ["NONE", "CAPTURING_PHASE", "AT_TARGET", "BUBBLING_PHASE"];
            names.forEach((name, value) => {
                for (const holder of [Event, Event.prototype]) {
                    const d = Object.getOwnPropertyDescriptor(holder, name);
                    if (!d || !d.enumerable || d.writable || d.configurable || d.value !== value)
                        throw Error("incorrect descriptor " + name);
                }
                if (ev[name] !== value) throw Error("missing constant " + name);
            });
            const target = document.getElementById("target");
            const phases = [];
            function check(e) {
                if (!(e instanceof Event)) throw Error("missing listener prototype");
                phases.push(e.eventPhase);
            }
            document.body.addEventListener("trigger", check, true);
            target.addEventListener("trigger", check);
            document.body.addEventListener("trigger", check);
            target.dispatchEvent(ev);
            if (phases.join(",") !== "1,2,3") throw Error("capture, target, bubble");
        "#,
            )
            .unwrap();
        runner.heartbeat().unwrap();
    }
}

#[test]
fn selector_syntax_and_scope_are_shared_by_both_engines() {
    for binary in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(binary, 15);
        runner
            .create_context(
                "<!doctype html><div id='a'><span><b></b></span><b id='hit'></b></div><em></em>",
                "",
            )
            .unwrap();
        runner
            .evaluate(
                r##"
            const root = document.getElementById("a");
            const empty = document.createElement("div");
            function expectError(fn, type, name) {
                try { fn(); } catch (e) {
                    if (e instanceof type && e.name === name) return;
                    throw e;
                }
                throw Error("expected " + name);
            }
            for (const node of [document, root, empty]) {
                for (const invalid of ["", ".", "b, [", ".-123", "#-123"]) {
                    expectError(() => node.querySelector(invalid), DOMException, "SyntaxError");
                }
                expectError(() => node.querySelector(), TypeError, "TypeError");
                expectError(() => node.querySelector(Symbol()), TypeError, "TypeError");
                if (node.querySelector(".absent") !== null) throw Error("no match");
                const marker = new SyntaxError("original");
                try { node.querySelector({ toString() { throw marker; } }); throw Error("lost exception"); }
                catch (e) { if (e !== marker) throw e; }
            }
            if (root.querySelector(":scope > b") !== document.getElementById("hit") ||
                root.querySelector("div") !== null || root.querySelector("em") !== null ||
                document.querySelector(":scope") !== document.documentElement ||
                root.querySelector("body b") !== root.querySelector("span > b"))
                throw Error("incorrect scope or tree order");
            const child = document.createElement("strong");
            empty.appendChild(child);
            if (empty.querySelector(":scope > strong") !== child) throw Error("detached scope");
        "##,
            )
            .unwrap();
        runner.heartbeat().unwrap();
    }
}

#[test]
fn target_invocations_observe_distinct_listener_snapshots() {
    for binary in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(binary, 15);
        runner
            .create_context("<!doctype html><button id='b'></button>", "")
            .unwrap();
        runner
            .evaluate(
                r##"
            const target = document.getElementById("b");
            const seen = [];
            const note = tag => event => seen.push(tag + event.eventPhase);
            const removed = note("removed");
            target.addEventListener("x", note("b"));
            target.addEventListener("x", removed);
            target.addEventListener("x", e => {
                note("c")(e);
                target.removeEventListener("x", removed);
                target.addEventListener("x", note("newB"));
                target.addEventListener("x", note("lateC"), true);
            }, true);
            target.addEventListener("x", note("d"), true);
            document.body.addEventListener("x", note("parent"));
            target.dispatchEvent(new Event("x"));
            if (seen.join(",") !== "c2,d2,b2,newB2") throw Error("snapshots " + seen);
            for (const immediate of [false, true]) {
                seen.length = 0;
                const type = immediate ? "immediate" : "stop";
                target.addEventListener(type, note("b"));
                target.addEventListener(type, e => {
                    note("c")(e);
                    if (immediate) e.stopImmediatePropagation();
                    else e.stopPropagation();
                }, true);
                target.addEventListener(type, note("d"), true);
                document.body.addEventListener(type, note("parent"));
                target.dispatchEvent(new Event(type, {bubbles: true}));
                if (seen.join(",") !== (immediate ? "c2" : "c2,d2")) throw Error("stop " + seen);
            }
        "##,
            )
            .unwrap();
        runner.heartbeat().unwrap();
    }
}

#[test]
fn event_state_and_custom_detail_stay_in_the_originating_realm() {
    for binary in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(binary, 15);
        runner
            .create_context("<!doctype html><div id='target'></div>", "")
            .unwrap();
        runner
            .evaluate(
                r##"
            const target = document.getElementById("target");
            for (const fail of [() => new CustomEvent(), () => CustomEvent("x"),
                                 () => new CustomEvent(Symbol()), () => new Event("x").initEvent()]) {
                try { fail(); throw Error("missing TypeError"); }
                catch (e) { if (!(e instanceof TypeError)) throw e; }
            }
            const reads = [];
            const ordered = new CustomEvent("ordered", {
                get bubbles() { reads.push("b"); },
                get cancelable() { reads.push("c"); },
                get composed() { reads.push("p"); },
                get detail() { reads.push("d"); return false; }
            });
            if (reads.join() !== "b,c,p,d" || ordered.detail !== false) throw Error("dictionary order");
            const payload = {ref: target};
            payload.self = payload;
            const event = new CustomEvent("payload", {
                bubbles: true, cancelable: true, composed: true, detail: payload
            });
            if (!(event instanceof Event) || !(event instanceof CustomEvent) ||
                event.detail !== payload || !event.composed || event.isTrusted ||
                Reflect.set(event, "isTrusted", true) ||
                Object.getOwnPropertyDescriptor(event, "isTrusted").configurable)
                throw Error("custom event creation");
            const stamp = event.timeStamp;
            if (!Number.isFinite(stamp) || stamp < 0 || stamp > 60000 ||
                new Event("t").timeStamp < stamp) throw Error("timestamp");
            const seen = [];
            document.addEventListener("payload", function(e) {
                if (this !== document || e !== event || e.detail.ref !== e.target ||
                    e.srcElement !== target || e.timeStamp !== stamp) throw Error("identity");
                e.initCustomEvent("wrong", false, false, null);
                if (e.type !== "payload" || e.detail !== payload) throw Error("init during dispatch");
                try { target.dispatchEvent(e); throw Error("missing reentrancy error"); }
                catch (error) {
                    if (!(error instanceof DOMException) || error.name !== "InvalidStateError") throw error;
                }
                seen.push("capture");
            }, true);
            target.addEventListener("payload", e => {
                const inner = new CustomEvent("nested", {detail: e});
                target.dispatchEvent(inner);
                if (e !== event || e.eventPhase !== Event.AT_TARGET) throw Error("nested dispatch");
                e.returnValue = false;
                e.returnValue = true;
                seen.push("target");
            });
            target.addEventListener("nested", e => {
                if (e.detail === event && e !== event) seen.push("nested");
            });
            document.addEventListener("payload", e => {
                if (e === event && e.defaultPrevented && !e.returnValue) seen.push("bubble");
            });
            if (target.dispatchEvent(event) || seen.join() !== "capture,nested,target,bubble" ||
                event.currentTarget !== null || event.target !== target ||
                event.eventPhase !== Event.NONE || event.returnValue) throw Error("dispatch " + seen);
            event.initCustomEvent("again");
            if (event.type !== "again" || event.target !== null || event.detail !== null ||
                event.defaultPrevented || event.cancelable || event.bubbles || !event.composed ||
                event.timeStamp !== stamp) throw Error("reinitialize");
            event.returnValue = false;
            if (!event.returnValue) throw Error("non-cancelable");
            event.initEvent("last", false, true);
            event.preventDefault();
            if (target.dispatchEvent(event)) throw Error("canceled without listeners");
            let hits = 0;
            target.addEventListener("last", () => { ++hits; });
            event.cancelBubble = true;
            event.cancelBubble = false;
            target.dispatchEvent(event);
            if (hits || event.cancelBubble) throw Error("stop must clear after dispatch");
            target.dispatchEvent(event);
            if (hits !== 1 || new CustomEvent("x").detail !== null) throw Error("reuse");
            const broken = new Event("broken");
            target.addEventListener("broken", () => { throw Error("listener failed"); });
            let failed = false;
            try { target.dispatchEvent(broken); } catch (e) { failed = true; }
            if (!failed || broken.currentTarget !== null || broken.eventPhase !== Event.NONE)
                throw Error("failed dispatch cleanup");
            broken.initEvent("last");
            target.dispatchEvent(broken);
            if (hits !== 2) throw Error("reuse after failure");
        "##,
            )
            .unwrap();
        runner.heartbeat().unwrap();
    }
}

#[test]
fn query_selector_all_returns_a_static_scoped_node_list() {
    for binary in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(binary, 15);
        runner
            .create_context("<!doctype html><main id='m'><b id='a'>a</b><p><i></i></p><b id='b'></b></main><b id='c'></b>", "")
            .unwrap();
        runner
            .evaluate(
                r##"
            const root = document.getElementById("m");
            const a = document.getElementById("a"), b = document.getElementById("b");
            const list = root.querySelectorAll(["#b", "b", "#a"]);
            if (!(list instanceof NodeList) || Array.isArray(list) || list.length !== 2 ||
                list[0] !== a || list[1] !== b || list[2] !== undefined ||
                list.item(1) !== b || list.item(2) !== null || list.item(-1) !== null ||
                list.item(4294967296) !== a || list.item("1") !== b)
                throw Error("order, deduplication or item");
            if (Reflect.set(list, "length", 0) || Reflect.set(list, "0", b))
                throw Error("mutable list");
            if ([...list.keys()].join() !== "0,1" || [...list.values()][1] !== b ||
                [...list.entries()][1][0] !== 1 || [...list][0] !== a)
                throw Error("iterator");
            const seen = [];
            list.forEach(function(node, index, source) {
                if (this !== root || source !== list || source[index] !== node) throw Error("receiver");
                seen.push(node.id);
                node.remove();
            }, root);
            if (seen.join() !== "a,b" || list.length !== 2 || list[0] !== a ||
                root.querySelectorAll("b").length || document.querySelectorAll("b").length !== 1 ||
                root.querySelectorAll(":scope > *").length !== 1 ||
                root.querySelectorAll("body i")[0] !== root.querySelector("i"))
                throw Error("static snapshot or scope");
            a.id = "changed";
            if (list.item(0).id !== "changed") throw Error("node identity");
            const empty = document.createElement("section");
            for (const el of [document, root, empty]) {
                try { el.querySelectorAll("i, .-123"); throw Error("accepted invalid selector"); }
                catch (e) { if (!(e instanceof DOMException) || e.name !== "SyntaxError") throw e; }
                if (el.querySelectorAll(".missing").item(0) !== null) throw Error("empty");
            }
            for (const invalid of [() => new NodeList(), () => list.item(),
                                  () => root.querySelectorAll(), () => document.querySelectorAll(Symbol())]) {
                try { invalid(); throw Error("missing TypeError"); }
                catch (e) { if (!(e instanceof TypeError)) throw e; }
            }
        "##,
            )
            .unwrap();
        runner.heartbeat().unwrap();
    }
}

#[test]
fn root_relative_type_tracks_the_document_after_style_changes() {
    for binary in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(binary, 15);
        runner
            .create_context("<!doctype html><html style='font-size: 125%'><body style='font-size: 2em'><p id='x' style='font: 1.5rem/2rem serif'>x</p></body></html>", "")
            .unwrap();
        runner
            .evaluate(
                r##"
            const el = document.getElementById("x");
            const size = node => document.getComputedStyle(node)["font-size"];
            if (size(document.body) !== "40px" || size(el) !== "30px") throw Error("root size");
            document.documentElement.setAttribute("style", "font-size: 1.5rem");
            if (size(document.body) !== "48px" || size(el) !== "36px") throw Error("restyle");
        "##,
            )
            .unwrap();
        runner.heartbeat().unwrap();
    }
}

#[test]
fn an_abi_compatible_peer_claiming_isolation_is_insufficient() {
    assert!(
        RunnerController::spawn_with_isolation(
            env!("CARGO_BIN_EXE_lavacat-jsrunner-stalled-peer"),
            Duration::from_secs(5),
            Isolation::Required
        )
        .is_err()
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux page isolation and system fonts, exercised by the strict CI gate"]
fn linux_requires_a_live_confined_page_before_open() {
    use std::path::Path;
    for engine in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = RunnerController::spawn_with_isolation(
            engine,
            Duration::from_secs(10),
            Isolation::Required,
        )
        .expect("required Linux page");
        assert!(runner.is_isolated());
        let pid = runner.process_id().unwrap();
        let proc = format!("/proc/{pid}");
        let status = std::fs::read_to_string(format!("{proc}/status")).unwrap();
        assert!(
            status
                .lines()
                .any(|s| s.starts_with("NSpid:") && s.split_whitespace().last() == Some("1"))
        );
        let page = runner.open_page(nav("<p id=m>before</p><script>document.getElementById('m').textContent='sandboxed'</script>")).unwrap();
        assert!(text(&page.frame.unwrap()).contains("sandboxed"));
        assert!(runner.usage().unwrap().asset_bytes > 0);
        let mut unconfined = lavacat_jsrunner::BackgroundPool::new(engine, Duration::from_secs(10));
        assert!(unconfined.park(1, &mut runner).is_err());
        runner.heartbeat().unwrap();
        runner.terminate();
        assert!(!runner.is_isolated());
        assert!(
            !Path::new(&proc).exists(),
            "supervisor left its child behind"
        );
        let restored = runner.recover_page().unwrap();
        assert!(runner.is_isolated());
        assert_ne!(runner.process_id(), Some(pid));
        assert!(text(&restored.frame.unwrap()).contains("sandboxed"));
        // Parley prunes stale cache entries after 128 layouts. Switching to
        // a second family must still resolve real glyphs with no open(2).
        runner
            .create_context("<p>repeat</p>", "p{font-family:sans-serif}")
            .unwrap();
        for i in 0..132 {
            runner.layout(400. + i as f32, 300.).unwrap();
        }
        runner
            .create_context("<p>日本語</p>", "p{font-family:serif}")
            .unwrap();
        let scene = runner
            .layout(400., 300.)
            .unwrap()
            .scene_for_band(0., 300., |_| None);
        assert!(scene.commands.iter().any(
            |command| matches!(command, lavacat_paint::Command::DrawText{ glyphs,.. }
            if glyphs.len() >= 3 && glyphs.iter().all(|g| g.id != 0))
        ));
    }
}

#[cfg(target_os = "linux")]
fn tighten_limit(pid: u32, resource: rustix::process::Resource, value: u64) {
    use rustix::process::{Pid, Rlimit, prlimit};
    let pid = Pid::from_raw(pid.try_into().unwrap()).unwrap();
    let limit = Rlimit {
        current: Some(value),
        maximum: Some(value),
    };
    let previous = prlimit(Some(pid), resource, limit).expect("lower our own page limit");
    assert!(previous.maximum.is_none_or(|hard| hard >= value));
}

#[cfg(target_os = "linux")]
fn expire_rss(pid: u32) {
    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        process::{Pid, PidfdFlags, Resource, pidfd_open},
    };
    let watch = pidfd_open(
        Pid::from_raw(pid.try_into().unwrap()).unwrap(),
        PidfdFlags::empty(),
    )
    .unwrap();
    // Linux records but does not enforce this limit. Leave the page idle.
    // Only its trusted supervisor can observe and stop it here.
    tighten_limit(pid, Resource::Rss, 1024 * 1024);
    let mut events = [PollFd::new(&watch, PollFlags::IN)];
    let wait = Timespec {
        tv_sec: 4,
        tv_nsec: 0,
    };
    assert_eq!(
        poll(&mut events, Some(&wait)).unwrap(),
        1,
        "idle page remained above the RSS limit"
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires native Linux sandbox and per-child resource controls"]
fn linux_rss_ends_an_idle_page_and_restores_its_committed_checkpoint() {
    let mut runner = RunnerController::spawn_with_isolation(
        executable(),
        Duration::from_secs(10),
        Isolation::Required,
    )
    .unwrap();
    runner.open_page(nav("<p id=m>before</p><script>document.addEventListener('keydown',e=>document.getElementById('m').textContent=e.key)</script>")).unwrap();
    runner
        .turn(vec![key(1, "committed", KeyAction::None)])
        .unwrap();
    let old = runner.process_id().unwrap();
    expire_rss(old);
    assert!(runner.heartbeat().is_err());
    assert_eq!(runner.limit_exits().resident, 1);
    assert_eq!(runner.process_id(), None);
    let update = runner.recover_page().unwrap();
    assert!(text(&update.frame.unwrap()).contains("committed"));
    assert_ne!(runner.process_id(), Some(old));
    assert!(runner.is_isolated());
    runner.heartbeat().unwrap();
    assert_eq!(runner.limit_exits().resident, 1);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires native Linux sandbox and a host-enforced CPU limit"]
fn linux_cpu_stops_a_busy_page_without_replaying_the_uncommitted_turn() {
    use lavacat_jsrunner::LimitExits;
    let mut runner = RunnerController::spawn_with_isolation(
        executable(),
        Duration::from_secs(12),
        Isolation::Required,
    )
    .unwrap();
    runner
        .open_page(nav(r#"<p id=m>before</p><script>
        document.addEventListener('keydown',e=>{
            document.getElementById('m').textContent=e.key;
            if (e.key === 'busy') { for (;;) {} }
        });
    </script>"#))
        .unwrap();
    runner.turn(vec![key(1, "saved", KeyAction::None)]).unwrap();
    let pid = runner.process_id().unwrap();
    tighten_limit(pid, rustix::process::Resource::Cpu, 1);
    assert!(runner.turn(vec![key(2, "busy", KeyAction::None)]).is_err());
    assert_eq!(runner.process_id(), None);
    assert_eq!(
        runner.limit_exits(),
        LimitExits {
            cpu: 1,
            ..Default::default()
        }
    );
    let update = runner.recover_page().unwrap();
    let restored = text(&update.frame.unwrap());
    assert!(restored.contains("saved") && !restored.contains("busy"));
    assert_ne!(runner.process_id(), Some(pid));
    assert!(runner.is_isolated());
    runner.terminate();
    assert_eq!(runner.limit_exits().cpu, 1);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires native Linux sandbox and per-child resource controls"]
fn linux_resident_limit_rebuilds_a_background_pool_and_counts_once_per_window() {
    use lavacat_jsrunner::{BackgroundPool, LaunchPolicy, LimitExits};
    let window = LaunchPolicy::from(Isolation::Required);
    let other = LaunchPolicy::from(Isolation::Required);
    let timeout = Duration::from_secs(10);
    let engine = env!("CARGO_BIN_EXE_lavacat-jsrunner-boa");
    let mut pool = BackgroundPool::with_isolation(engine, timeout, window.clone());
    let mut runner =
        RunnerController::spawn_with_isolation(engine, timeout, window.clone()).unwrap();
    runner.open_page(nav("<p>parked</p>")).unwrap();
    pool.park(1, &mut runner).unwrap();
    assert_eq!(window.limit_exits(), LimitExits::default());
    let pid = pool.process_id().unwrap();
    expire_rss(pid);
    assert_eq!(pool.usage().unwrap().documents, 1);
    assert_ne!(pool.process_id(), Some(pid));
    let (mut active, update) = pool.promote(1).unwrap();
    assert!(text(&update.frame.unwrap()).contains("parked"));
    assert!(active.is_isolated());
    active.heartbeat().unwrap();
    assert_eq!(
        window.limit_exits(),
        LimitExits {
            resident: 1,
            ..Default::default()
        }
    );
    assert_eq!(active.limit_exits(), window.limit_exits());
    assert_eq!(other.limit_exits(), LimitExits::default());
}

fn text(frame: &lavacat_jsrunner::LayoutFrame) -> String {
    frame
        .nodes()
        .map(|node| node.text().to_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn isolated_dom_script_layout_event_and_immutable_frames() {
    let mut runner = controller();
    assert_eq!(runner.engine(), "quickjs-ng");
    assert_ne!(runner.process_id().unwrap(), std::process::id());
    runner
        .create_context("<p id='message'>before</p>", "p{line-height:24px}")
        .unwrap();
    let before = runner.layout(400.0, 300.0).unwrap();
    assert!(text(&before).contains("before"));
    runner.evaluate("document.getElementById('message').textContent = 'after'; document.getElementById('message').addEventListener('click', function(){ document.getElementById('message').textContent = 'clicked'; });").unwrap();
    let after = runner.layout(400.0, 300.0).unwrap();
    assert!(after.sequence() > before.sequence());
    assert_eq!(after.viewport(), [400.0, 300.0]);
    assert!(text(&after).contains("after"));
    let target = after
        .nodes()
        .find(|node| node.text().contains("after"))
        .and_then(|node| node.identity())
        .unwrap();
    runner.dispatch(target, "click").unwrap();
    let clicked = runner.layout(400.0, 300.0).unwrap();
    assert!(text(&clicked).contains("clicked"));
    assert!(
        text(&before).contains("before"),
        "old shared frame was overwritten"
    );
    runner.terminate();
    assert!(
        text(&after).contains("after"),
        "frame must survive process teardown"
    );
}

#[test]
fn crash_recovery_preserves_dom_without_replaying_scripts() {
    let mut runner = controller();
    runner
        .create_context("<p id='message'>before</p>", "")
        .unwrap();
    runner.evaluate("document.getElementById('message').textContent = 'checkpoint'; globalThis.heapOnly = 42;").unwrap();
    runner.layout(400.0, 300.0).unwrap();
    let old = runner.process_id();
    runner.terminate();
    assert!(runner.recover_if_unhealthy().unwrap());
    assert_ne!(runner.process_id(), old);
    assert!(text(&runner.layout(400.0, 300.0).unwrap()).contains("checkpoint"));
    runner.evaluate("if (typeof heapOnly !== 'undefined') throw new Error('heap state must not be invented');").unwrap();
    assert!(!runner.recover_if_unhealthy().unwrap());
}

#[test]
fn failed_handoff_rolls_back_and_valid_handoff_commits_after_readiness() {
    let mut runner = controller();
    runner
        .create_context("<p id='message'>source</p>", "")
        .unwrap();
    runner.layout(400.0, 300.0).unwrap();
    let old = runner.process_id();
    assert!(
        runner
            .switch_distribution("/nonexistent/lavacat-runner")
            .is_err()
    );
    assert_eq!(runner.process_id(), old);
    runner
        .evaluate("document.getElementById('message').textContent = 'resumed';")
        .unwrap();
    runner.switch_distribution(executable()).unwrap();
    assert_ne!(runner.process_id(), old);
    assert!(text(&runner.layout(400.0, 300.0).unwrap()).contains("resumed"));
}

#[test]
fn suspension_script_errors_and_invalid_viewports_leave_channel_synchronized() {
    let mut runner = controller();
    runner.create_context("<p>healthy</p>", "").unwrap();
    runner.suspend().unwrap();
    assert!(runner.evaluate("throw new Error('must not run')").is_err());
    runner.heartbeat().unwrap();
    runner.resume().unwrap();
    assert!(runner.evaluate("throw new Error('expected')").is_err());
    assert!(runner.layout(f32::NAN, 300.0).is_err());
    assert!(runner.layout(0.0, 300.0).is_err());
    assert!(text(&runner.layout(400.0, 300.0).unwrap()).contains("healthy"));
}

#[test]
fn hung_script_hits_deadline_and_recovers_last_committed_dom() {
    let mut runner = launch(executable(), 2);
    runner.create_context("<p>safe checkpoint</p>", "").unwrap();
    assert!(runner.evaluate("while(true) {}").is_err());
    assert!(runner.process_id().is_none());
    runner.recover().unwrap();
    assert!(text(&runner.layout(400.0, 300.0).unwrap()).contains("safe checkpoint"));
}

#[test]
fn unsupported_abi_is_rejected_before_context_creation() {
    assert!(
        RunnerController::spawn(
            env!("CARGO_BIN_EXE_lavacat-jsrunner-bad-abi"),
            Duration::from_secs(3)
        )
        .is_err()
    );
}

#[test]
fn stalled_receiver_cannot_block_a_large_control_message_past_deadline() {
    let mut runner = RunnerController::spawn(
        env!("CARGO_BIN_EXE_lavacat-jsrunner-stalled-peer"),
        Duration::from_secs(2),
    )
    .unwrap();
    let start = std::time::Instant::now();
    assert!(
        runner
            .create_context(&"x".repeat(4 * 1024 * 1024), "")
            .is_err()
    );
    assert!(start.elapsed() < Duration::from_secs(8));
    assert!(runner.process_id().is_none());
}

#[test]
fn handoff_preserves_an_explicitly_suspended_context() {
    let mut runner = controller();
    runner.create_context("<p>suspended</p>", "").unwrap();
    runner.suspend().unwrap();
    assert!(runner.switch_distribution("/nonexistent/runner").is_err());
    assert!(runner.evaluate("1").is_err());
    runner.switch_distribution(executable()).unwrap();
    assert!(runner.evaluate("1").is_err());
    runner.resume().unwrap();
    runner.evaluate("1").unwrap();
}

#[test]
fn three_readers_apply_backpressure_and_release_only_after_last_clone() {
    let mut runner = controller();
    runner
        .create_context("<p>immutable</p>", "p {background:green}")
        .unwrap();
    let a = runner.layout(320., 240.).unwrap();
    let retained = a.clone();
    let b = runner.layout(321., 240.).unwrap();
    let c = runner.layout(322., 240.).unwrap();
    drop(a);
    assert_eq!(runner.usage().unwrap().retained_frames, 3);
    assert!(runner.layout(323., 240.).is_err());
    runner.heartbeat().unwrap();
    drop(retained);
    assert_eq!(runner.usage().unwrap().retained_frames, 2);
    let d = runner.layout(324., 240.).unwrap();
    assert!(d.sequence() > c.sequence());
    assert_eq!(runner.usage().unwrap().retained_frames, 3);
    assert_eq!(b.viewport(), [321., 240.]);
    assert_eq!(c.viewport(), [322., 240.]);
    assert!(!d.scene_for_band(0., 240., |_| None).commands.is_empty());
    runner.terminate();
    assert!(text(&b).contains("immutable"));
    assert!(text(&d).contains("immutable"));
}

#[test]
fn handoff_between_independent_engines_keeps_dom_without_migrating_heap() {
    let mut runner = controller();
    runner
        .create_context("<p id='msg'>initial</p>", "p{line-height:24px}")
        .unwrap();
    runner
        .evaluate("var heap=52; document.getElementById('msg').textContent='from QuickJS';")
        .unwrap();
    let original = runner.layout(320., 240.).unwrap();
    runner
        .switch_distribution(env!("CARGO_BIN_EXE_lavacat-jsrunner-boa"))
        .unwrap();
    assert_eq!(runner.engine(), "boa");
    runner.evaluate("if(typeof heap!=='undefined')throw Error('leaked'); var e=document.querySelector('#msg'); e.addEventListener('click',()=>e.textContent='from Boa');").unwrap();
    let loaded = runner.layout(320., 240.).unwrap();
    let target = loaded
        .nodes()
        .find(|n| n.text().contains("from QuickJS"))
        .unwrap()
        .identity()
        .unwrap();
    runner.dispatch(target, "click").unwrap();
    assert!(text(&runner.layout(320., 240.).unwrap()).contains("from Boa"));
    runner.switch_distribution(executable()).unwrap();
    assert_eq!(runner.engine(), "quickjs-ng");
    assert!(text(&runner.layout(320., 240.).unwrap()).contains("from Boa"));
    assert!(text(&original).contains("from QuickJS"));
}

use lavacat_jsrunner::{
    Cursor, Input, KeyAction, KeyInput, Modifiers, Navigation, Pointer, PointerPhase,
};

fn nav(html: &str) -> Navigation {
    Navigation {
        html: html.into(),
        base_url: "https://example.test/path/landing".into(),
        secure: true,
        viewport: [400., 300.],
    }
}
fn pointer(phase: PointerPhase) -> Input {
    Input::Pointer(
        phase,
        Pointer {
            client: [14., 15.],
            ..Default::default()
        },
    )
}
fn key(serial: u64, name: &str, action: KeyAction) -> Input {
    Input::Key(KeyInput {
        serial,
        key: name.to_string(),
        code: format!("Key{}", name.to_ascii_uppercase()),
        down: true,
        repeat: false,
        modifiers: Modifiers {
            ctrl: !matches!(action, KeyAction::None),
            ..Default::default()
        },
        action,
    })
}
fn wheel(pixels: f32) -> Input {
    Input::Wheel {
        at: Pointer {
            client: [14., 15.],
            ..Default::default()
        },
        delta: [0., f64::from(pixels)],
        lines: false,
        pixels,
    }
}

#[test]
fn browser_runs_html_lifecycle_and_cancelable_input_in_each_distribution() {
    for path in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let mut runner = launch(path, 12);
        let opened=runner.open_page(nav(r#"
        <title>Runner</title><link rel=icon href="logo.ico">
        <style>body {margin:0} a{display:block;width:200px;height:60px}</style>
        <a href='next' id=link>start</a><div id=msg></div>
        <script>
        var el=document.getElementById('msg');
        var link=document.getElementById('link');
        document.addEventListener('DOMContentLoaded',()=>el.textContent='DOM');
        document.addEventListener('load',()=>el.textContent+='-load');
        document.addEventListener('wheel',e=>{if(e.deltaY===10)e.preventDefault()});
        document.addEventListener('keydown',e=>{
            if(e.key==='b' && e.code==='KeyB') { e.preventDefault(); el.textContent='KeyB'; }
        });
        link.addEventListener('click',e=>{
            e.preventDefault();
            el.textContent='clicked'+e.clientX;
            PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable().then(ok=>el.textContent='available'+ok);
        });
        </script>"#)).unwrap();
        assert_eq!(opened.effects.title.as_deref(), Some("Runner"));
        assert_eq!(
            opened.effects.favicon.as_deref(),
            Some("https://example.test/path/logo.ico")
        );
        assert_eq!(opened.effects.script_errors, 0);
        assert!(text(opened.frame.as_ref().unwrap()).contains("DOM-load"));
        let effects = runner
            .turn(vec![pointer(PointerPhase::Move), wheel(10.), wheel(8.)])
            .unwrap();
        assert!(effects.frame.is_none());
        assert_eq!(effects.effects.cursor, Some(Cursor::Link));
        assert_eq!(effects.effects.scroll_by, 8.);
        let mut click = runner
            .turn(vec![pointer(PointerPhase::Down), pointer(PointerPhase::Up)])
            .unwrap();
        assert!(click.effects.navigate.is_none());
        let req = click.effects.requests.pop().unwrap();
        assert!(req.user_activation);
        assert_eq!(req.operation, lavacat_dom::HostOperation::PlatformAvailable);
        assert!(text(&click.frame.unwrap()).contains("clicked14"));
        let response = runner
            .turn(vec![Input::Complete(lavacat_dom::HostCompletion {
                id: req.id,
                result: Ok("true".into()),
            })])
            .unwrap();
        assert!(text(&response.frame.unwrap()).contains("availabletrue"));
        let update = runner
            .turn(vec![
                key(5, "b", KeyAction::None),
                key(6, "a", KeyAction::SelectAll),
                key(7, "c", KeyAction::Copy),
            ])
            .unwrap();
        assert_eq!(update.effects.keys[0], (5, false, None));
        assert!(
            update.effects.keys[2]
                .2
                .as_deref()
                .unwrap()
                .contains("KeyB")
        );
        assert_eq!(update.effects.script_errors, 0);
        assert!(text(&update.frame.unwrap()).contains("KeyB"));
        assert!(text(opened.frame.as_ref().unwrap()).contains("DOM-load"));
        runner.suspend().unwrap();
        assert!(runner.turn(vec![]).is_err());
        runner.resume().unwrap();
        assert!(runner.turn(vec![Input::Resize([0., 300.])]).is_err());
        let resized = runner.turn(vec![Input::Resize([320., 240.])]).unwrap();
        assert_eq!(resized.frame.unwrap().viewport(), [320., 240.]);
    }
}

#[test]
fn browser_hit_testing_navigation_and_scroll_chaining_are_runner_local() {
    let mut runner = controller();
    let update=runner.open_page(nav(r#"<style>body{margin:0}a{display:block;height:80px}div{height:40px;width:200px;overflow:auto}</style><div><a href="../done">scroll</a></div>"#)).unwrap();
    let frame = update.frame.unwrap();
    let (node, _, _, max) = frame.scroll_areas().next().unwrap();
    assert!(max >= 40.);
    assert_eq!(
        runner
            .turn(vec![pointer(PointerPhase::Down), pointer(PointerPhase::Up)])
            .unwrap()
            .effects
            .navigate
            .as_deref(),
        Some("https://example.test/done")
    );
    let moved = runner.turn(vec![wheel(8.)]).unwrap();
    assert_eq!(moved.effects.scroll_by, 0.);
    assert_eq!(moved.frame.unwrap().scroll_areas().next().unwrap().2, 8.);
    let clamped = runner
        .turn(vec![Input::ScrollContainer(node, max + 100.), wheel(5.)])
        .unwrap();
    assert_eq!(clamped.frame.unwrap().scroll_areas().next().unwrap().2, max);
    assert_eq!(clamped.effects.scroll_by, 5.);
    let canceled = runner
        .turn(vec![
            pointer(PointerPhase::Down),
            Input::CancelPointer,
            pointer(PointerPhase::Up),
        ])
        .unwrap();
    assert_eq!(canceled.effects.navigate, None);
}

#[test]
fn browser_filters_non_anonymous_media_and_icon_candidates_before_dispatch() {
    let mut runner = controller();
    let update = runner
        .open_page(nav(
            "<link rel=icon href='https://name@example.test/icon.ico'>\
         <audio><source src='https://name@example.test/first.ogg'>\
         <source src='second.ogg'></audio>",
        ))
        .unwrap();
    assert!(update.effects.favicon.is_none());
    let media = update.effects.media.unwrap();
    assert_eq!(media.len(), 1);
    assert!(media[0].specified);
    assert_eq!(media[0].urls, ["https://example.test/path/second.ogg"]);
    runner.heartbeat().unwrap();
}

#[test]
fn browser_media_state_and_completions_precede_the_next_task() {
    let mut runner = controller();
    let update = runner
        .open_page(nav(
            r#"<div id=status>before</div><video id=v src='clip.mp4'></video>
      <script>
        var v = document.getElementById('v'), status = document.getElementById('status');
        v.addEventListener('loadedmetadata',()=>status.textContent=String(v.videoWidth));
        v.addEventListener('play',()=>status.textContent+='play');
        v.play().then(()=>status.textContent+='done');
      </script>"#,
        ))
        .unwrap();
    let element = &update.effects.media.as_ref().unwrap()[0];
    assert_eq!(element.urls, ["https://example.test/path/clip.mp4"]);
    let request = &update.effects.requests[0];
    assert_eq!(request.operation, lavacat_dom::HostOperation::Media);
    assert!(!request.user_activation);
    let media = |event: Option<&str>| {
        Input::Media(lavacat_page::media::MediaTask {
            node: element.node,
            json: r#"{"videoWidth":160,"videoHeight":90}"#.into(),
            event: event.map(String::from),
            size: Some([160, 90]),
            show_frame: true,
        })
    };
    let out = runner
        .turn(vec![
            media(Some("loadedmetadata")),
            Input::Complete(lavacat_dom::HostCompletion {
                id: request.id,
                result: Ok("null".into()),
            }),
            media(Some("play")),
        ])
        .unwrap();
    assert!(text(&out.frame.unwrap()).contains("160doneplay"));
    assert!(runner.turn(vec![media(None)]).unwrap().frame.is_none());
}

#[test]
fn browser_recovers_external_scripts_offline_and_switches_only_after_render_acceptance() {
    use std::io::{Read, Write};
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/page", socket.local_addr().unwrap());
    let host = std::thread::spawn(move || {
        let (mut stream, _) = socket.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut bytes = [0; 1024];
        let n = stream.read(&mut bytes).unwrap();
        assert!(String::from_utf8_lossy(&bytes[..n]).starts_with("GET /app.js "));
        let source = r#"
           window.count=0;
           var label=document.getElementById('out');
           document.addEventListener('keydown', e => {
               if(e.key==='f') throw Error('contained');
               count++;
               label.textContent='count'+count;
           });
           PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable();
        "#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            source.len(),
            source
        )
        .unwrap();
    });
    let mut runner = controller();
    let mut source = nav("<p id=out>start</p><script src='app.js'></script>");
    source.base_url = url;
    let opened = runner.open_page(source).unwrap();
    assert_eq!(opened.effects.requests.len(), 1);
    host.join().unwrap(); // the original server is now offline
    let press = |r: &mut RunnerController| {
        r.turn(vec![key(1, "x", KeyAction::None)])
            .unwrap()
            .frame
            .unwrap()
    };
    assert!(text(&press(&mut runner)).contains("count1"));
    assert!(runner.checkpoint_bytes() > 0);
    let pid = runner.process_id();
    runner.terminate();
    let recovered = runner.recover_page().unwrap();
    assert!(recovered.effects.requests.is_empty());
    assert_ne!(runner.process_id(), pid);
    assert!(text(&recovered.frame.unwrap()).contains("count1"));
    assert!(text(&press(&mut runner)).contains("count2"));
    let pid = runner.process_id();
    let boa = env!("CARGO_BIN_EXE_lavacat-jsrunner-boa");
    assert!(
        runner
            .switch_page(boa, |name, frame| {
                assert_eq!(name, "boa");
                assert!(text(frame).contains("count2"));
                false
            })
            .is_err()
    );
    assert_eq!(runner.process_id(), pid);
    assert!(text(&press(&mut runner)).contains("count3"));
    let switched = runner
        .switch_page(boa, |_, frame| text(frame).contains("count3"))
        .unwrap();
    assert!(switched.effects.requests.is_empty());
    assert_eq!(runner.engine(), "boa");
    assert_ne!(runner.process_id(), pid);
    assert!(text(&switched.frame.unwrap()).contains("count3"));
    assert!(
        text(&press(&mut runner)).contains("count1"),
        "new realm starts from original script values"
    );
    assert!(text(&opened.frame.unwrap()).contains("start"));
}

#[test]
fn equally_sized_navigations_keep_separate_scripts_and_retained_frames() {
    let mut runner = controller();
    let mut readers = Vec::new();
    for label in ["first", "later"] {
        let html = format!(
            "<p id=out>waiting</p><script>document.addEventListener('keydown', () => \
             document.getElementById('out').textContent = '{label}')</script>"
        );
        runner.open_page(nav(&html)).unwrap();
        runner.terminate();
        runner.recover_page().unwrap();
        let update = runner.turn(vec![key(1, "x", KeyAction::None)]).unwrap();
        let frame = update.frame.unwrap();
        assert!(text(&frame).contains(label));
        readers.push(frame);
    }
    drop(runner);
    assert!(text(&readers[0]).contains("first"));
    assert!(text(&readers[1]).contains("later"));
}

#[test]
fn browser_restores_scroll_selection_and_media_without_replaying_events() {
    let mut runner = controller();
    let opened=runner.open_page(nav(r#"
        <style>div {height:50px;overflow:auto} p {height:150px}</style>
        <div><p>keep this</p></div><video id=movie></video><span id=out>initial</span>
        <script>
        var m = document.getElementById('movie');
        var label=document.getElementById('out');
        m.addEventListener('loadedmetadata',()=>label.textContent+='-once');
        document.addEventListener('keydown',e=>{if(e.key==='v')label.textContent='width'+m.videoWidth});
        </script>"#)).unwrap();
    let node = opened.effects.media.as_ref().unwrap()[0].node;
    let area = opened.frame.unwrap().scroll_areas().next().unwrap().0;
    runner
        .turn(vec![
            Input::ScrollContainer(area, 28.),
            Input::Media(lavacat_page::media::MediaTask {
                node,
                json: r#"{"videoWidth":200}"#.into(),
                event: Some("loadedmetadata".into()),
                size: Some([200, 90]),
                show_frame: true,
            }),
            key(1, "a", KeyAction::SelectAll),
        ])
        .unwrap();
    runner.terminate();
    let frame = runner.recover_page().unwrap().frame.unwrap();
    assert_eq!(frame.scroll_areas().next().unwrap().2, 28.);
    assert_eq!(text(&frame).matches("-once").count(), 1);
    let copy = runner.turn(vec![key(2, "c", KeyAction::Copy)]).unwrap();
    assert!(
        copy.effects.keys[0]
            .2
            .as_deref()
            .unwrap()
            .contains("keep this")
    );
    let out = runner.turn(vec![key(3, "v", KeyAction::None)]).unwrap();
    assert!(text(&out.frame.unwrap()).contains("width200"));
}

#[test]
fn browser_hang_recovers_from_the_previous_task_boundary() {
    let mut runner = launch(executable(), 2);
    runner
        .open_page(nav(r#"
        <div id=out>first</div><script>
        document.addEventListener('keydown',e=>{
          document.getElementById('out').textContent=e.key;
          if(e.key==='bad'){for (;;) {}}
        });
        </script>"#))
        .unwrap();
    runner.turn(vec![key(1, "good", KeyAction::None)]).unwrap();
    assert!(runner.turn(vec![key(2, "bad", KeyAction::None)]).is_err());
    assert!(runner.process_id().is_none());
    let frame = runner.recover_page().unwrap().frame.unwrap();
    assert!(text(&frame).contains("good"));
    assert!(!text(&frame).contains("bad"));
    assert_eq!(runner.limit_exits(), Default::default());
}

#[test]
fn background_tabs_consolidate_in_separate_arenas_and_resume_independently() {
    use lavacat_jsrunner::BackgroundPool;
    let mut pool = BackgroundPool::with_isolation(executable(), Duration::from_secs(10), policy());
    assert!(pool.is_empty());
    let mut first = controller();
    let opened=first.open_page(nav("<p id=m>first</p><script>var counter=0; document.addEventListener('keydown',()=>document.getElementById('m').textContent='a'+(++counter))</script>")).unwrap();
    let usage = first.usage().unwrap();
    assert_eq!(usage.documents, 1);
    assert_eq!(usage.retained_frames, 1);
    assert!(usage.asset_bytes > 0);
    drop(opened);
    let _ = first.turn(vec![key(1, "x", KeyAction::None)]).unwrap();
    assert_eq!(first.usage().unwrap().retained_frames, 0);
    pool.park(1, &mut first).unwrap();
    assert!(first.process_id().is_none());
    let pid = pool.process_id().unwrap();
    let mut second = controller();
    second.open_page(nav("<p id=m>second</p>")).unwrap();
    assert!(pool.park(1, &mut second).is_err());
    assert!(second.heartbeat().is_ok());
    pool.park(2, &mut second).unwrap();
    assert_eq!(pool.process_id(), Some(pid));
    assert_eq!(pool.usage().unwrap().documents, 2);
    assert_eq!(pool.usage().unwrap().frames, 0);
    assert!(pool.promote(3).is_err());
    let (mut active, update) = pool.promote(1).unwrap();
    assert_ne!(active.process_id(), Some(pid));
    assert_eq!(pool.usage().unwrap().documents, 1);
    assert!(text(&update.frame.unwrap()).contains("a1"));
    assert!(
        text(
            &active
                .turn(vec![key(2, "z", KeyAction::None)])
                .unwrap()
                .frame
                .unwrap()
        )
        .contains("a2")
    );
    let (last, update) = pool.promote(2).unwrap();
    assert_eq!(last.process_id(), Some(pid));
    assert!(text(&update.frame.unwrap()).contains("second"));
    assert!(pool.is_empty() && pool.process_id().is_none());
}

#[test]
fn pool_rebuilds_after_memory_pressure_and_rejects_overflow_without_losing_a_tab() {
    use lavacat_jsrunner::{BackgroundPool, MAX_BACKGROUND_PAGES};
    let mut pool = BackgroundPool::with_isolation(executable(), Duration::from_secs(10), policy());
    for id in 0..MAX_BACKGROUND_PAGES as u64 {
        let mut page = controller();
        page.open_page(nav(&format!("<p>tab{id}</p>"))).unwrap();
        pool.park(id, &mut page).unwrap();
    }
    let mut extra = controller();
    extra.open_page(nav("<p>extra</p>")).unwrap();
    assert!(pool.park(10, &mut extra).is_err());
    extra.heartbeat().unwrap();
    let before = pool.process_id();
    pool.release();
    assert!(pool.process_id().is_none());
    assert_eq!(pool.usage().unwrap().documents, MAX_BACKGROUND_PAGES);
    assert_ne!(pool.process_id(), before);
    assert!(!pool.remove(123));
    assert!(pool.remove(0));
    assert_eq!(pool.len(), MAX_BACKGROUND_PAGES - 1);
    pool.release();
    let (_, update) = pool.promote(1).unwrap();
    assert!(text(&update.frame.unwrap()).contains("tab1"));
    let mut unavailable = BackgroundPool::with_isolation(
        "not-a-real-lavacat-runner",
        Duration::from_secs(2),
        policy(),
    );
    assert!(unavailable.park(12, &mut extra).is_err());
    assert!(extra.turn(vec![]).is_ok());
}

#[test]
fn installed_packages_check_digest_identity_version_and_capabilities() {
    use lavacat_jsrunner::{Mode, discover};
    use std::{fs, process::Command};
    let root = std::env::temp_dir().join(format!(
        "lavacat-package-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let dir = root.join("runners");
    fs::create_dir_all(&dir).unwrap();
    let name = format!("lavacat-jsrunner-test{}", std::env::consts::EXE_SUFFIX);
    let bin = dir.join(&name);
    let sidecar = dir.join(format!("{name}.runner.json"));
    fs::copy(executable(), &bin).unwrap();
    let output = Command::new(&bin).arg("--manifest").output().unwrap();
    assert!(output.status.success());
    fs::write(&sidecar, &output.stdout).unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut catalog = discover(&root, Mode::Interactive).unwrap();
    let package = catalog.pop().unwrap();
    assert_eq!(package.engine(), "quickjs-ng");
    assert_eq!(package.mode(), Mode::Interactive);
    assert_eq!(package.version(), env!("CARGO_PKG_VERSION"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("linux-isolated"));
    package
        .start_with_isolation(Duration::from_secs(10), policy())
        .unwrap()
        .heartbeat()
        .unwrap();
    json["version"] = "2.0.0".into();
    fs::write(&sidecar, json.to_string()).unwrap();
    assert!(package.start(Duration::from_secs(10)).is_err());
    json["capabilities"] = serde_json::json!(["page-v1"]);
    fs::write(&sidecar, json.to_string()).unwrap();
    assert!(discover(&root, Mode::Interactive).is_err());
    assert!(RunnerController::spawn(&bin, Duration::from_secs(10)).is_err());
    fs::write(&sidecar, &output.stdout).unwrap();
    fs::write(&bin, b"partial update").unwrap();
    assert!(discover(&root, Mode::Interactive).is_err());
    assert!(package.start(Duration::from_secs(10)).is_err());
    fs::remove_file(&sidecar).unwrap();
    assert!(RunnerController::spawn(&bin, Duration::from_secs(10)).is_err());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn browser_issues_anonymous_typed_resources_only_during_open() {
    use lavacat_jsrunner::ResourceBroker;
    use lavacat_network::{Destination, Method, NetworkError, NetworkFetcher, Request, Response};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct BrowserOnly(Mutex<Vec<(String, Destination)>>);
    impl NetworkFetcher for BrowserOnly {
        fn fetch(&self, _: &Request) -> Result<Response, NetworkError> {
            panic!("an untyped request was sent to the browser");
        }

        fn fetch_resource(
            &self,
            req: &Request,
            destination: Destination,
        ) -> Result<Response, NetworkError> {
            assert_eq!(req.method, Method::Get);
            assert!(req.headers.is_empty());
            let path = req.url.strip_prefix("https://example.test/path/").unwrap();
            self.0.lock().unwrap().push((path.to_owned(), destination));
            let body: &[u8] = match (path, destination) {
                ("app.css", Destination::Style) => {
                    b"@font-face {font-family: Probe; src:url(probe.ttf)}"
                }
                ("app.js", Destination::Script) => {
                    b"document.getElementById('out').textContent='from-browser';"
                }
                ("probe.ttf", Destination::Font) => {
                    include_bytes!("../../lavacat-text/tests/data/SpaceMono-Regular.ttf")
                }
                ("broken.png", Destination::Image) => b"",
                _ => return Err(NetworkError::Transport),
            };
            Ok(Response {
                final_url: req.url.clone(),
                status: 200,
                headers: vec![("Set-Cookie".into(), "private".into())],
                body: body.to_vec(),
            })
        }
    }

    let transport = Arc::new(BrowserOnly::default());
    let broker = ResourceBroker::with_fetcher(transport.clone()).unwrap();
    for engine in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        transport.0.lock().unwrap().clear();
        let mut runner = launch(engine, 10);
        let navigation = nav(r#"
            <link rel="stylesheet" href="app.css">
            <p id="out">before</p>
            <img src="broken.png">
            <img src="file:///not-a-network-resource">
            <script src="https://user:pw@example.test/path/forbidden.js"></script>
            <script src="app.js"></script>
        "#);
        let opened = runner.open_page_with_broker(navigation, &broker).unwrap();
        assert!(text(&opened.frame.unwrap()).contains("from-browser"));
        runner.terminate();
        let restored = runner.recover_page().unwrap();
        assert!(text(&restored.frame.unwrap()).contains("from-browser"));
        assert_eq!(
            *transport.0.lock().unwrap(),
            [
                ("app.css".into(), Destination::Style),
                ("broken.png".into(), Destination::Image),
                ("app.js".into(), Destination::Script),
                ("probe.ttf".into(), Destination::Font),
            ]
        );
    }
}

#[test]
fn only_registered_fonts_survive_navigation_within_one_document_origin() {
    use lavacat_jsrunner::ResourceBroker;
    use lavacat_network::{NetworkError, NetworkFetcher, Request, Response};
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Fonts(Mutex<BTreeMap<String, usize>>);
    impl NetworkFetcher for Fonts {
        fn fetch(&self, req: &Request) -> Result<Response, NetworkError> {
            let name = req.url.rsplit('/').next().unwrap();
            *self.0.lock().unwrap().entry(name.into()).or_default() += 1;
            let mut response = Response {
                final_url: req.url.clone(),
                status: 200,
                headers: vec![],
                body: include_bytes!("../../lavacat-text/tests/data/SpaceMono-Regular.ttf")
                    .to_vec(),
            };
            match name {
                "missing.ttf" => response.status = 404,
                "broken.ttf" => response.body = b"not an sfnt".to_vec(),
                "private.ttf" => response
                    .headers
                    .push(("Cache-Control".into(), "no-store".into())),
                "valid.ttf" => (),
                _ => return Err(NetworkError::Transport),
            }
            Ok(response)
        }
    }

    let transport = Arc::new(Fonts::default());
    let broker = ResourceBroker::with_fetcher(transport.clone()).unwrap();
    let html = r#"
      <style>
        @font-face { font-family: A; src: url(https://example.test/valid.ttf) }
        @font-face { font-family: B; src: url(https://example.test/broken.ttf) }
        @font-face { font-family: C; src: url(https://example.test/missing.ttf) }
        @font-face { font-family: D; src: url(https://example.test/private.ttf) }
        p { font-family: A }
      </style><p>LavaCat 012345</p>"#;
    for (index, (engine, page)) in [
        (executable(), "https://example.test/one"),
        (
            env!("CARGO_BIN_EXE_lavacat-jsrunner-boa"),
            "https://example.test:443/two",
        ),
        (executable(), "https://other.test/three"),
        (executable(), "https://example.test/four"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut runner = launch(engine, 10);
        let mut navigation = nav(html);
        navigation.base_url = page.to_owned();
        let opened = runner.open_page_with_broker(navigation, &broker).unwrap();
        assert!(text(&opened.frame.unwrap()).contains("LavaCat"));
        let hits = transport.0.lock().unwrap();
        assert_eq!(hits["valid.ttf"], [1, 1, 2, 2][index]);
        for name in ["broken.ttf", "missing.ttf", "private.ttf"] {
            assert_eq!(hits[name], index + 1, "{name}");
        }
    }
}
