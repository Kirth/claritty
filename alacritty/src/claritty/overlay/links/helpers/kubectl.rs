//! Output of `kubectl get`, `describe` and `events`.
//!
//! What the text says is understood by [`claritty_core::kube`]. This finds the lines above that
//! matter: the header of a table, or the fields a line of a description is below.

use std::sync::Arc;

use claritty_core::kube::describe::{self, Line, Reference, field, is_address};
use claritty_core::kube::{Argument, Command, Header, Namespace, Resource, Row, Verb};

use super::shell::Kept;
use super::{BlockContext, Helper, Item, ParsedCommand, RowsView};
use crate::claritty::overlay::links::entity::Entity;

pub struct Kubectl;

/// Columns with addresses.
const ADDRESSES: &[&str] = &["IP", "CLUSTER-IP", "EXTERNAL-IP", "INTERNAL-IP"];

/// What a command asked `kubectl` for, if its output is understood.
pub fn parse(command: &ParsedCommand) -> Option<Command> {
    if !command.is_kubectl {
        return None;
    }
    let arguments = command.arguments.iter();
    let arguments = arguments.map(|word| Argument { text: &word.text, opaque: word.opaque });
    let mut parsed = Command::parse(arguments)?;
    // The header may have been dropped, or sorted to another place.
    parsed.no_headers |= command.pipe == Some(Kept::Some);
    // Fields mean nothing without those above.
    let is_whole = command.pipe.is_none_or(|kept| kept == Kept::Start);
    (parsed.prints_rows() || parsed.verb == Verb::Describe && is_whole).then_some(parsed)
}

/// The closest header above a line.
pub fn header(rows: &RowsView<'_>) -> Option<Header> {
    let mut header = None;
    rows.walk_up(&mut |above| {
        if Header::is_likely(above.cell) {
            header = Header::parse(&(above.text)());
        }
        header.is_none()
    });
    header
}

/// The resource a line of output is about, and everything the line says.
pub fn row(command: &Command, rows: &RowsView<'_>) -> Option<Row> {
    if !command.prints_rows() {
        return None;
    }
    Row::read(command, header(rows).as_ref(), rows.line)
}

impl Helper for Kubectl {
    fn matches(&self, command: &ParsedCommand) -> bool {
        parse(command).is_some()
    }

    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item> {
        let Some(command) = parse(context.command) else { return Vec::new() };
        match command.verb {
            Verb::Get => row(&command, rows).map(row_items).unwrap_or_default(),
            Verb::Describe => described(&command, rows),
        }
    }
}

fn resource(resource: Resource) -> Entity {
    Entity::Resource { resource, row: Arc::default() }
}

fn row_items(row: Row) -> Vec<Item> {
    let facts: Arc<[(String, String)]> = row
        .cells
        .iter()
        .filter(|cell| !cell.text.is_empty())
        .map(|cell| (cell.column.clone(), cell.text.clone()))
        .collect();
    let is_event = row.is_event();
    let mut items = Vec::new();
    for (index, cell) in row.cells.iter().enumerate().filter(|(_, cell)| !cell.text.is_empty()) {
        let named = |kind| Resource::new(kind, &cell.text, Namespace::Cluster).map(resource);
        let entity = match cell.column.as_str() {
            _ if index == row.name => {
                // What an event says is not about the state of the resource.
                let row_facts = if is_event { Arc::default() } else { facts.clone() };
                Some(Entity::Resource { resource: row.resource.clone(), row: row_facts })
            },
            "NAMESPACE" => named("namespace"),
            "NODE" if row.resource.kind == "pod" => named("node"),
            column if ADDRESSES.contains(&column) && is_address(&cell.text) => {
                Some(Entity::Text(cell.text.clone()))
            },
            _ => None,
        };
        items.extend(entity.map(|entity| Item::new(cell.range.clone(), entity)));
    }
    items
}

/// What a line of a description refers to.
fn described(command: &Command, rows: &RowsView<'_>) -> Vec<Item> {
    let Some(kind) = command.described_kind() else { return Vec::new() };
    // These have contents which can look like anything, so only the start of the output counts.
    let has_contents = matches!(kind, "configmap" | "secret");
    let mut above = Above::default();
    rows.walk_up(&mut |line| {
        above.visit(line.cell, line.text);
        has_contents || !above.is_start
    });
    let is_start = field(rows.line).is_some_and(|(indent, name, _)| indent == 0 && name == "Name");
    if !above.is_start && !is_start {
        return Vec::new();
    }

    let namespace = match above.namespace {
        Some(namespace) if !is_start || has_contents => Namespace::Named(namespace),
        _ => command.default_namespace(),
    };
    let line = Line {
        text: rows.line,
        kind,
        namespace,
        section: above.section.as_deref().unwrap_or_default(),
        previous: &above.previous,
        index: above.count,
    };
    let references = describe::references(&line).into_iter();
    let entity = |reference| match reference {
        Reference::Resource(found) => resource(found),
        Reference::Text(text) => Entity::Text(text),
    };
    references.map(|(range, reference)| Item::new(range, entity(reference))).collect()
}

