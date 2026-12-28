//! DOM IR exists only in the runner. The browser retains opaque private bytes.
use crate::{MAX_SNAPSHOT_BYTES, RunnerError, error};
use ipc_channel::ipc::IpcSharedMemory;
use lavacat_dom::{
    Attribute, Document, DocumentTypeData, ElementData, Namespace, NodeId, NodeKind,
    ProcessingInstructionData, QuirksMode,
};

// A bounded, engine-neutral DOM IR. Arena indices and sibling order are retained,
// including detached nodes and template content fragments. JS heap/listeners and
// timers are deliberately outside this first checkpoint ABI.
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub(super) struct DomSnapshot {
    pub nodes: Vec<DomNode>,
    pub mode: u8,
    pub css: String,
}
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub(super) struct DomNode {
    pub kind: u8,
    pub name: String,
    pub namespace: String,
    pub value: String,
    pub extra: String,
    pub attributes: Vec<(String, String, String)>,
    pub children: Vec<u32>,
    pub template: Option<u32>,
}

fn ns(namespace: &Namespace) -> String {
    match namespace {
        Namespace::None => "".into(),
        Namespace::Html => "http://www.w3.org/1999/xhtml".into(),
        Namespace::Svg => "http://www.w3.org/2000/svg".into(),
        Namespace::MathMl => "http://www.w3.org/1998/Math/MathML".into(),
        Namespace::Other(value) => value.clone(),
    }
}
fn parse_ns(value: &str) -> Namespace {
    match value {
        "" => Namespace::None,
        "http://www.w3.org/1999/xhtml" => Namespace::Html,
        "http://www.w3.org/2000/svg" => Namespace::Svg,
        "http://www.w3.org/1998/Math/MathML" => Namespace::MathMl,
        value => Namespace::Other(value.into()),
    }
}
pub(super) fn export(document: &Document, css: String) -> Result<DomSnapshot, RunnerError> {
    if document.node_count() > 100_000 {
        return Err(error("DOM node budget exceeded"));
    }
    let mut nodes = Vec::new();
    for index in 0..document.node_count() {
        let id = NodeId::from_index(index);
        let mut node = DomNode {
            kind: 0,
            name: String::new(),
            namespace: String::new(),
            value: String::new(),
            extra: String::new(),
            attributes: vec![],
            children: document.children(id).map(|id| id.index() as u32).collect(),
            template: document.template_contents(id).map(|id| id.index() as u32),
        };
        match document.node(id).ok_or_else(|| error("invalid arena"))? {
            NodeKind::Document => {}
            NodeKind::Doctype(data) => {
                node.kind = 1;
                node.name = data.name.clone();
                node.value = data.public_id.clone();
                node.extra = data.system_id.clone();
            }
            NodeKind::DocumentFragment => node.kind = 2,
            NodeKind::Element(data) => {
                node.kind = 3;
                node.name = data.name.clone();
                node.namespace = ns(&data.namespace);
                node.attributes = data
                    .attributes
                    .iter()
                    .map(|a| (a.name.clone(), ns(&a.namespace), a.value.clone()))
                    .collect();
            }
            NodeKind::Text(text) => {
                node.kind = 4;
                node.value = text.clone();
            }
            NodeKind::Comment(text) => {
                node.kind = 5;
                node.value = text.clone();
            }
            NodeKind::ProcessingInstruction(data) => {
                node.kind = 6;
                node.name = data.target.clone();
                node.value = data.data.clone();
            }
        }
        nodes.push(node);
    }
    let snapshot = DomSnapshot {
        nodes,
        css,
        mode: match document.quirks_mode() {
            QuirksMode::NoQuirks => 0,
            QuirksMode::Quirks => 1,
            QuirksMode::LimitedQuirks => 2,
        },
    };
    validate(&snapshot)?;
    Ok(snapshot)
}

