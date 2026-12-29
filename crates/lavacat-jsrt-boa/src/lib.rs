//! Boa adapter for the common DOM and HTML §8 task pump. Each document gets
//! a private realm. The caller sees no Boa values, objects or handles.
#![forbid(unsafe_code)]

use boa_engine::{
    Context, JsData, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction,
    Source,
    object::{FunctionObjectBuilder, ObjectInitializer, builtins::JsArray},
    property::Attribute,
};
use boa_gc::{Finalize, Trace};
use lavacat_dom::{
    DOM_BINDINGS, Document, DomRegistry, Event, HOST_BINDINGS, HostCompletion, HostOperation,
    JsrtError, JsrtGate, JsrtListener, JsrtRuntime, JsrtScope, JsrtTimerCallback, ListenerHandle,
    ListenerInvocation, ListenerOutcome, Namespace, NodeId, NodeKind, ScriptError, ScriptErrorKind,
    ScriptHost,
};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

/// Construct a Boa realm bound to the page's authoritative DOM (HTML §8.1.4).
pub fn runtime(document: Rc<RefCell<Document>>) -> JsrtRuntime {
    JsrtRuntime::from_shared(document, Box::<Host>::default())
}

#[derive(Default)]
struct Host {
    receiver: Option<JsObject>,
    context: Rc<RefCell<Context>>,
}

// SAFETY: neither field owns a Boa GC allocation. The gate owns Rust DOM
// state and native callbacks containing only a function index and Weak peer.
// The independent strong Context root and receiver live in Host.
#[derive(Trace, Finalize, JsData)]
struct State {
    #[unsafe_ignore_trace]
    gate: JsrtGate,
    #[unsafe_ignore_trace]
    peer: Weak<RefCell<Context>>,
}

fn failure(e: impl std::fmt::Display) -> ScriptError {
    ScriptError::new(ScriptErrorKind::Runtime, e.to_string())
}
fn binding_error(e: JsrtError) -> JsError {
    JsNativeError::typ().with_message(e.to_string()).into()
}
fn selector_error(error: JsrtError) -> JsError {
    match error {
        JsrtError::Binding(lavacat_dom::BindingError::InvalidArgument) => JsNativeError::syntax()
            .with_message("invalid selector")
            .into(),
        other => binding_error(other),
    }
}
fn invalid() -> JsError {
    JsNativeError::typ()
        .with_message("Invalid DOM binding input")
        .into()
}
fn number(args: &[JsValue], i: usize) -> JsResult<u32> {
    let n = args
        .get(i)
        .and_then(JsValue::as_number)
        .ok_or_else(invalid)?;
    if n.fract() != 0. || !(0.0..=f64::from(u32::MAX)).contains(&n) {
        return Err(invalid());
    }
    Ok(n as u32)
}
fn string(args: &[JsValue], i: usize) -> JsResult<String> {
    args.get(i)
        .and_then(JsValue::as_string)
        .map(JsString::to_std_string_lossy)
        .ok_or_else(invalid)
}
fn text(s: &str) -> JsValue {
    JsString::from(s).into()
}
fn node_value(node: NodeId) -> JsValue {
    (node.index() as u32).into()
}
fn optional<T>(value: Option<T>, f: impl FnOnce(T) -> JsValue) -> JsValue {
    value.map_or_else(JsValue::undefined, f)
}
fn call(ctx: &mut Context, name: &str, args: &[JsValue]) -> JsResult<JsValue> {
    let f = ctx.global_object().get(JsString::from(name), ctx)?;
    f.as_callable()
        .ok_or_else(invalid)?
        .call(&JsValue::undefined(), args, ctx)
}

const FUNCTIONS: &[&str] = &[
    "create_element",
    "append_child",
    "remove",
    "text_content",
    "set_text_content",
    "get_attribute",
    "set_attribute",
    "class_list_add",
    "class_list_remove",
    "class_list_contains",
    "class_list_toggle",
    "get_elements_by_tag_name",
    "document_element",
    "get_element_by_id",
    "query_selector",
    "query_selector_all",
    "get_computed_style",
    "add_event_listener",
    "remove_event_listener",
    "dispatch",
    "event_time",
    "set_timeout",
    "set_interval",
    "clear_timeout",
    "write",
];

