//! Removing secrets from commands and output before they reach the disk.
//!
//! All rules are regular expressions run by the `regex` crate, which guarantees time linear in
//! the input, so large outputs cannot cause catastrophic backtracking.

use std::borrow::Cow;

use regex::Regex;

use crate::error::Result;

/// What replaces a secret.
pub const REDACTED: &str = "[REDACTED]";

/// Where a rule applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Command lines and output.
    Both,
    /// Command lines only: the rule matches command line syntax that also shows up in help texts
    /// and would be redacted in output for no benefit.
    Command,
}

struct DefaultRule {
    name: &'static str,
    scope: Scope,
    pattern: &'static str,
    replacement: &'static str,
}

// A quoted value that is never closed runs to the end of the line.
const VALUE: &str = r#"(?:"[^"\n]*"?|'[^'\n]*'?|[^\s"';&|]+)"#;

/// A rule to the builtin list. Patterns containing `{VALUE}` get the value sub-pattern inserted.
const DEFAULT_RULES: &[DefaultRule] = &[
    DefaultRule {
        name: "pem-private-key",
        scope: Scope::Both,
        // An unterminated block (output cut short) is redacted to its end.
        pattern: r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|\z)",
        replacement: REDACTED,
    },
    DefaultRule {
        name: "aws-access-key-id",
        scope: Scope::Both,
        pattern: r"\b(?:AKIA|ASIA|AGPA|AIDA|AROA|ANPA|ANVA|AIPA)[A-Z0-9]{16}\b",
        replacement: REDACTED,
    },
    DefaultRule {
        name: "aws-secret-access-key",
        scope: Scope::Both,
        pattern: r#"(?i)(aws_?secret_?(?:access_?)?key["']?[ \t]*[=:][ \t]*["']?)[A-Za-z0-9/+=]{40}"#,
        replacement: "${1}[REDACTED]",
    },
    DefaultRule {
        name: "github-token",
        scope: Scope::Both,
        pattern: r"\b(?:gh[pousr]_[A-Za-z0-9]{30,255}|github_pat_[A-Za-z0-9_]{22,255})\b",
        replacement: REDACTED,
    },
    DefaultRule {
        name: "gitlab-token",
        scope: Scope::Both,
        pattern: r"\bgl(?:pat|dt|rt|ptt|cbt|soat|ft)-[A-Za-z0-9_-]{20,}",
        replacement: REDACTED,
    },
    DefaultRule {
        name: "authorization-header",
        scope: Scope::Both,
        pattern: r#"(?i)(authorization[ \t]*[:=][ \t]*["']?(?:(?:bearer|basic|token)[ \t]+)?)[^\s"']+"#,
        replacement: "${1}[REDACTED]",
    },
    DefaultRule {
        name: "url-credentials",
        scope: Scope::Both,
        pattern: r#"\b([A-Za-z][A-Za-z0-9+.-]*://)[^\s/:@"'<>]+:[^\s/@"'<>]*@"#,
        replacement: "${1}[REDACTED]@",
    },
    DefaultRule {
        name: "secret-flag",
        scope: Scope::Command,
        pattern: r#"(?im)((?:^|[ \t])--?(?:password|passwd|pass|pwd|token|secret|api[_-]?key|auth[_-]?token|access[_-]?token|client[_-]?secret)[ \t]+)(?:"[^"\n]*"|'[^'\n]*'|[^\s"'-][^\s]*)"#,
        replacement: "${1}[REDACTED]",
    },
    DefaultRule {
        name: "mysql-p-flag",
        scope: Scope::Command,
        pattern: r#"(?i)(\bmysql\w*\b[^\n|;&]*?[ \t]-(?-i:p))(?:"[^"\n]*"|'[^'\n]*'|\S+)"#,
        replacement: "${1}[REDACTED]",
    },
    DefaultRule {
        name: "sshpass-p-flag",
        scope: Scope::Command,
        pattern: r#"(?i)(\bsshpass\b[^\n|;&]*?[ \t]-(?-i:p)[ \t]*)(?:"[^"\n]*"|'[^'\n]*'|[^\s"']+)"#,
        replacement: "${1}[REDACTED]",
    },
    DefaultRule {
        name: "curl-user",
        scope: Scope::Command,
        pattern: r#"(?i)(\bcurl\b[^\n|;&]*?[ \t](?:-u|--user)[ \t]+)(?:"[^"\n]*"|'[^'\n]*'|\S+)"#,
        replacement: "${1}[REDACTED]",
    },
    DefaultRule {
        name: "secret-assignment",
        scope: Scope::Both,
        pattern: r#"(?i)(\b[a-z0-9_.-]*(?:password|passwd|pwd|token|secret|api[_-]?key|apikey|access[_-]?key|private[_-]?key)[a-z0-9_]*["']?[ \t]*[=:][ \t]*)VALUE"#,
        replacement: "${1}[REDACTED]",
    },
];

struct Rule {
    regex: Regex,
    replacement: String,
    scope: Scope,
}

/// Replaces secrets in text with [`REDACTED`].
pub struct Redactor {
    rules: Vec<Rule>,
}