fn validate(snapshot: &DomSnapshot) -> Result<(), RunnerError> {
    let nodes = &snapshot.nodes;
    if nodes.is_empty() || nodes.len() > 100_000 || nodes[0].kind != 0 || snapshot.mode > 2 {
        return Err(error("invalid DOM IR"));
    }
    let mut bytes = snapshot.css.len();
    let mut parents = vec![0_u8; nodes.len()];
    for (index, node) in nodes.iter().enumerate() {
        if node.kind > 6 || (index > 0 && node.kind == 0) {
            return Err(error("invalid DOM kind"));
        }
        if !matches!(node.kind, 0 | 2 | 3) && (!node.children.is_empty() || node.template.is_some())
        {
            return Err(error("leaf DOM node has children"));
        }
        bytes = bytes.saturating_add(
            node.name.len()
                + node.namespace.len()
                + node.value.len()
                + node.extra.len()
                + 64
                + node.children.len() * 4,
        );
        for (name, namespace, value) in &node.attributes {
            bytes = bytes.saturating_add(name.len() + namespace.len() + value.len() + 72);
        }
        if bytes > MAX_SNAPSHOT_BYTES {
            return Err(error("DOM checkpoint exceeds budget"));
        }
        if node
            .children
            .iter()
            .any(|child| nodes.get(*child as usize).is_some_and(|n| n.kind == 2))
        {
            return Err(error("a fragment cannot be an ordinary DOM child"));
        }
        for child in node.children.iter().copied().chain(node.template) {
            let child = child as usize;
            if child == 0 || child >= nodes.len() || parents[child] != 0 {
                return Err(error("invalid DOM ownership"));
            }
            parents[child] = 1;
        }
        if node
            .template
            .is_some_and(|i| node.kind != 3 || nodes[i as usize].kind != 2)
        {
            return Err(error("invalid template contents"));
        }
    }
    // Check every disconnected arena tree too; invalid/cyclic imports never reach
    // the DOM's unchecked parser insertion method.
    fn visit(
        index: usize,
        nodes: &[DomNode],
        marks: &mut [u8],
        depth: usize,
    ) -> Result<(), RunnerError> {
        if depth > lavacat_dom::MAX_TREE_DEPTH || marks[index] == 1 {
            return Err(error("cyclic or overdeep DOM IR"));
        }
        if marks[index] == 2 {
            return Ok(());
        }
        marks[index] = 1;
        for child in nodes[index]
            .children
            .iter()
            .copied()
            .chain(nodes[index].template)
        {
            visit(child as usize, nodes, marks, depth + 1)?;
        }
        marks[index] = 2;
        Ok(())
    }
    let mut marks = vec![0; nodes.len()];
    for (i, count) in parents.iter().enumerate() {
        if *count == 0 {
            visit(i, nodes, &mut marks, 0)?;
        }
    }
    if marks.iter().any(|mark| *mark != 2) {
        return Err(error("cyclic DOM IR"));
    }
    Ok(())
}
pub(super) fn import(snapshot: &DomSnapshot) -> Result<Document, RunnerError> {
    validate(snapshot)?;
    let mut document = Document::new();
    for node in snapshot.nodes.iter().skip(1) {
        let kind = match node.kind {
            1 => NodeKind::Doctype(DocumentTypeData {
                name: node.name.clone(),
                public_id: node.value.clone(),
                system_id: node.extra.clone(),
            }),
            2 => NodeKind::DocumentFragment,
            3 => NodeKind::Element(ElementData {
                name: node.name.clone(),
                namespace: parse_ns(&node.namespace),
                attributes: node
                    .attributes
                    .iter()
                    .map(|(name, ns, value)| Attribute {
                        name: name.clone(),
                        namespace: parse_ns(ns),
                        value: value.clone(),
                    })
                    .collect(),
            }),
            4 => NodeKind::Text(node.value.clone()),
            5 => NodeKind::Comment(node.value.clone()),
            6 => NodeKind::ProcessingInstruction(ProcessingInstructionData {
                target: node.name.clone(),
                data: node.value.clone(),
            }),
            _ => return Err(error("invalid DOM kind")),
        };
        document.create_node(kind);
    }
    document.set_quirks_mode(match snapshot.mode {
        1 => QuirksMode::Quirks,
        2 => QuirksMode::LimitedQuirks,
        _ => QuirksMode::NoQuirks,
    });
    for (index, node) in snapshot.nodes.iter().enumerate() {
        let parent = NodeId::from_index(index);
        for child in &node.children {
            document.insert_node(NodeId::from_index(*child as usize), parent, None);
        }
        if let Some(template) = node.template {
            document.set_template_contents(parent, NodeId::from_index(template as usize));
        }
    }
    Ok(document)
}

pub(super) fn archive(snapshot: &DomSnapshot) -> Result<IpcSharedMemory, RunnerError> {
    let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(snapshot).map_err(error)?;
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(error("DOM checkpoint exceeds budget"));
    }
    Ok(IpcSharedMemory::from_bytes(&bytes))
}

pub(super) fn decode(bytes: &[u8]) -> Result<DomSnapshot, RunnerError> {
    if bytes.is_empty() || bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(error("invalid DOM checkpoint size"));
    }
    rkyv::from_bytes::<DomSnapshot, rkyv::rancor::Error>(bytes).map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_checkpoint_bytes() {
        assert!(decode(&[]).is_err());
        assert!(decode(&[255; 64]).is_err());
        assert!(decode(&vec![0; MAX_SNAPSHOT_BYTES + 1]).is_err());
        let snapshot = export(&Document::new(), "body{}".into()).unwrap();
        let mapping = archive(&snapshot).unwrap();
        assert_eq!(snapshot, decode(&mapping).unwrap());
        assert!(decode(&mapping[..mapping.len() - 1]).is_err());
    }
}
