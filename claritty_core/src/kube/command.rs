//! Arguments of `kubectl`.

use super::{Namespace, Resource, kinds, names};

/// An argument of a command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argument<'a> {
    pub text: &'a str,
    /// Only the shell knew what it stood for.
    pub opaque: bool,
}

/// What `kubectl` was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub verb: Verb,
    /// Types of resources, singular if they are known.
    pub kinds: Vec<String>,
    /// Names, if there are any, also those in arguments like `pod/web`.
    pub names: Vec<String>,
    pub context: Option<String>,
    /// As it was written.
    pub kubeconfig: Option<String>,
    pub namespace: Option<String>,
    pub all_namespaces: bool,
    pub output: Output,
    pub no_headers: bool,
    pub show_labels: bool,
    /// Resources are chosen by their labels.
    pub has_selector: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Get,
    Describe,
}

/// Format of the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Table,
    Wide,
    /// One `kind/name` in each line.
    Name,
    CustomColumns,
    /// YAML, JSON and whatever a template makes of it.
    Data,
}

/// Options that have a value.
const VALUES: &[&str] = &[
    "cache-dir",
    "chunk-size",
    "context",
    "field-selector",
    "filename",
    "for",
    "kubeconfig",
    "kustomize",
    "label-columns",
    "log-flush-frequency",
    "namespace",
    "output",
    "profile",
    "profile-output",
    "request-timeout",
    "selector",
    "sort-by",
    "template",
    "types",
    "v",
    "vmodule",
];

/// Options that are on without a value.
const SWITCHES: &[&str] = &[
    "all-namespaces",
    "allow-missing-template-keys",
    "disable-compression",
    "ignore-not-found",
    "insecure-skip-tls-verify",
    "match-server-version",
    "no-headers",
    "output-watch-events",
    "recursive",
    "server-print",
    "show-events",
    "show-kind",
    "show-labels",
    "show-managed-fields",
    "warnings-as-errors",
    "watch",
    "watch-only",
];

const ON: Argument<'static> = Argument { text: "true", opaque: false };