impl Redactor {
    /// Default rules plus `extra` patterns, which replace their whole match.
    pub fn try_new<S: AsRef<str>>(extra: &[S]) -> Result<Self> {
        let mut rules = Vec::new();
        for rule in DEFAULT_RULES {
            let pattern = rule.pattern.replace("VALUE", VALUE);
            rules.push(Rule {
                regex: Regex::new(&pattern)?,
                replacement: rule.replacement.to_owned(),
                scope: rule.scope,
            });
        }
        for pattern in extra {
            rules.push(Rule {
                regex: Regex::new(pattern.as_ref())?,
                replacement: REDACTED.to_owned(),
                scope: Scope::Both,
            });
        }
        Ok(Self { rules })
    }

    /// Like [`Self::try_new`], skipping (and logging) invalid user patterns.
    pub fn new<S: AsRef<str>>(extra: &[S]) -> Self {
        let valid: Vec<&str> = extra
            .iter()
            .map(AsRef::as_ref)
            .filter(|pattern| match Regex::new(pattern) {
                Ok(_) => true,
                Err(err) => {
                    log::warn!("Ignoring invalid history redaction pattern {pattern:?}: {err}");
                    false
                },
            })
            .collect();
        Self::try_new(&valid).expect("default redaction rules must compile")
    }

    /// Names of the builtin rules.
    pub fn default_rule_names() -> impl Iterator<Item = &'static str> {
        DEFAULT_RULES.iter().map(|rule| rule.name)
    }

    /// Redact a command line.
    pub fn redact_command<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.apply(text, true)
    }

    /// Redact captured output.
    pub fn redact_output<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.apply(text, false)
    }

    fn apply<'a>(&self, text: &'a str, command: bool) -> Cow<'a, str> {
        let mut out = Cow::Borrowed(text);
        for rule in &self.rules {
            if rule.scope == Scope::Command && !command {
                continue;
            }
            let replaced = rule.regex.replace_all(&out, rule.replacement.as_str());
            let owned = match replaced {
                Cow::Borrowed(_) => None,
                Cow::Owned(text) => Some(text),
            };
            if let Some(text) = owned {
                out = Cow::Owned(text);
            }
        }
        out
    }
}

