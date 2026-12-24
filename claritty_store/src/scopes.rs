//! The scopes around a command, as they are stored.
//!
//! `scope_chains.chain` is a JSON array with an object per scope, the outermost one first. There are
//! only a few different ones, so each is stored once, and `commands.scope_chain` has its id, or `NULL`
//! for commands of the first shell. Searches look at the chains, and then for commands that have them.
//! A chain is deleted along with the last command in it.
//!
//! Any program can make up scopes, so the size of a chain is limited, see [`encode`].

use std::sync::Arc;

use claritty_core::{ScopeKind, ScopeLevel};
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

use crate::error::Result;
use crate::recorder::same_host;

/// Most bytes of a stored chain.
pub(crate) const MAX_CHAIN_BYTES: usize = 2048;

/// Third version of the schema, which had the chain in every command.
pub(crate) const MIGRATION: &str = r#"
ALTER TABLE commands ADD COLUMN scopes TEXT;
-- Most commands have none.
CREATE INDEX commands_scopes ON commands (scopes, started_at) WHERE scopes IS NOT NULL;
"#;

/// Fourth version of the schema. Needs [`register_functions`].
///
/// The hash is there to find a chain, as an index over the text would store that once more.
pub(crate) const CHAINS_MIGRATION: &str = r#"
CREATE TABLE scope_chains (
    id INTEGER PRIMARY KEY,
    hash INTEGER NOT NULL,
    chain TEXT NOT NULL
);
CREATE INDEX scope_chains_hash ON scope_chains (hash);

DROP INDEX commands_scopes;
UPDATE commands SET scopes = claritty_shorten_chain(scopes) WHERE scopes IS NOT NULL;
INSERT INTO scope_chains (hash, chain)
    SELECT claritty_chain_hash(scopes), scopes
    FROM (SELECT DISTINCT scopes FROM commands WHERE scopes IS NOT NULL);
ALTER TABLE commands ADD COLUMN scope_chain INTEGER;
UPDATE commands SET scope_chain = (
    SELECT id FROM scope_chains WHERE hash = claritty_chain_hash(scopes) AND chain = scopes
) WHERE scopes IS NOT NULL;
ALTER TABLE commands DROP COLUMN scopes;

-- Most commands have none.
CREATE INDEX commands_scope_chain ON commands (scope_chain, started_at)
    WHERE scope_chain IS NOT NULL;
CREATE TRIGGER scope_chains_delete AFTER DELETE ON commands WHEN old.scope_chain IS NOT NULL BEGIN
    DELETE FROM scope_chains WHERE id = old.scope_chain
        AND NOT EXISTS (SELECT 1 FROM commands WHERE scope_chain = old.scope_chain);
END;
"#;

/// First version of the schema with `scope_chains`. The one before is read as if it had no scopes.
pub(crate) const VERSION: i64 = 4;

/// Define the SQL functions of [`CHAINS_MIGRATION`].
pub(crate) fn register_functions(conn: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_DIRECTONLY;
    conn.create_scalar_function("claritty_shorten_chain", 1, flags, |context| {
        Ok(encode(&decode(context.get_raw(0).as_str()?)))
    })?;
    conn.create_scalar_function("claritty_chain_hash", 1, flags, |context| {
        Ok(hash(context.get_raw(0).as_str()?))
    })
}

/// FNV-1a. It is stored, so it must stay the same.
fn hash(chain: &str) -> i64 {
    let mix = |hash: u64, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
    chain.bytes().fold(0xcbf2_9ce4_8422_2325, mix) as i64
}

/// Id of a chain, which is stored if it is new. This takes a transaction that can write already.
pub(crate) fn store(conn: &Connection, scopes: &[ScopeLevel]) -> Result<Option<i64>> {
    let Some(chain) = encode(scopes) else { return Ok(None) };
    let hash = hash(&chain);
    let id = conn
        .prepare_cached("SELECT id FROM scope_chains WHERE hash = ?1 AND chain = ?2")?
        .query_row(params![hash, chain], |row| row.get(0))
        .optional()?;
    if id.is_some() {
        return Ok(id);
    }
    conn.prepare_cached("INSERT INTO scope_chains (hash, chain) VALUES (?1, ?2)")?
        .execute(params![hash, chain])?;
    Ok(Some(conn.last_insert_rowid()))
}

/// Ids of the chains that meet a condition.
pub(crate) fn matching(
    conn: &Connection,
    matches: impl Fn(&[ScopeLevel]) -> bool,
) -> Result<Vec<i64>> {
    let mut statement = conn.prepare_cached("SELECT id, chain FROM scope_chains")?;
    let mut rows = statement.query([])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        if matches(&decode(row.get_ref(1)?.as_str().unwrap_or_default())) {
            found.push(row.get(0)?);
        }
    }
    Ok(found)
}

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
///
/// This takes [`MAX_CHAIN_BYTES`] at most. If there is more to it the texts are shortened, and those
/// of hosts only if that is not enough. All scopes and their kinds stay.
pub(crate) fn encode(scopes: &[ScopeLevel]) -> Option<String> {
    if scopes.is_empty() {
        return None;
    }
    let encode = |scopes: &[ScopeLevel]| {
        Value::Array(scopes.iter().map(scope_to_json).collect()).to_string()
    };
    let full = encode(scopes);
    if full.len() <= MAX_CHAIN_BYTES {
        return Some(full);
    }
    // The last one is enough for the most scopes there can be.
    let limits = [(256, 64), (256, 32), (256, 16), (256, 0), (64, 0), (32, 0), (12, 0)];
    let shortened = limits.into_iter().map(|(host, other)| {
        let levels: Vec<_> = scopes.iter().map(|level| shorten(level, host, other)).collect();
        encode(&levels)
    });
    let mut last = String::new();
    for chain in shortened {
        last = chain;
        if last.len() <= MAX_CHAIN_BYTES {
            break;
        }
    }
    Some(last)
}

/// A scope with at most `host` and `other` bytes in its texts. Those with 0 are left out.
fn shorten(level: &ScopeLevel, host: usize, other: usize) -> ScopeLevel {
    let text = |text: &str, max: usize| {
        if text.len() <= max {
            return text.to_owned();
        }
        let end = (0..=max).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0);
        if end == 0 { String::new() } else { format!("{}…", &text[..end]) }
    };
    let short = |value: &Option<String>, max| {
        value.as_deref().map(|value| text(value, max)).filter(|value| !value.is_empty())
    };
    let via = level.via.iter().map(|host| text(host, other)).filter(|host| !host.is_empty());
    ScopeLevel {
        kind: level.kind,
        label: text(&level.label, other),
        user: short(&level.user, other),
        host: short(&level.host, host),
        address: short(&level.address, other),
        via: via.collect(),
        context: short(&level.context, other),
        namespace: short(&level.namespace, other),
    }
}

/// About how much memory the scopes of a command take.
pub(crate) fn size(scopes: &[ScopeLevel]) -> usize {
    let size = |level: &ScopeLevel| {
        let texts = [&level.user, &level.host, &level.address, &level.context, &level.namespace];
        let texts = texts.into_iter().flatten().chain(&level.via).chain([&level.label]);
        size_of::<ScopeLevel>() + texts.map(String::len).sum::<usize>()
    };
    scopes.iter().map(size).sum()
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
