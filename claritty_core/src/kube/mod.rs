//! Understanding what `kubectl` prints.
//!
//! Text goes in, facts come out. Nothing here runs anything or knows about a cluster.
//!
//! Output is untrusted. Names only count as such if they follow the [rules](names) of Kubernetes,
//! which also keeps them from being taken for options.

mod command;
pub mod describe;
mod kinds;
pub mod names;
pub mod status;
mod table;
#[cfg(test)]
mod tests;

pub use command::{Argument, Command, Output, Verb};
pub use kinds::{Kind, known};
pub use status::{Concern, Level, Summary};
pub use table::{Cell, Header, Row};

/// Something in a cluster, as far as the output tells.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Resource {
    /// Singular for known kinds, otherwise as it was written, possibly with its group.
    pub kind: String,
    pub name: String,
    pub namespace: Namespace,
}

/// Where a resource is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Namespace {
    /// It is not in one, like nodes.
    Cluster,
    Named(String),
    /// The command did not say, so it is that of the context.
    Context,
}

impl Resource {
    /// `None` if the name or kind cannot be one.
    pub fn new(kind: &str, name: &str, namespace: Namespace) -> Option<Self> {
        let kind = kinds::canonical(kind)?;
        let namespace = match namespace {
            _ if known(&kind).is_some_and(|info| !info.namespaced) => Namespace::Cluster,
            Namespace::Named(name) if !names::is_namespace(&name) => return None,
            namespace => namespace,
        };
        names::is_name(&kind, name).then(|| Self { kind, name: name.into(), namespace })
    }

    /// The same for one written as `kind/name`.
    pub fn from_reference(reference: &str, namespace: Namespace) -> Option<Self> {
        let (kind, name) = reference.split_once('/')?;
        Self::new(kind, name, namespace)
    }

    /// Written as `kind/name`.
    pub fn reference(&self) -> String {
        format!("{}/{}", self.kind, self.name)
    }

    /// What is known about its kind.
    pub fn info(&self) -> Option<&'static Kind> {
        known(&self.kind)
    }
}
