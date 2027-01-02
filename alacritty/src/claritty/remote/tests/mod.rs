//! Tests with the real agent, run by shells on this machine over a pipe.
//!
//! `CLARITTY_TEST_SHELLS` has more shells to run it with, as `NAME=PATH` separated by commas. A name of
//! `busybox` also takes all tools from there.

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::agent::{Agent, NONCE, SOURCE, command_line_of};
use super::transport::Program;

mod agent;
mod files;
mod session;
pub mod ssh;

/// What the agent may use, besides a shell.
const TOOLS: [&str; 30] = [
    "base64",
    "gzip",
    "stat",
    "cat",
    "head",
    "dd",
    "mv",
    "cp",
    "ln",
    "rm",
    "wc",
    "chmod",
    "cmp",
    "ls",
    "readlink",
    "uname",
    "sha256sum",
    "md5sum",
    "cksum",
    "mkdir",
    "touch",
    "sleep",
    "id",
    "date",
    "env",
    "tr",
    "sed",
    "true",
    "false",
    "kill",
];

pub const HASHES: [&str; 5] = ["sha256sum", "shasum", "md5sum", "cksum", "openssl"];

/// A stand-in for another machine.
pub struct Host {
    pub dir: TempDir,
    name: String,
    /// The agent, with what a test put in.
    source: String,
    /// Tools that are part of the shell, and hidden from the agent.
    hidden: RefCell<Vec<String>>,
}

/// Shells to run the agent with, as the name and path.
pub fn shells() -> Vec<(String, PathBuf)> {
    let find = |name: &str| {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path).map(|dir| dir.join(name)).find(|path| path.is_file())
    };
    let known = ["bash", "zsh", "dash", "busybox"].into_iter();
    let mut shells: Vec<_> =
        known.filter_map(|name| Some((name.to_owned(), find(name)?))).collect();
    let more = std::env::var("CLARITTY_TEST_SHELLS").unwrap_or_default();
    for shell in more.split(',').filter_map(|shell| shell.split_once('=')) {
        shells.push((shell.0.into(), shell.1.into()));
    }
    assert!(!shells.is_empty());
    shells
}

impl Host {
    pub fn new() -> Self {
        let (name, path) = shells().remove(0);
        Self::with_shell(&name, &path)
    }

    pub fn with_shell(name: &str, path: &Path) -> Self {
        let dir = tempfile::Builder::new().prefix("claritty-host").tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        fs::create_dir(dir.path().join("tmp")).unwrap();
        fs::create_dir(dir.path().join("files")).unwrap();
        symlink(path, bin.join("sh")).unwrap();
        let all = std::env::var_os("PATH").unwrap();
        for tool in TOOLS {
            let found = std::env::split_paths(&all).map(|dir| dir.join(tool));
            let found = if name == "busybox" {
                Some(path.to_owned())
            } else {
                found.into_iter().find(|path| path.is_file())
            };
            if let Some(found) = found {
                symlink(found, bin.join(tool)).unwrap();
            }
        }
        Self { dir, name: name.into(), source: SOURCE.into(), hidden: RefCell::default() }
    }

    /// A path among the files over there.
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join("files").join(name)
    }

    pub fn write(&self, name: &str, contents: impl AsRef<[u8]>) -> Vec<u8> {
        let path = self.path(name);
        fs::write(&path, contents).unwrap();
        bytes(&path)
    }

    pub fn remove_tools(&self, tools: &[&str]) {
        for tool in tools {
            let _ = fs::remove_file(self.dir.path().join("bin").join(tool));
            // It runs what is part of it without looking for a file.
            if self.name == "busybox" {
                self.hidden.borrow_mut().push(format!("{tool}() {{ return 127; }}\n"));
            }
        }
    }

    /// Run something at a place the agent has for that.
    pub fn hook(&mut self, place: &str, script: &str) {
        let line = format!("#@{place}\n");
        assert!(self.source.contains(&line), "{place}");
        self.source = self.source.replace(&line, &format!("{script}\n{line}"));
    }

    /// Never swap files, as if `mv` did not know how to.
    pub fn without_swap(mut self) -> Self {
        self.hook("setup", "_swap=0");
        self
    }

    pub fn transport(&self) -> Program {
        let base = self.dir.path().display();
        let (first, rest) = self.source.split_once('\n').unwrap();
        let source = format!("{first}\n{}{rest}", self.hidden.borrow().concat());
        let words = [
            "env".into(),
            "-i".into(),
            format!("PATH={base}/bin"),
            format!("TMPDIR={base}/tmp"),
            format!("FILES={base}/files"),
            format!("HOME={base}"),
            format!("{base}/bin/sh"),
            "-c".into(),
            // What startup files may print.
            format!("echo hello from {}; {}", self.name, command_line_of(&source)),
        ];
        assert!(words[8].contains(NONCE));
        Program { command: words.into(), ..Default::default() }
    }

    pub fn connect(&self) -> Agent {
        Agent::connect(&self.transport(), &mut |_| ())
            .unwrap_or_else(|err| panic!("{}: {err}", self.name))
    }

    /// Files that should not be there anymore.
    pub fn leftovers(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut directories = vec![self.dir.path().join("files"), self.dir.path().join("tmp")];
        while let Some(directory) = directories.pop() {
            for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
                if entry.file_type().unwrap().is_dir() {
                    directories.push(entry.path());
                }
                if entry.file_name().to_string_lossy().starts_with(".claritty-") {
                    found.push(entry.path());
                }
            }
        }
        found
    }
}

pub fn bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}
