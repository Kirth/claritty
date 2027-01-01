//! Output of `describe`.
//!
//! It is made for people and has no fixed form. Only fields that always name a resource count, and
//! only where they are for that kind.

use std::ops::Range;

use super::{Command, Level, Namespace, Resource};

/// What a field refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    Resource(Resource),
    /// Worth copying, like an address or image.
    Text(String),
}

/// A line of the output of `describe`, and what is known from those above it.
pub struct Line<'a> {
    pub text: &'a [char],
    /// Kind of what is described.
    pub kind: &'a str,
    /// Where it is, and everything it refers to without a namespace.
    pub namespace: Namespace,
    /// The closest field above that is not indented, like `Events`.
    pub section: &'a str,
    /// The line above.
    pub previous: &'a [char],
    /// Lines between this one and the start of the output.
    pub index: usize,
}

/// A field of a line: indentation, name, and where its value is.
pub fn field(line: &[char]) -> Option<(usize, String, Range<usize>)> {
    let indent = line.iter().position(|c| *c != ' ')?;
    let colon = indent + line[indent..].iter().position(|c| *c == ':')?;
    if line.get(colon + 1).is_some_and(|c| *c != ' ') {
        return None;
    }
    let name = line[indent..colon].iter().collect();
    let start = line[colon + 1..].iter().position(|c| *c != ' ').map(|i| colon + 1 + i);
    let end = line.iter().rposition(|c| *c != ' ')? + 1;
    Some((indent, name, start.map_or(end..end, |start| start..end)))
}

/// Kinds that show text in which anything can be.
fn shows_contents(kind: &str) -> bool {
    matches!(kind, "configmap" | "secret")
}

/// What a line refers to.
pub fn references(line: &Line<'_>) -> Vec<(Range<usize>, Reference)> {
    if line.section == "Non-terminated Pods" && line.kind == "node" {
        return pod_on_node(line.text).into_iter().collect();
    }
    if line.section == "Events" && line.text.first() == Some(&' ') {
        return Vec::new();
    }
    let Some((indent, name, value)) = field(line.text) else { return Vec::new() };
    let is_top = indent == 0;
    if value.is_empty() || shows_contents(line.kind) && line.index > 1 {
        return Vec::new();
    }

    // Values are single words, possibly with an explanation behind.
    let length = line.text[value.clone()].iter().position(|c| *c == ' ');
    let word = value.start..length.map_or(value.end, |length| value.start + length);
    let is_word = word.end == value.end;
    let text = |range: &Range<usize>| -> String { line.text[range.clone()].iter().collect() };
    let word_text = text(&word);
    let here = || line.namespace.clone();
    let named = |kind: &str| {
        let resource = Resource::new(kind, &word_text, here())?;
        is_word.then(|| (word.clone(), Reference::Resource(resource)))
    };
    let reference = || {
        let resource = Resource::from_reference(&word_text, here())?;
        is_word.then(|| (word.clone(), Reference::Resource(resource)))
    };
    let copied = |is_valid: bool| {
        (is_valid && is_word).then(|| (word.clone(), Reference::Text(word_text.clone())))
    };
    let in_volumes = line.section == "Volumes";

    let found = match (line.kind, name.as_str()) {
        (kind, "Name") if is_top => named(kind),
        (_, "Namespace") if is_top => named("namespace"),
        ("pod", "Node") if is_top => {
            let (node, address) = match word_text.split_once('/') {
                Some((node, address)) => (node, Some(address)),
                None => (word_text.as_str(), None),
            };
            let Some(resource) = Resource::new("node", node, Namespace::Cluster) else {
                return Vec::new();
            };
            let end = word.start + node.len();
            let mut found = vec![(word.start..end, Reference::Resource(resource))];
            if let Some(address) = address.filter(|address| is_address(address)) {
                found.push((end + 1..word.end, Reference::Text(address.into())));
            }
            return found;
        },
        (_, "Controlled By") if is_top => reference(),
        (_, "Service Account") if indent <= 2 => named("serviceaccount"),
        ("pod", "IP") => copied(is_address(&word_text)),
        ("service", "IP") if is_top => copied(is_address(&word_text)),
        (_, "Image") if indent > 0 && indent <= 6 => copied(is_image(&word_text)),
        (_, "ClaimName") if in_volumes => named("persistentvolumeclaim"),
        (_, "SecretName") if in_volumes => named("secret"),
        (_, "ConfigMapName") if in_volumes => named("configmap"),
        (_, "Name") if in_volumes && is_config_map(line.previous) => named("configmap"),
        ("deployment", "NewReplicaSet") if is_top => {
            // Followed by the number of replicas.
            let resource = Resource::new("replicaset", &word_text, here());
            resource.map(|resource| (word.clone(), Reference::Resource(resource)))
        },
        ("persistentvolumeclaim", "Volume") if is_top => named("persistentvolume"),
        ("persistentvolumeclaim" | "persistentvolume", "StorageClass") if is_top => {
            named("storageclass")
        },
        ("persistentvolumeclaim", "Used By") if is_top => named("pod"),
        ("persistentvolume", "Claim") if is_top => {
            word_text.split_once('/').and_then(|(namespace, name)| {
                let namespace = Namespace::Named(namespace.into());
                let claim = Resource::new("persistentvolumeclaim", name, namespace)?;
                is_word.then(|| (word.clone(), Reference::Resource(claim)))
            })
        },
        ("horizontalpodautoscaler", "Reference") if is_top => reference(),
        ("pod" | "service" | "deployment" | "statefulset" | "daemonset", "Selector") if is_top => {
            let text = text(&value);
            let is_labels = text.contains('=') && !text.contains(' ');
            is_labels.then_some((value, Reference::Text(text)))
        },
        _ => None,
    };
    found.into_iter().collect()
}

/// A line in the table of pods that run on a node.
fn pod_on_node(line: &[char]) -> Option<(Range<usize>, Reference)> {
    let text: String = line.iter().collect();
    let mut words = text.split_ascii_whitespace();
    let (namespace, name) = (words.next()?, words.next()?);
    if !text.starts_with("  ") || words.next()?.parse::<f64>().is_err() && !text.contains('%') {
        return None;
    }
    let resource = Resource::new("pod", name, Namespace::Named(namespace.into()))?;
    // Both are in ASCII, or they would not be names.
    let start = text.find(namespace)? + namespace.len();
    let start = start + text[start..].find(name)?;
    Some((start..start + name.len(), Reference::Resource(resource)))
}

fn is_config_map(line: &[char]) -> bool {
    field(line).is_some_and(|(_, name, value)| {
        name == "Type" && line[value].iter().collect::<String>().starts_with("ConfigMap")
    })
}

pub fn is_address(text: &str) -> bool {
    text.parse::<std::net::IpAddr>().is_ok()
}

fn is_image(text: &str) -> bool {
    text.chars().all(|c| c.is_ascii_alphanumeric() || "-._:/@".contains(c))
}

/// A warning in the table of events: where it says so.
pub fn mark(section: &str, line: &[char]) -> Option<(Range<usize>, Level)> {
    let warning = ['W', 'a', 'r', 'n', 'i', 'n', 'g', ' '];
    let is_warning = section == "Events" && line.get(2..10) == Some(&warning[..]);
    (is_warning && line[..2] == [' ', ' ']).then_some((2..9, Level::Warning))
}

impl Command {
    /// Kind of what is described, if all of it is of the same.
    pub fn described_kind(&self) -> Option<&str> {
        self.only_kind().filter(|_| self.verb == super::Verb::Describe)
    }
}