impl Default for Redactor {
    fn default() -> Self {
        Self::new::<&str>(&[])
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn cmd(input: &str) -> String {
        Redactor::default().redact_command(input).into_owned()
    }

    fn out(input: &str) -> String {
        Redactor::default().redact_output(input).into_owned()
    }

    #[test]
    fn aws_access_key_id() {
        assert_eq!(out("key AKIAIOSFODNN7EXAMPLE here"), "key [REDACTED] here");
        assert_eq!(
            cmd("export AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE"),
            "export AWS_ACCESS_KEY_ID=[REDACTED]"
        );
    }

    #[test]
    fn aws_secret_access_key() {
        assert_eq!(
            cmd("export AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
            "export AWS_SECRET_ACCESS_KEY=[REDACTED]"
        );
        assert_eq!(
            out(r#"{"SecretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"}"#),
            r#"{"SecretAccessKey": [REDACTED]}"#
        );
        assert_eq!(
            out("aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
            "aws_secret_access_key = [REDACTED]"
        );
    }

    #[test]
    fn github_tokens() {
        let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
        assert_eq!(out(&format!("clone with {token} ok")), "clone with [REDACTED] ok");
        let pat = format!("github_pat_{}", "x".repeat(30));
        assert_eq!(
            cmd(&format!("gh auth login --with-token <<< {pat}")),
            "gh auth login --with-token <<< [REDACTED]"
        );
    }

    #[test]
    fn gitlab_tokens() {
        assert_eq!(
            cmd("git clone https://oauth2:glpat-abcdefghij0123456789@gitlab.com/x/y.git"),
            "git clone https://[REDACTED]@gitlab.com/x/y.git"
        );
        assert_eq!(out("token glpat-abcdefghij0123456789 end"), "token [REDACTED] end");
    }

    #[test]
    fn authorization_header() {
        assert_eq!(
            cmd(r#"curl -H "Authorization: Bearer eyJhbGciOi.payload.sig" https://x.io"#),
            r#"curl -H "Authorization: Bearer [REDACTED]" https://x.io"#
        );
        assert_eq!(out("authorization: Basic dXNlcjpwYXNz"), "authorization: Basic [REDACTED]");
        assert_eq!(out("Authorization: abc123"), "Authorization: [REDACTED]");
    }

    #[test]
    fn url_credentials() {
        assert_eq!(
            out("connecting to postgres://admin:hunter2@db.internal:5432/app"),
            "connecting to postgres://[REDACTED]@db.internal:5432/app"
        );
        assert_eq!(
            cmd("git clone https://me:pw@host/repo"),
            "git clone https://[REDACTED]@host/repo"
        );
        // No password: nothing to hide.
        assert_eq!(out("ssh://git@github.com/x/y"), "ssh://git@github.com/x/y");
        assert_eq!(out("http://example.com:8080/a@b"), "http://example.com:8080/a@b");
    }

    #[test]
    fn assignments() {
        assert_eq!(cmd("mysql --password=hunter2 db"), "mysql --password=[REDACTED] db");
        assert_eq!(cmd("DB_PASSWORD=hunter2 ./run.sh"), "DB_PASSWORD=[REDACTED] ./run.sh");
        assert_eq!(cmd("export GITHUB_TOKEN='abc def'"), "export GITHUB_TOKEN=[REDACTED]");
        assert_eq!(
            cmd("api_key=abc123 secret=s3 passwd=x"),
            "api_key=[REDACTED] secret=[REDACTED] passwd=[REDACTED]"
        );
        assert_eq!(out("password: hunter2\nuser: bob"), "password: [REDACTED]\nuser: bob");
        assert_eq!(out(r#"{"api_key": "abc123", "n": 1}"#), r#"{"api_key": [REDACTED], "n": 1}"#);
        assert_eq!(cmd("PASSWORD = \"a b\" ; echo hi"), "PASSWORD = [REDACTED] ; echo hi");
    }

    #[test]
    fn secret_flags() {
        assert_eq!(
            cmd("tool --password hunter2 --verbose"),
            "tool --password [REDACTED] --verbose"
        );
        assert_eq!(cmd("tool --token \"a b c\" run"), "tool --token [REDACTED] run");
        assert_eq!(cmd("tool --password --verbose"), "tool --password --verbose");
        assert_eq!(cmd("mysql -u root -phunter2 mydb"), "mysql -u root -p[REDACTED] mydb");
        assert_eq!(cmd("mysql -u root -p mydb"), "mysql -u root -p mydb");
        assert_eq!(cmd("mysqldump -P 3306 -p'x y' db"), "mysqldump -P 3306 -p[REDACTED] db");
        assert_eq!(cmd("sshpass -p hunter2 ssh host"), "sshpass -p [REDACTED] ssh host");
        assert_eq!(cmd("curl -u alice:secret https://x"), "curl -u [REDACTED] https://x");
        // Help texts in output are not touched by command-only rules.
        assert_eq!(
            out("  --password PASSWORD  the password"),
            "  --password PASSWORD  the password"
        );
    }

    #[test]
    fn pem_blocks() {
        let input = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nabcd\n-----END RSA PRIVATE KEY-----\nafter";
        assert_eq!(out(input), "before\n[REDACTED]\nafter");
        let openssh =
            "-----BEGIN OPENSSH PRIVATE KEY-----\nxxxx\n-----END OPENSSH PRIVATE KEY-----";
        assert_eq!(out(openssh), "[REDACTED]");
        // Output that was cut off in the middle of a key.
        assert_eq!(out("x\n-----BEGIN PRIVATE KEY-----\nMIIE"), "x\n[REDACTED]");
        // Public keys are fine.
        let public = "-----BEGIN PUBLIC KEY-----\nabc\n-----END PUBLIC KEY-----";
        assert_eq!(out(public), public);
    }

    #[test]
    fn user_patterns() {
        let redactor = Redactor::try_new(&[r"internal-\d+"]).unwrap();
        assert_eq!(redactor.redact_output("host internal-42 up"), "host [REDACTED] up");
        assert_eq!(redactor.redact_command("ping internal-7"), "ping [REDACTED]");
        assert!(Redactor::try_new(&["("]).is_err());
        // The lenient constructor skips the bad one but keeps the good ones.
        let lenient = Redactor::new(&["(", "foo"]);
        assert_eq!(lenient.redact_output("a foo b"), "a [REDACTED] b");
    }

    #[test]
    fn prose_survives() {
        for text in [
            "Your password must be at least 8 characters.",
            "Enter password: \nnext line",
            "the secret of good tests is speed",
            "ls -la /home/user/tokens.txt",
            "git commit -m 'rotate the token weekly'",
            "echo hello world",
            "Bearer of bad news",
            "see https://example.com/docs for details",
            "cargo build --release -p alacritty",
            "AKIA is a prefix",
        ] {
            assert_eq!(cmd(text), text, "command {text:?}");
            assert_eq!(out(text), text, "output {text:?}");
        }
    }

    #[test]
    fn linear_time_on_large_output() {
        let mut big = String::new();
        let line = "token_not_assigned passwordpasswordpassword aaaaaaaaaaaaaaaaaaaaaaaa mysql ";
        while big.len() < 512 * 1024 {
            big.push_str(line);
            big.push('\n');
        }
        // A pathological line: one huge run of identifier characters, and an unterminated quote.
        big.push_str(&"a".repeat(100_000));
        big.push_str(" password=\"unterminated ");
        big.push_str(&"-".repeat(50_000));
        big.push_str("\npassword=topsecret");

        let start = Instant::now();
        let redacted = Redactor::default().redact_output(&big).into_owned();
        assert!(start.elapsed() < Duration::from_secs(30), "took {:?}", start.elapsed());
        assert!(redacted.ends_with("password=[REDACTED]"));
        assert!(!redacted.contains("unterminated"));
    }
}
