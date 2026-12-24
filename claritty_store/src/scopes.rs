//! The scopes around a command, as they are stored.
//!
//! `commands.scopes` is a JSON array with an object per scope, the outermost one first, or `NULL` for
//! commands of the first shell. There are only a few different ones, so searches look at each of
//! those once and then for commands that have them, like they do for hosts.

use std::sync::Arc;

use claritty_core::{ScopeKind, ScopeLevel};
use serde_json::{Map, Value};

use crate::recorder::same_host;

/// Third version of the schema.
pub(crate) const MIGRATION: &str = r#"
ALTER TABLE commands ADD COLUMN scopes TEXT;
-- Most commands have none.
CREATE INDEX commands_scopes ON commands (scopes, started_at) WHERE scopes IS NOT NULL;
"#;

/// First version of the schema with scopes.
pub(crate) const VERSION: i64 = 3;

/// A scope as JSON, without what is not known.
pub fn scope_to_json(level: &ScopeLevel) -> Value {
    let mut map = Map::new();
    let mut add = |key: &str, value: Option<&str>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            map.insert(key.into(), value.into());
        }
    };
    add("kind", Some(level.kind.name()));
    add("label", Some(&level.label));
    add("user", level.user.as_deref());
    add("host", level.host.as_deref());
    add("address", level.address.as_deref());
    add("context", level.context.as_deref());
    add("namespace", level.namespace.as_deref());
    if !level.via.is_empty() {
        map.insert("via".into(), level.via.clone().into());
    }
    Value::Object(map)
}

fn from_json(value: &Value) -> Option<ScopeLevel> {
    let text = |key: &str| Some(value.get(key)?.as_str()?.to_owned());
    let via = value.get("via").and_then(Value::as_array).into_iter().flatten();
    Some(ScopeLevel {
        kind: ScopeKind::from_name(value.get("kind")?.as_str()?)?,
        label: text("label").unwrap_or_default(),
        user: text("user"),
        host: text("host"),
        address: text("address"),
        via: via.filter_map(|host| Some(host.as_str()?.to_owned())).collect(),
        context: text("context"),
        namespace: text("namespace"),
    })
}

/// What to store, `None` without any scopes.
pub(crate) fn encode(scopes: &[ScopeLevel]) -> Option<String> {
    let levels = || Value::Array(scopes.iter().map(scope_to_json).collect());
    (!scopes.is_empty()).then(|| levels().to_string())
}

pub(crate) fn decode(stored: &str) -> Arc<[ScopeLevel]> {
    let value = serde_json::from_str(stored).unwrap_or(Value::Null);
    value.as_array().into_iter().flatten().filter_map(from_json).collect()
}

/// Whether the way to the innermost scope leads through a host that `is_match` accepts: another one
/// ssh connected to on the way, or a jump host. Names are tried with and without the domain.
pub(crate) fn goes_via(scopes: &[ScopeLevel], is_match: impl Fn(&str) -> bool) -> bool {
    let matches = |host: &str| {
        // Jump hosts are as they were configured, `user@host:port`.
        let host = host.rsplit('@').next().unwrap_or(host);
        let host = match host.split_once(':') {
            Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
            _ => host,
        };
        is_match(host) || host.split('.').next().is_some_and(&is_match)
    };
    let innermost = scopes.iter().rposition(|level| level.kind.is_remote());
    scopes.iter().enumerate().filter(|(_, level)| level.kind == ScopeKind::Ssh).any(
        |(index, level)| {
            let is_outer = Some(index) != innermost;
            let names = level.host.iter().chain(&level.address).filter(|_| is_outer);
            names.chain(&level.via).any(|host| matches(host))
        },
    )
}

/// Who commands in the innermost scope run as, `None` if that is not known.
pub(crate) fn user(scopes: &[ScopeLevel]) -> Option<&str> {
    let is_same = |kind| matches!(kind, ScopeKind::Shell | ScopeKind::Nix);
    scopes.iter().rev().find(|level| !is_same(level.kind))?.user.as_deref()
}

/// Whether the working directory can be looked at from here.
pub(crate) fn is_local(scopes: &[ScopeLevel], host: Option<&str>, local: Option<&str>) -> bool {
    match (host, local) {
        (None, _) => !scopes.iter().any(|level| level.kind.is_remote()),
        (Some(host), Some(local)) => same_host(host, local),
        (Some(_), None) => false,
    }
}