impl Host {
    fn install(&mut self, gate: &JsrtGate) -> JsResult<()> {
        let ctx = &mut *self.context.borrow_mut();
        ctx.insert_data(State {
            gate: gate.clone(),
            peer: Rc::downgrade(&self.context),
        });
        for &op in FUNCTIONS {
            ctx.register_global_builtin_callable(
                JsString::from(format!("__dom_{op}")),
                0,
                NativeFunction::from_copy_closure(move |_, args, ctx| binding(op, args, ctx)),
            )?;
        }
        ctx.eval(Source::from_bytes(DOM_BINDINGS))?;
        let installer = ctx.eval(Source::from_bytes(HOST_BINDINGS))?;
        let private = |op| {
            FunctionObjectBuilder::new(
                ctx.realm(),
                NativeFunction::from_copy_closure(move |_, args, ctx| binding(op, args, ctx)),
            )
            .build()
            .into()
        };
        let receiver = installer.as_callable().ok_or_else(invalid)?.call(
            &JsValue::undefined(),
            &[
                private("submit"),
                private("element_name"),
                gate.is_secure_context().into(),
            ],
            ctx,
        )?;
        self.receiver = Some(receiver.as_callable().ok_or_else(invalid)?.clone());
        Ok(())
    }

    fn recovery(&mut self, action: &str, data: &str) -> Result<String, ScriptError> {
        let Some(receiver) = &self.receiver else {
            return Ok("{}".into());
        };
        let result = receiver
            .call(
                &JsValue::undefined(),
                &[0.into(), text(data), text(""), 0.into(), text(action)],
                &mut self.context.borrow_mut(),
            )
            .map_err(failure)?;
        Ok(result
            .as_string()
            .map(JsString::to_std_string_lossy)
            .unwrap_or_default())
    }

    fn receive(
        &mut self,
        id: u32,
        json: &str,
        error: &str,
        node: usize,
    ) -> Result<(), ScriptError> {
        if let Some(receiver) = &self.receiver {
            receiver
                .call(
                    &JsValue::undefined(),
                    &[id.into(), text(json), text(error), (node as u32).into()],
                    &mut self.context.borrow_mut(),
                )
                .map_err(failure)?;
        }
        Ok(())
    }
}

impl ScriptHost for Host {
    fn eval(&mut self, gate: &JsrtGate, source: &str, name: &str) -> Result<(), ScriptError> {
        if self.receiver.is_none() {
            self.install(gate).map_err(failure)?;
        }
        let result = call(
            &mut self.context.borrow_mut(),
            "__dom_eval",
            &[text(source), text(name)],
        )
        .map_err(failure)?;
        if let Some(value) = result.as_string() {
            let payload = value.to_std_string_lossy();
            let (kind, message) = payload
                .split_once('\u{1f}')
                .unwrap_or(("runtime", &payload));
            return Err(ScriptError::new(
                if kind == "syntax" {
                    ScriptErrorKind::Syntax
                } else {
                    ScriptErrorKind::Runtime
                },
                message,
            ));
        }
        Ok(())
    }

    fn complete(&mut self, completion: HostCompletion) -> Result<(), ScriptError> {
        match completion.result {
            Ok(payload) => self.receive(completion.id, &payload, "", 0),
            Err(err) => self.receive(completion.id, "", &format!("{err:?}"), 0),
        }
    }
    fn update_media(&mut self, node: NodeId, json: &str) -> Result<(), ScriptError> {
        self.receive(0, json, "", node.index())
    }
    fn save_globals(&mut self) -> Result<String, ScriptError> {
        self.recovery("save", "")
    }
    fn restore_globals(&mut self, data: &str) -> Result<(), ScriptError> {
        self.recovery("restore", data).map(drop)
    }
    fn run_microtasks(&mut self, _: &JsrtGate) -> Result<(), ScriptError> {
        self.context.borrow_mut().run_jobs();
        Ok(())
    }
}