impl Command {
    /// Parse the arguments, `None` for everything whose output is not understood.
    ///
    /// That includes options which lead to another cluster or user than the context does, as
    /// whatever is done with the output would have to repeat them.
    pub fn parse<'a>(arguments: impl IntoIterator<Item = Argument<'a>>) -> Option<Self> {
        let mut command = Self {
            verb: Verb::Get,
            kinds: Vec::new(),
            names: Vec::new(),
            context: None,
            kubeconfig: None,
            namespace: None,
            all_namespaces: false,
            output: Output::Table,
            no_headers: false,
            show_labels: false,
            has_selector: false,
        };
        let mut positional = Vec::new();
        let mut arguments = arguments.into_iter();
        let mut only_positional = false;
        while let Some(argument) = arguments.next() {
            let text = argument.text;
            if only_positional || !text.starts_with('-') {
                positional.push(argument);
            } else if text == "--" {
                only_positional = true;
            } else if let Some(option) = text.strip_prefix("--") {
                let (name, value) = match option.split_once('=') {
                    Some((name, value)) => (name, Some(Argument { text: value, ..argument })),
                    None => (option, None),
                };
                if VALUES.contains(&name) {
                    command.set(name, value.or_else(|| arguments.next())?)?;
                } else if SWITCHES.contains(&name) {
                    command.set(name, value.unwrap_or(ON))?;
                } else {
                    return None;
                }
            } else {
                command.set_short(argument, &mut arguments)?;
            }
        }
        command.read_positional(&positional)?;
        let is_valid = command.context.as_deref().is_none_or(names::is_context)
            && command.namespace.as_deref().is_none_or(names::is_namespace);
        is_valid.then_some(command)
    }

    /// Short options, which can be several in one argument with a value behind the last one.
    fn set_short<'a>(
        &mut self,
        argument: Argument<'a>,
        rest: &mut impl Iterator<Item = Argument<'a>>,
    ) -> Option<()> {
        for (index, option) in argument.text.char_indices().skip(1) {
            let name = match option {
                'A' => "all-namespaces",
                'w' => "watch",
                'R' => "recursive",
                'n' => "namespace",
                'o' => "output",
                'l' => "selector",
                'L' => "label-columns",
                'f' => "filename",
                'k' => "kustomize",
                'v' => "v",
                _ => return None,
            };
            if SWITCHES.contains(&name) {
                self.set(name, ON)?;
                continue;
            }
            let value = &argument.text[index + 1..];
            let value = match value.strip_prefix('=').unwrap_or(value) {
                "" => rest.next()?,
                value => Argument { text: value, ..argument },
            };
            return self.set(name, value);
        }
        Some(())
    }

    fn set(&mut self, name: &str, value: Argument<'_>) -> Option<()> {
        let is_on = || match value.text {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
        let text = || (!value.opaque).then(|| value.text.to_owned());
        match name {
            "context" => self.context = Some(text()?),
            "kubeconfig" => self.kubeconfig = Some(text()?),
            "namespace" => self.namespace = Some(text()?),
            "all-namespaces" => self.all_namespaces = is_on()?,
            "no-headers" => self.no_headers = is_on()?,
            "show-labels" => self.show_labels = is_on()?,
            "selector" => self.has_selector = true,
            "output" => {
                self.output = match text()?.as_str() {
                    "wide" => Output::Wide,
                    "name" => Output::Name,
                    format if format.starts_with("custom-columns") => Output::CustomColumns,
                    _ => Output::Data,
                }
            },
            "template" => self.output = Output::Data,
            // Prints other columns.
            "server-print" if !is_on()? => return None,
            _ => (),
        }
        Some(())
    }

    /// Understand the verb, types and names.
    fn read_positional(&mut self, arguments: &[Argument<'_>]) -> Option<()> {
        let (verb, arguments) = arguments.split_first()?;
        self.verb = match verb.text {
            "get" => Verb::Get,
            "describe" => Verb::Describe,
            "events" if arguments.is_empty() => {
                self.kinds.push("event".into());
                return Some(());
            },
            _ => return None,
        };
        // Without any they are in files.
        let Some((first, names)) = arguments.split_first() else { return Some(()) };
        if arguments.iter().any(|argument| argument.text.contains('/')) {
            for argument in arguments {
                let (kind, name) = argument.text.split_once('/').filter(|_| !argument.opaque)?;
                let kind = kinds::canonical(kind)?;
                if !self.kinds.contains(&kind) {
                    self.kinds.push(kind);
                }
                self.names.push(name.into());
            }
            return Some(());
        }
        if first.opaque {
            return None;
        }
        self.kinds = first.text.split(',').map(kinds::canonical).collect::<Option<_>>()?;
        self.names = names.iter().map(|name| name.text.into()).collect();
        Some(())
    }

    /// The type of everything in the output, if it is the same.
    pub fn only_kind(&self) -> Option<&str> {
        match &self.kinds[..] {
            // This stands for several.
            [kind] if kind != "all" => Some(kind),
            _ => None,
        }
    }

    /// Namespace of resources for which the output has none.
    pub fn default_namespace(&self) -> Namespace {
        match &self.namespace {
            Some(namespace) if !self.all_namespaces => Namespace::Named(namespace.clone()),
            _ => Namespace::Context,
        }
    }

    /// Whether the output is made of lines about one resource each.
    pub fn prints_rows(&self) -> bool {
        self.verb == Verb::Get && self.output != Output::Data
    }
}

impl Resource {
    pub(super) fn of(command: &Command, name: &str, namespace: Option<&str>) -> Option<Self> {
        let has_column = matches!(command.output, Output::Table | Output::Wide);
        let is_unclear = command.all_namespaces && namespace.is_none() && !has_column;
        let namespace = match namespace {
            Some(namespace) => Namespace::Named(namespace.into()),
            None => command.default_namespace(),
        };
        let resource = match name.contains('/') && !name.starts_with('/') {
            true => Self::from_reference(name, namespace),
            false => Self::new(command.only_kind()?, name, namespace),
        };
        resource.filter(|resource| !is_unclear || resource.namespace == Namespace::Cluster)
    }
}
