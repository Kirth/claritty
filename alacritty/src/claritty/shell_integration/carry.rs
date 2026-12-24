//! What `ssh` takes along to load the integration on another host (docs/remote-integration.md).
//!
//! The scripts find it in the file `carry` next to them. It has two lines of plain ASCII: the first is
//! `remote/stage0.sh`, the second what that unpacks, a compressed `remote/bootstrap.sh` with the
//! scripts for bash and zsh in it.

use std::io::{self, Write};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as Base64;
use flate2::{Compression, GzBuilder};

use super::script;

const STAGE0: &str = include_str!("../../../../extra/shell-integration/remote/stage0.sh");
const BOOTSTRAP: &str = include_str!("../../../../extra/shell-integration/remote/bootstrap.sh");

/// What the result depends on, apart from the scripts. The number is that of the format, to be changed
/// with the code below.
pub const SOURCES: [(&str, &str); 3] =
    [("carry", "1"), ("stage0.sh", STAGE0), ("bootstrap.sh", BOOTSTRAP)];

/// Contents of the file. They only depend on the scripts.
pub fn build() -> io::Result<String> {
    let stage0 = stage0();
    let mut bootstrap = without_comments(BOOTSTRAP);
    for (name, contents) in [
        ("@STAGE0@", stage0.clone()),
        ("@BASH@", without_comments(script("claritty.bash"))),
        ("@ZSH@", without_comments(script("claritty.zsh"))),
        ("@ZSHENV@", without_comments(script("zsh/.zshenv"))),
    ] {
        bootstrap = bootstrap.replacen(name, &quoted(&contents), 1);
    }

    // There is no time in the header by default.
    let mut encoder = GzBuilder::new().write(Vec::new(), Compression::best());
    encoder.write_all(bootstrap.as_bytes())?;
    Ok(format!("{stage0}\n{}", Base64.encode(encoder.finish()?)))
}

/// The first part, in one line.
fn stage0() -> String {
    let lines: Vec<_> = STAGE0.lines().filter(|line| !line.starts_with('#')).collect();
    lines.join(" ")
}

/// A script without lines that are nothing but a comment, or empty. The first one stays.
fn without_comments(script: &str) -> String {
    let is_code = |line: &str| !line.trim().is_empty() && !line.trim_start().starts_with('#');
    let lines = script.lines().enumerate().filter(|(i, line)| *i == 0 || is_code(line));
    lines.flat_map(|(_, line)| [line, "\n"]).collect()
}

/// Quoted for a shell.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carry() {
        let carry = build().unwrap();
        assert_eq!(carry, build().unwrap());
        let (stage0, blob) = carry.split_once('\n').unwrap();
        assert!(!stage0.contains(['\'', '!', '\\', '\n']) && stage0.is_ascii(), "{stage0}");
        assert!(blob.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)));

        // Kernels, ssh and servers have limits for a command, some of them low. The scripts do not
        // send more than 32000 bytes, with settings of up to a few hundred.
        println!("stage0: {}, blob: {}", stage0.len(), blob.len());
        assert!(carry.len() < 30_000, "{}", carry.len());
    }

    #[test]
    fn comments() {
        assert_eq!(without_comments("# a\n# b\n\n  # c\nd # e\n"), "# a\nd # e\n");
        assert_eq!(quoted("it's"), r"'it'\''s'");
    }
}