fn binding(op: &str, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let state = ctx.get_data::<State>().ok_or_else(invalid)?;
    let gate = &state.gate.clone();
    let peer = state.peer.clone();
    let node = |i| number(args, i).map(|n| NodeId::from_index(n as usize));
    let string = |i| string(args, i);
    let boolean = |i: usize| {
        args.get(i)
            .and_then(JsValue::as_boolean)
            .ok_or_else(invalid)
    };
    let registry = DomRegistry;
    let optional_node = |id| optional(id, node_value);
    let optional_text = |value| optional(value, |s: String| text(&s));
    match op {
        "create_element" => {
            return registry
                .create_element(gate, &string(0)?)
                .map(node_value)
                .map_err(binding_error);
        }
        "append_child" => registry.append_child(gate, node(0)?, node(1)?),
        "remove" => registry.remove(gate, node(0)?),
        "text_content" => {
            return registry
                .text_content(gate, node(0)?)
                .map(optional_text)
                .map_err(binding_error);
        }
        "set_text_content" => registry.set_text_content(gate, node(0)?, &string(1)?),
        "get_attribute" => {
            return registry
                .get_attribute(gate, node(0)?, &string(1)?)
                .map(optional_text)
                .map_err(binding_error);
        }
        "set_attribute" => registry.set_attribute(gate, node(0)?, &string(1)?, &string(2)?),
        "class_list_add" | "class_list_remove" => {
            let tokens = (1..args.len()).map(string).collect::<JsResult<Vec<_>>>()?;
            let tokens = tokens.iter().map(String::as_str).collect::<Vec<_>>();
            if op == "class_list_add" {
                registry.class_list_add(gate, node(0)?, &tokens)
            } else {
                registry.class_list_remove(gate, node(0)?, &tokens)
            }
        }
        "class_list_contains" => {
            return registry
                .class_list_contains(gate, node(0)?, &string(1)?)
                .map(Into::into)
                .map_err(binding_error);
        }
        "class_list_toggle" => {
            return registry
                .class_list_toggle(gate, node(0)?, &string(1)?)
                .map(Into::into)
                .map_err(binding_error);
        }
        "get_elements_by_tag_name" => {
            let nodes = registry
                .get_elements_by_tag_name(gate, &string(0)?)
                .map_err(binding_error)?;
            return Ok(JsArray::from_iter(nodes.into_iter().map(node_value), ctx).into());
        }
        "document_element" => {
            return registry
                .document_element(gate)
                .map(optional_node)
                .map_err(binding_error);
        }
        "get_element_by_id" => {
            return registry
                .get_element_by_id(gate, &string(0)?)
                .map(optional_node)
                .map_err(binding_error);
        }
        "query_selector" => {
            return registry
                .query_selector(gate, node(0)?, &string(1)?)
                .map(optional_node)
                .map_err(selector_error);
        }
        "query_selector_all" => {
            let nodes = registry
                .query_selector_all(gate, node(0)?, &string(1)?)
                .map_err(selector_error)?;
            return Ok(JsArray::from_iter(nodes.into_iter().map(node_value), ctx).into());
        }
        "get_computed_style" => {
            let properties = registry
                .get_computed_style(gate, node(0)?)
                .map_err(binding_error)?;
            let mut result = ObjectInitializer::new(ctx);
            for (name, value) in properties {
                result.property(
                    JsString::from(name),
                    JsString::from(value),
                    Attribute::all(),
                );
            }
            return Ok(result.build().into());
        }
        "add_event_listener" => {
            let callback = Box::new(Callback {
                peer,
                index: number(args, 2)?,
            });
            return registry
                .add_event_listener(gate, node(0)?, &string(1)?, boolean(3)?, callback)
                .map(|h| h.as_u32().into())
                .map_err(binding_error);
        }
        "remove_event_listener" => {
            return registry
                .remove_event_listener(gate, node(0)?, ListenerHandle::from_u32(number(args, 1)?))
                .map(Into::into)
                .map_err(binding_error);
        }
        "event_time" => return Ok(gate.event_time_stamp().into()),
        "dispatch" => {
            let event = &mut Event::new(string(1)?, boolean(2)?, boolean(3)?);
            let scope = Scope(RefCell::new(ctx));
            return registry
                .dispatch_event(gate, Some(&scope), node(0)?, event)
                .map(Into::into)
                .map_err(binding_error);
        }
        "set_timeout" | "set_interval" => {
            let callback = Box::new(Callback {
                peer,
                index: number(args, 0)?,
            });
            let delay = args
                .get(1)
                .and_then(JsValue::as_number)
                .ok_or_else(invalid)? as u64;
            let result = if op == "set_timeout" {
                gate.set_timeout(callback, delay)
            } else {
                gate.set_interval(callback, delay)
            };
            return result.map(Into::into).map_err(binding_error);
        }
        "clear_timeout" => gate.clear_timeout(number(args, 0)?).map(|_| ()),
        "write" => Ok(()), // Loaded documents have no streaming parser.
        "submit" => {
            let operation = match string(0)?.as_str() {
                "create" => HostOperation::CreateCredential,
                "get" => HostOperation::GetCredential,
                "uvpaa" => HostOperation::PlatformAvailable,
                "abort" => HostOperation::Abort,
                "media" => HostOperation::Media,
                _ => return Err(invalid()),
            };
            return Ok(gate.request(operation, string(1)?).unwrap_or(0).into());
        }
        "element_name" => {
            let doc = gate.document().map_err(binding_error)?;
            return Ok(match doc.node(node(0)?) {
                Some(NodeKind::Element(e)) if e.namespace == Namespace::Html => text(&e.name),
                _ => JsValue::undefined(),
            });
        }
        _ => return Err(invalid()),
    }
    .map_err(binding_error)?;
    Ok(JsValue::undefined())
}