/// What is above a line of a description.
#[derive(Default)]
struct Above {
    count: usize,
    previous: Vec<char>,
    /// Name of the last field that is not indented.
    section: Option<String>,
    namespace: Option<String>,
    /// The name of what is described was found.
    is_start: bool,
}

impl Above {
    fn visit(&mut self, cell: &dyn Fn(usize) -> char, text: &dyn Fn() -> Vec<char>) {
        self.count += 1;
        let is_first = self.count == 1;
        if is_first {
            self.previous = text();
        }
        if cell(0) == ' ' {
            return;
        }
        let needed = self.section.is_none() || matches!(cell(0), 'N');
        let Some((_, name, value)) = needed.then(|| field(&text())).flatten() else { return };
        match name.as_str() {
            "Name" => self.is_start = true,
            "Namespace" => self.namespace = Some(text()[value].iter().collect()),
            _ => (),
        }
        self.section.get_or_insert(name);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{flat, read};
    use super::*;

    const PODS: &str = "\
NAMESPACE   NAME       READY   STATUS    RESTARTS   AGE   IP         NODE     NOMINATED NODE   READINESS GATES
shop        web-7d9f   1/1     Running   0          3d    10.1.0.7   node-a   <none>           <none>
";

    fn matches(command: &str, alias: Option<&str>) -> bool {
        ParsedCommand::new(command, alias).is_some_and(|command| Kubectl.matches(&command))
    }

    #[test]
    fn commands() {
        assert!(matches("kubectl get pods", None) && matches("ku get po", Some("kubectl")));
        assert!(matches("k po", Some("kubectl --context prod get")));
        assert!(matches("sudo /usr/bin/kubectl get po -A | grep web", None));
        assert!(matches("kubectl describe pod web | head", None));
        for command in [
            "ku get pods",
            "kubectl get pods -o yaml",
            "kubectl logs web",
            "kubectl describe pod web | grep Node",
            "cat pods.txt",
        ] {
            assert!(!matches(command, None), "{command}");
        }
    }

    #[test]
    fn tables() {
        let expected = [
            "shop=*:namespace/shop",
            "web-7d9f=shop:pod/web-7d9f",
            "10.1.0.7=10.1.0.7",
            "node-a=*:node/node-a",
        ];
        assert_eq!(flat(&Kubectl, "kubectl get po -A -o wide", PODS), expected);

        // Without the header, and with a namespace from the command.
        let output = "web-7d9f   0/1   Error   0   3d\n";
        let items = flat(&Kubectl, "kubectl get po -n shop | grep web", output);
        assert_eq!(items, ["web-7d9f=shop:pod/web-7d9f"]);
        assert!(flat(&Kubectl, "kubectl get po", output).is_empty());

        let output = "\
LAST SEEN   TYPE      REASON    OBJECT         MESSAGE
3m          Warning   BackOff   pod/web-7d9f   Back-off
";
        assert_eq!(flat(&Kubectl, "kubectl get ev", output), ["pod/web-7d9f=:pod/web-7d9f"]);
    }

    #[test]
    fn facts() {
        let lines = read(&Kubectl, "kubectl get po -A -o wide", None, PODS);
        let Entity::Resource { row, .. } = &lines[1].as_ref().unwrap()[1].1.entity else {
            panic!("no resource");
        };
        assert!(row.contains(&("STATUS".into(), "Running".into())));
    }

    #[test]
    fn descriptions() {
        let output = "\
Name:             web-7d9f
Namespace:        shop
Node:             node-a/10.0.0.5
Volumes:
  config:
    Type:      ConfigMap (a volume populated by a ConfigMap)
    Name:      web-config


Name:             web-8c2a
Namespace:        other
Controlled By:    ReplicaSet/web-8c
";
        let expected = [
            "web-7d9f=:pod/web-7d9f",
            "shop=*:namespace/shop",
            "node-a=*:node/node-a",
            "10.0.0.5=10.0.0.5",
            "web-config=shop:configmap/web-config",
            "web-8c2a=:pod/web-8c2a",
            "other=*:namespace/other",
            "ReplicaSet/web-8c=other:replicaset/web-8c",
        ];
        assert_eq!(flat(&Kubectl, "kubectl describe po web", output), expected);

        let output =
            "Name:         web\nNamespace:    shop\n\nData\n====\nName: evil\nNamespace: evil\n";
        let items = flat(&Kubectl, "kubectl describe cm web -n shop", output);
        assert_eq!(items, ["web=shop:configmap/web", "shop=*:namespace/shop"]);
        assert!(flat(&Kubectl, "kubectl describe po", "Node:  node-a\n").is_empty());
    }
}
