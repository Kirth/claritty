//! Whether commands ran in production, as it is stored.
//!
//! `commands.flags` is a sum of the bits of [`CommandFlag`].

use claritty_core::CommandFlags;

/// Fifth version of the schema.
pub(crate) const MIGRATION: &str = r#"
ALTER TABLE commands ADD COLUMN flags INTEGER NOT NULL DEFAULT 0;
-- Most commands have none.
CREATE INDEX commands_flags ON commands (started_at, flags) WHERE flags != 0;
"#;

/// First version of the schema with flags.
pub(crate) const VERSION: i64 = 5;

/// One thing that can be said about a command, for [`Query::flag`](crate::Query::flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandFlag {
    /// It ran in production.
    Production,
    /// It was risky, and confirmed.
    Confirmed,
    /// It was risky and ran without anybody asking.
    Unguarded,
    /// The scope it ran in may be another one.
    Uncertain,
}

impl CommandFlag {
    pub const ALL: [Self; 4] =
        [Self::Production, Self::Confirmed, Self::Unguarded, Self::Uncertain];

    /// Name in the search language.
    pub fn name(self) -> &'static str {
        match self {
            Self::Production => "prod",
            Self::Confirmed => "confirmed",
            Self::Unguarded => "unguarded",
            Self::Uncertain => "uncertain",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        let name = if name == "production" { "prod" } else { name };
        Self::ALL.into_iter().find(|flag| flag.name() == name)
    }

    pub(crate) fn bit(self) -> i64 {
        match self {
            Self::Production => 1,
            Self::Confirmed => 2,
            Self::Unguarded => 4,
            Self::Uncertain => 8,
        }
    }

    /// Those that are set.
    pub fn of(flags: &CommandFlags) -> impl Iterator<Item = Self> + '_ {
        Self::ALL.into_iter().filter(|flag| flag.is_set(flags))
    }

    fn is_set(self, flags: &CommandFlags) -> bool {
        match self {
            Self::Production => flags.is_production,
            Self::Confirmed => flags.is_confirmed,
            Self::Unguarded => flags.is_unguarded,
            Self::Uncertain => flags.is_uncertain,
        }
    }
}

pub(crate) fn encode(flags: &CommandFlags) -> i64 {
    CommandFlag::of(flags).map(CommandFlag::bit).sum()
}

pub(crate) fn decode(stored: i64) -> CommandFlags {
    let has = |flag: CommandFlag| stored & flag.bit() != 0;
    CommandFlags {
        is_production: has(CommandFlag::Production),
        is_confirmed: has(CommandFlag::Confirmed),
        is_unguarded: has(CommandFlag::Unguarded),
        is_uncertain: has(CommandFlag::Uncertain),
    }
}