struct Callback {
    peer: Weak<RefCell<Context>>,
    index: u32,
}

fn invoke(ctx: &mut Context, call_data: ListenerInvocation) -> JsResult<ListenerOutcome> {
    let i = call_data;
    let result = call(
        ctx,
        "__invoke_listener",
        &[
            i.fn_index.into(),
            u32::from(i.phase).into(),
            text(&i.type_),
            i.bubbles.into(),
            i.cancelable.into(),
            (i.target_index as u32).into(),
            (i.current_target_index as u32).into(),
            text(i.input_json.as_deref().unwrap_or_default()),
            i.default_prevented.into(),
        ],
    )?;
    let outcome = result.as_object().ok_or_else(invalid)?;
    let mut get = |name: &str| outcome.get(JsString::from(name), ctx);
    Ok(ListenerOutcome {
        error: get("error")?.as_string().map(JsString::to_std_string_lossy),
        prevented: get("prevented")?.to_boolean(),
        stopped: get("stopped")?.to_boolean(),
        immediate: get("immediate")?.to_boolean(),
    })
}

// Nested dispatch from JS reuses the current interpreter entry. Host dispatch
// borrows the realm only for the duration of this callback.
struct Scope<'a>(RefCell<&'a mut Context>);
impl JsrtScope for Scope<'_> {
    fn invoke_listener(&self, i: ListenerInvocation) -> Result<ListenerOutcome, JsrtError> {
        let mut ctx = self
            .0
            .try_borrow_mut()
            .map_err(|_| JsrtError::Reentrant("nested callback"))?;
        invoke(&mut ctx, i).map_err(|e| JsrtError::Script(failure(e)))
    }
}

impl JsrtListener for Callback {
    fn call(
        &mut self,
        _: &JsrtGate,
        scope: Option<&dyn JsrtScope>,
        invocation: &ListenerInvocation,
        event: &mut Event,
    ) -> Result<(), JsrtError> {
        let mut i = invocation.clone();
        i.fn_index = self.index;
        let outcome = if let Some(scope) = scope {
            scope.invoke_listener(i)?
        } else {
            let peer = self
                .peer
                .upgrade()
                .ok_or(JsrtError::Reentrant("expired realm"))?;
            let mut ctx = peer
                .try_borrow_mut()
                .map_err(|_| JsrtError::Reentrant("listener"))?;
            invoke(&mut ctx, i).map_err(|e| JsrtError::Script(failure(e)))?
        };
        if outcome.prevented {
            event.prevent_default()
        }
        if outcome.immediate {
            event.stop_immediate_propagation()
        } else if outcome.stopped {
            event.stop_propagation()
        }
        if let Some(message) = outcome.error {
            return Err(JsrtError::Script(failure(message)));
        }
        Ok(())
    }
}

