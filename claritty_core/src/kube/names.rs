//! Rules for names, which decide what may become an argument of a command.

/// Longest name of anything.
const MAX_BYTES: usize = 253;

/// Kinds whose names can be nearly anything, as they are not part of a host name.
const LOOSE: &[&str] =
    &["role", "rolebinding", "clusterrole", "clusterrolebinding", "certificatesigningrequest"];

fn is_made_of(text: &str, allowed: impl Fn(char) -> bool) -> bool {
    let is_edge = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    text.len() <= MAX_BYTES
        && is_edge(text.chars().next())
        && is_edge(text.chars().next_back())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || allowed(c))
}

fn has_uppercase(text: &str) -> bool {
    text.chars().any(|c| c.is_ascii_uppercase())
}

/// Whether a resource of a kind can have this name.
pub fn is_name(kind: &str, name: &str) -> bool {
    if LOOSE.contains(&kind) {
        return is_made_of(name, |c| "-._:".contains(c));
    }
    is_made_of(name, |c| "-.".contains(c)) && !has_uppercase(name)
}

pub fn is_namespace(name: &str) -> bool {
    name.len() <= 63 && is_made_of(name, |c| c == '-') && !has_uppercase(name)
}

/// Whether this can be a type of resources, possibly with its version and group.
pub fn is_kind(kind: &str) -> bool {
    is_made_of(kind, |c| "-.".contains(c)) && kind.starts_with(|c: char| c.is_ascii_alphabetic())
}

/// Whether this can be the name of a context.
///
/// Those can be anything. This allows what the tools of cloud providers come up with.
pub fn is_context(name: &str) -> bool {
    is_made_of(name, |c| "-._:@/+=".contains(c))
}

/// Whether this is the absolute path of a single file.
pub fn is_kubeconfig(path: &str) -> bool {
    path.len() <= 4096 && path.starts_with('/') && !path.chars().any(|c| c.is_control() || c == ':')
}
