//! Keep JS functions in this realm. Only bounded strings, IDs and error names
//! cross the HTML task boundary. No script is evaluated from a host response.
use lavacat_dom::{
    HostOperation, JsrtGate, Namespace, NodeId, NodeKind, ScriptError, ScriptErrorKind,
};
use rquickjs::{Context, Function, Persistent};

pub(super) type Receiver = Persistent<Function<'static>>;

pub(super) fn install(context: &Context, gate: &JsrtGate) -> rquickjs::Result<Receiver> {
    context.with(|ctx| {
        let queue = gate.clone();
        let submit = Function::new(ctx.clone(), move |op: String, payload: String| -> u32 {
            let operation = match op.as_str() {
                "create" => HostOperation::CreateCredential,
                "get" => HostOperation::GetCredential,
                "uvpaa" => HostOperation::PlatformAvailable,
                "abort" => HostOperation::Abort,
                "media" => HostOperation::Media,
                _ => return 0,
            };
            queue.request(operation, payload).unwrap_or(0)
        })?;
        let tree = gate.clone();
        let name = Function::new(ctx.clone(), move |id: u32| -> Option<String> {
            let doc = tree.document().ok()?;
            match doc.node(NodeId::from_index(id as usize))? {
                NodeKind::Element(element) if element.namespace == Namespace::Html => {
                    Some(element.name.clone())
                }
                _ => None,
            }
        })?;
        let init: Function = ctx.eval(lavacat_dom::HOST_BINDINGS)?;
        let receive: Function = init.call((submit, name, gate.is_secure_context()))?;
        Ok(Persistent::save(&ctx, receive))
    })
}

pub(super) fn receive(
    context: &Context,
    receiver: &Option<Receiver>,
    id: u32,
    payload: &str,
    failure: &str,
    node: usize,
) -> Result<(), ScriptError> {
    let Some(callback) = receiver else {
        return Ok(());
    };
    context.with(|ctx| {
        let result: rquickjs::Result<()> = callback
            .clone()
            .restore(&ctx)
            .and_then(|f| f.call((id, payload, failure, node as i64)));
        result.map_err(|err| {
            if err.is_exception() {
                ctx.catch();
            }
            ScriptError::new(ScriptErrorKind::Runtime, "host task failed")
        })
    })
}

pub(super) fn recovery(
    context: &Context,
    receiver: &Option<Receiver>,
    action: &str,
    data: &str,
) -> Result<String, ScriptError> {
    let Some(callback) = receiver else {
        return Ok("{}".into());
    };
    context.with(|ctx| {
        let result: rquickjs::Result<Option<String>> = callback
            .clone()
            .restore(&ctx)
            .and_then(|f| f.call((0, data, "", 0, action)));
        result.map(|s| s.unwrap_or_default()).map_err(|err| {
            if err.is_exception() {
                ctx.catch();
            }
            ScriptError::new(ScriptErrorKind::Runtime, "execution checkpoint failed")
        })
    })
}