impl JsrtTimerCallback for Callback {
    fn call(&mut self, _: &JsrtGate) -> Result<(), JsrtError> {
        let peer = self
            .peer
            .upgrade()
            .ok_or(JsrtError::Reentrant("expired realm"))?;
        let mut ctx = peer
            .try_borrow_mut()
            .map_err(|_| JsrtError::Reentrant("timer"))?;
        let result = call(&mut ctx, "__invoke_timer", &[self.index.into()])
            .map_err(|e| JsrtError::Script(failure(e)))?;
        if let Some(error) = result.as_string() {
            return Err(JsrtError::Script(failure(error.to_std_string_lossy())));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn session() -> JsrtRuntime {
        let mut runtime = runtime(Rc::new(RefCell::new(Document::new())));
        runtime.set_secure_context(true);
        runtime
            .eval(
                r#"
            var root = document.createElement('html');
            document.appendChild(root);
            var el = document.createElement('video');
            root.appendChild(el);
            el.setAttribute('id','clip');
        "#,
                "init",
            )
            .unwrap();
        runtime
    }

    #[test]
    fn recovery_restores_only_data_globals_and_matching_timers() {
        let mut initial = session();
        initial
            .eval("window.count=23; setInterval(()=>count++,60000);", "init")
            .unwrap();
        let data = initial.save_state().unwrap();
        let mut replacement = session();
        replacement
            .eval("window.count=0; setInterval(()=>count++,60000);", "init")
            .unwrap();
        replacement.finish_replay(Some(&data)).unwrap();
        replacement
            .eval("if(count!==23)throw Error('lost count')", "restore")
            .unwrap();
        assert!(matches!(
            replacement.pump().unwrap(),
            lavacat_dom::PumpStatus::Waiting(_)
        ));
    }

    #[test]
    fn common_dom_shape_and_nested_dispatch() {
        let mut js = session();
        js.eval(r#"
            if(document.documentElement !== root || document.getElementById('clip') !== el ||
               document.getElementsByTagName('video')[0] !== el || !(el instanceof HTMLVideoElement)) throw Error('wrap');
            el.classList.add('a','b');
            el.classList.remove('a');
            if (el.classList.contains('a') || el.classList.toggle('b')) throw Error('classes');
            var order = '';
            function listen(e) {
              if(e.target!==el || e.currentTarget!==el) throw Error('target');
              order += 'T'; e.preventDefault();
            }
            root.addEventListener('ping',()=>order+='C',true);
            el.addEventListener('ping',listen);
            if(el.dispatchEvent(new Event('ping',{bubbles:true,cancelable:true})) || order!=='CT') throw Error('dispatch');
            el.removeEventListener('ping', listen);
            if(!el.dispatchEvent('ping') || order!=='CTC') throw Error('detach');
            el.textContent='ok';
            if (el.textContent!=='ok') throw Error('content');
            el.remove();
            if (document.getElementById('clip')!==null) throw Error('remove');
        "#,"common-dom").unwrap();
        assert!(js.take_mutated());
    }

    #[test]
    fn timers_microtasks_and_exception_containment_are_realm_local() {
        let mut a = session();
        let mut b = session();
        a.eval(
            r#"
          var seq=''; var timer=setTimeout(()=>seq+='wrong',0); clearTimeout(timer);
          Promise.resolve().then(()=>seq+='promise');
          setTimeout(()=>seq+='timer',0);
        "#,
            "callbacks",
        )
        .unwrap();
        a.pump().unwrap();
        a.eval("if(seq!=='promisetimer') throw Error(seq)", "order")
            .unwrap();
        b.eval(
            "if(typeof seq!=='undefined') throw Error('cross realm')",
            "fresh",
        )
        .unwrap();
        assert!(matches!(
            b.eval("let = ;", "syntax"),
            Err(JsrtError::Script(ScriptError {
                kind: ScriptErrorKind::Syntax,
                ..
            }))
        ));
        assert!(b.eval("throw Error('contained')", "throw").is_err());
        b.eval("el.id='usable'", "after").unwrap();
    }

    #[test]
    fn async_host_receives_activation_data_and_private_error_settlement() {
        let mut js = session();
        js.eval(r#"
            var state='';
            el.addEventListener('click',()=>el.play().then(()=>state='playing'));
            PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable().catch(e=>state=e.name);
        "#,"host").unwrap();
        let request = js.take_requests().pop().unwrap();
        assert_eq!(request.operation, HostOperation::PlatformAvailable);
        assert!(js.complete(HostCompletion {
            id: request.id,
            result: Err(lavacat_dom::HostError::AbortError)
        }));
        js.pump().unwrap();
        js.eval("if(state!=='AbortError')throw Error(state)", "reject")
            .unwrap();
        let node = DomRegistry
            .get_element_by_id(js.gate(), "clip")
            .unwrap()
            .unwrap();
        js.dispatch_user_input(node, &mut Event::new("click", true, true))
            .unwrap();
        let request = js.take_requests().pop().unwrap();
        assert!(request.user_activation && request.operation == HostOperation::Media);
        js.update_media(node, r#"{"videoWidth":320,"paused":false}"#)
            .unwrap();
        assert!(js.complete(HostCompletion {
            id: request.id,
            result: Ok("null".into())
        }));
        js.pump().unwrap();
        js.eval(
            "if(state!=='playing' || el.videoWidth!==320 || el.paused)throw Error(state)",
            "resolve",
        )
        .unwrap();
    }
}
