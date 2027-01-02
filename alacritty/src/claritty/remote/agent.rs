//! The program that reads and writes files on the other side, and talking to it.
//!
//! It is `extra/shell-integration/remote/agent.sh`, which has the description of the protocol. An answer
//! comes from another machine that may be up to something: every length has a limit, every number is
//! parsed, and nothing in it is ever a path or command here.

use std::fmt::{self, Display, Formatter};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::sync::OnceLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as Base64;
use flate2::{Compression, GzBuilder};

use claritty_core::completion::{Entry, is_typeable};

use super::transport::{Pipe, Stopper, Transport};

const AGENT: &str = include_str!("../../../../extra/shell-integration/remote/agent.sh");

/// Unpacks the agent. In single quotes for shells of all kinds, so without any of `'!\` in it.
const UNPACK: &str = concat!(
    r##"s=$(printf %s "$1" | base64 -d 2>/dev/null | gzip -dc 2>/dev/null); "##,
    r##"case $s in "# claritty"*) ;; "##,
    r##"*) s=$(printf %s "$1" | openssl base64 -d -A 2>/dev/null | gzip -dc 2>/dev/null);; esac; "##,
    r##"shift; case $s in "# claritty"*) eval "$s";; *) echo "claritty-agent 0 $1";; esac"##,
);

/// Stands for the number that starts the first answer in the command of a transport.
pub const NONCE: &str = "@NONCE@";

/// Most bytes that startup files over there may print before the agent does.
const MAX_NOISE: usize = 64 * 1024;

/// Longest line and longest answer that is no file.
const MAX_LINE: usize = 1024;
const MAX_ANSWER: u64 = 64 * 1024;

/// Longest description of a directory, which is enough for [`MAX_ENTRIES`] with long names.
const MAX_LISTING: u64 = 1024 * 1024;

/// Most entries of a directory that are described.
pub const MAX_ENTRIES: usize = 2000;

/// Most paths in a single request.
pub const MAX_PATHS: usize = 32;

/// Command line for a shell that starts the agent.
pub fn command_line() -> &'static str {
    static LINE: OnceLock<String> = OnceLock::new();
    LINE.get_or_init(|| command_line_of(AGENT))
}

/// The agent without comments and indentation.
pub fn source() -> &'static str {
    static SOURCE: OnceLock<String> = OnceLock::new();
    SOURCE.get_or_init(|| condensed(AGENT))
}

fn condensed(agent: &str) -> String {
    let lines = agent.lines().enumerate();
    let lines = lines.filter(|(i, line)| *i == 0 || !line.trim_start().starts_with('#'));
    lines.flat_map(|(_, line)| [line.trim_start_matches(' '), "\n"]).collect()
}

pub fn command_line_of(agent: &str) -> String {
    let agent = condensed(agent);
    let mut encoder = GzBuilder::new().write(Vec::new(), Compression::best());
    let packed = encoder.write_all(agent.as_bytes()).and_then(|()| encoder.finish());
    // Writing to memory does not fail.
    let blob = Base64.encode(packed.unwrap_or_default());
    format!("exec sh -c '{UNPACK}' sh '{blob}' {NONCE}")
}

/// Why something did not work.
#[derive(Debug)]
pub enum Error {
    /// The connection is gone, or what came over it makes no sense. It cannot be used anymore.
    Broken(io::Error),
    /// The agent said no, with the reason.
    Refused(String),
    /// Something went wrong with a file here.
    Local(io::Error),
}

impl Error {
    pub fn is_broken(&self) -> bool {
        matches!(self, Self::Broken(_))
    }

    fn nonsense() -> Self {
        Self::Broken(io::ErrorKind::InvalidData.into())
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let reason = match self {
            Self::Broken(err) => return write!(f, "connection lost ({})", err.kind()),
            Self::Local(err) => return write!(f, "{err}"),
            Self::Refused(reason) => reason,
        };
        let mut words = reason.split(' ');
        f.write_str(match words.next().unwrap_or_default() {
            "none" => "there is no such file",
            "changing" => "the file keeps changing",
            "denied" => "permission denied",
            "type" => "not a regular file",
            "large" => "the file is too large",
            "unresolved" => "its symbolic link cannot be followed",
            "directory" => "the directory is not writable",
            "create" => "no file can be created next to it",
            "space" => "it could not be written in full (is the disk full?)",
            "identity" => "nothing over there can tell whether the file changed",
            "readonly" => "the file is not writable",
            "links" => "the file has other names (hard links)",
            "owner" => "its owner and permissions cannot be kept",
            "rename" => "the file could not be replaced",
            "gone" => "the new contents are gone",
            "lost" | "damaged" => "the file could not be restored",
            _ => "it did not work",
        })?;
        match words.next() {
            Some(path) if reason.starts_with("lost") || reason.starts_with("damaged") => {
                write!(f, ", its contents are in {path}")
            },
            _ => Ok(()),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// What the agent said about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    /// How contents are compared: `sha256`, `md5`, `cksum` or `none`.
    pub hash: String,
    /// Whether there is `stat`, and not only `ls`.
    pub has_stat: bool,
    /// Whether two files can be swapped in a single step.
    pub swaps: bool,
    pub host: String,
}

/// Facts about a file, or what a link leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// Type and permissions, like in `st_mode`.
    pub mode: u32,
    pub size: u64,
    /// Seconds since 1970, if known.
    pub modified: Option<i64>,
    pub links: u64,
    pub user: String,
    pub group: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub own: Facts,
    /// Where a symbolic link leads.
    pub target: Option<Vec<u8>>,
    /// What is there, if anything.
    pub followed: Option<Facts>,
}

pub const TYPE: u32 = 0o170000;
pub const DIRECTORY: u32 = 0o040000;
pub const REGULAR: u32 = 0o100000;
pub const LINK: u32 = 0o120000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    File,
    Directory,
    None,
    /// A file that cannot be read.
    Denied,
    Other,
}

/// What a file is right now, to find out later whether it still is that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ident {
    pub presence: Presence,
    /// The same for as long as nobody changed the file. `None` if nothing can tell.
    pub key: Option<String>,
    /// Like `key`, without what changes when the file is moved.
    pub pin: Option<String>,
    /// Permissions in octal, if known.
    pub mode: Option<String>,
    pub writable: bool,
    /// Path without symbolic links.
    pub path: Vec<u8>,
}

impl Ident {
    /// Whether a file is the same as when `self` was taken. Two states nobody can tell apart are not.
    pub fn is_same(&self, now: &Self) -> bool {
        self.path == now.path
            && self.presence == now.presence
            && match self.presence {
                Presence::None => true,
                Presence::File => self.key.is_some() && self.key == now.key,
                _ => false,
            }
    }
}

/// How new contents get into a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// A new file with them takes its place.
    Rename,
    /// They are written into it.
    InPlace,
}

/// Anything but plain characters as `\0ooo`, for `printf %b`.
fn word(bytes: &[u8]) -> String {
    let mut word = String::with_capacity(bytes.len());
    for byte in bytes {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => word.push(char::from(*byte)),
            b'.' | b'_' | b'/' | b':' | b'+' | b',' | b'=' | b'-' => word.push(char::from(*byte)),
            byte => word.push_str(&format!("\\0{byte:03o}")),
        }
    }
    word
}

/// Paths the agent takes: absolute, and without a byte that cannot be in one.
fn path_word(path: &[u8]) -> Result<String> {
    if path.first() != Some(&b'/') || path.contains(&0) || path.len() > 4096 {
        return Err(Error::Refused("none".into()));
    }
    Ok(word(path))
}

/// Something to ask a cluster from the other machine. See [`Agent::kubectl`].
#[derive(Debug, Clone)]
pub struct KubeQuery {
    /// `kubectl` or `oc`.
    pub program: &'static str,
    /// Value of `KUBECONFIG`.
    pub config: Option<String>,
    pub arguments: Vec<String>,
    /// Most bytes of output.
    pub max: u64,
}

/// An agent that answered.
#[derive(Debug)]
pub struct Agent {
    pipe: Pipe,
    pub hello: Hello,
}

impl Agent {
    /// Start one and wait for its first answer. On failure this has what the program said.
    pub fn connect(
        transport: &dyn Transport,
        started: &mut dyn FnMut(Stopper),
    ) -> std::result::Result<Self, String> {
        let nonce = random_token();
        let mut pipe = transport.open(&nonce).map_err(|err| err.to_string())?;
        started(pipe.stopper());
        let expected = format!("claritty-agent 1 {nonce} ");
        let refused = format!("claritty-agent 0 {nonce}");
        let mut noise = 0;
        let line = loop {
            match pipe.read_line(MAX_NOISE) {
                Ok(line) => {
                    let line = String::from_utf8_lossy(&line);
                    if let Some(rest) = line.strip_prefix(&expected) {
                        break rest.to_owned();
                    }
                    noise += line.len() + 1;
                    if line == refused {
                        return Err("base64 or gzip is missing there".into());
                    } else if noise > MAX_NOISE {
                        return Err("the shell there prints too much".into());
                    }
                },
                Err(err) => {
                    // The last words may still be on their way.
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    return Err(reason(&pipe.errors(), &err));
                },
            }
        };
        let mut words = line.split(' ').map(str::to_owned);
        let mut next = || words.next().unwrap_or_default();
        let hello =
            Hello { hash: next(), has_stat: next() == "stat", swaps: next() == "1", host: next() };
        Ok(Self { pipe, hello })
    }

    fn ask(&mut self, request: &str) -> Result<()> {
        debug_assert!(!request.contains('\n'));
        self.pipe.write(format!("{request}\n").as_bytes()).map_err(Error::Broken)
    }

    /// The length of the answer.
    fn answer(&mut self) -> Result<u64> {
        let line = self.pipe.read_line(MAX_LINE).map_err(Error::Broken)?;
        let line = String::from_utf8(line).map_err(|_| Error::nonsense())?;
        match line.split_once(' ') {
            Some(("ok", length)) => length.parse().map_err(|_| Error::nonsense()),
            Some(("no", reason)) => {
                let reason = reason.chars().map(|c| if c.is_control() { '?' } else { c });
                Err(Error::Refused(reason.collect()))
            },
            _ => Err(Error::nonsense()),
        }
    }

    fn text(&mut self) -> Result<Vec<u8>> {
        self.text_up_to(MAX_ANSWER)
    }

    fn text_up_to(&mut self, max: u64) -> Result<Vec<u8>> {
        let length = self.answer()?;
        if length > max {
            return Err(Error::nonsense());
        }
        let mut text = Vec::new();
        let mut take = |bytes: &[u8]| {
            text.extend_from_slice(bytes);
            Ok(())
        };
        self.pipe.read_bytes(length, &mut take).map_err(Error::Broken)?;
        Ok(text)
    }

    /// What `kubectl` prints.
    pub fn kubectl(&mut self, query: &KubeQuery) -> Result<Vec<u8>> {
        let config = query.config.as_deref().unwrap_or("-");
        let mut request =
            format!("kubectl {} {} {}", query.max, query.program, word(config.as_bytes()));
        for argument in &query.arguments {
            // An empty one would not be a word.
            if argument.is_empty() || argument.contains('\0') {
                return Err(Error::Refused("verb".into()));
            }
            request += &format!(" {}", word(argument.as_bytes()));
        }
        self.ask(&request)?;
        let mut output = self.text_up_to(query.max + 16)?;
        // Warnings come in front of it.
        if !output.starts_with(b"{") {
            let start = output.windows(2).position(|window| window == b"\n{");
            output.drain(..start.map_or(0, |start| start + 1));
        }
        Ok(output)
    }

    #[cfg(test)]
    pub fn ping(&mut self) -> Result<()> {
        self.ask("ping")?;
        self.text().map(drop)
    }

    /// What is at some paths, at most [`MAX_PATHS`].
    pub fn stat(&mut self, paths: &[&[u8]]) -> Result<Vec<Option<Stat>>> {
        let mut request = String::from("stat");
        for path in paths {
            request += &format!(" {}", path_word(path)?);
        }
        self.ask(&request)?;
        let answer = |_| match self.text() {
            Ok(text) => parse_stat(&text).map(Some).ok_or_else(Error::nonsense),
            Err(Error::Refused(_)) => Ok(None),
            Err(err) => Err(err),
        };
        paths.iter().map(answer).collect()
    }

    /// Number of entries in a directory, at most 1001.
    pub fn count(&mut self, directory: &[u8]) -> Result<usize> {
        self.ask(&format!("list {}", path_word(directory)?))?;
        let text = self.text()?;
        std::str::from_utf8(&text).ok().and_then(|n| n.parse().ok()).ok_or_else(Error::nonsense)
    }

    /// What is in a directory, hidden files included, and whether there is more.
    ///
    /// Names that cannot be typed are left out, and so are links that lead nowhere.
    pub fn entries(&mut self, directory: &[u8]) -> Result<(Vec<Entry>, bool)> {
        self.ask(&format!("dir {MAX_ENTRIES} {}", path_word(directory)?))?;
        parse_entries(&self.text_up_to(MAX_LISTING)?).ok_or_else(Error::nonsense)
    }

    pub fn ident(&mut self, path: &[u8]) -> Result<Ident> {
        self.ask(&format!("ident {}", path_word(path)?))?;
        self.read_ident()
    }

    fn read_ident(&mut self) -> Result<Ident> {
        parse_ident(&self.text()?).ok_or_else(Error::nonsense)
    }

    /// Hand the contents of a file to `take`, and return what the file was before and after that.
    ///
    /// `expect` gets the size first.
    pub fn read(
        &mut self,
        path: &[u8],
        max: u64,
        expect: &mut dyn FnMut(u64),
        take: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    ) -> Result<(Ident, Ident)> {
        self.ask(&format!("read {max} {}", path_word(path)?))?;
        let before = self.read_ident()?;
        let size = self.answer()?;
        if size > max {
            return Err(Error::nonsense());
        }
        expect(size);
        // Whatever goes wrong here, read all of it.
        let mut failed = None;
        let mut take = |bytes: &[u8]| {
            if failed.is_none() {
                failed = take(bytes).err();
            }
            Ok(())
        };
        self.pipe.read_bytes(size, &mut take).map_err(Error::Broken)?;
        let after = self.read_ident()?;
        failed.map_or(Ok((before, after)), |err| Err(Error::Local(err)))
    }

    /// Put new contents into a file next to `path`, or in the directory for temporary files.
    ///
    /// It gets the permissions of `like`. Returns what [`Self::ident`] says about it.
    pub fn stage(
        &mut self,
        token: &str,
        how: How,
        contents: &[u8],
        like: &[u8],
        path: &[u8],
    ) -> Result<Ident> {
        let place = if how == How::Rename { "same" } else { "tmp" };
        let (like, path, size) = (path_word(like)?, path_word(path)?, contents.len());
        self.ask(&format!("stage {token} {place} {size} {like} {path}"))?;
        self.text()?;
        self.pipe.write(contents).map_err(Error::Broken)?;
        // All of it may still be on its way.
        let idle = self.pipe.idle;
        self.pipe.idle = idle * 6;
        let ident = self.read_ident();
        self.pipe.idle = idle;
        ident
    }

    /// Put the staged file in place of what `expected` describes, if that is still there.
    pub fn commit(&mut self, how: How, expected: &Ident) -> Result<Ident> {
        let how = if how == How::Rename { "rename" } else { "inplace" };
        let (key, pin) = match expected.presence {
            Presence::None => ("none", "none"),
            _ => {
                let keys = expected.key.as_deref().zip(expected.pin.as_deref());
                keys.ok_or_else(|| Error::Refused("identity".into()))?
            },
        };
        let (key, pin) = (word(key.as_bytes()), word(pin.as_bytes()));
        let mode = expected.mode.as_deref().unwrap_or_default();
        self.ask(&format!("commit {how} {key} {pin} {} {mode}", path_word(&expected.path)?))?;
        self.read_ident()
    }

    /// Delete what a connection that broke may have left behind.
    pub fn discard(&mut self, token: &str, path: &[u8]) -> Result<()> {
        self.ask(&format!("drop {token} {}", path_word(path)?))?;
        self.text().map(drop)
    }
}

/// The answer to `dir`.
fn parse_entries(text: &[u8]) -> Option<(Vec<Entry>, bool)> {
    let line_end = text.iter().position(|byte| *byte == b'\n').unwrap_or(text.len());
    let (count, mut rest) = text.split_at(line_end);
    let count: usize = std::str::from_utf8(count).ok()?.trim().parse().ok()?;
    rest = rest.get(1..).unwrap_or_default();

    let mut entries = Vec::new();
    while !rest.is_empty() {
        // The line break behind the last one got lost.
        let end = rest.windows(2).position(|bytes| bytes == b"/\n");
        let end = end.or(rest.ends_with(b"/").then_some(rest.len() - 1))?;
        let record = &rest[..end];
        rest = rest.get(end + 2..).unwrap_or_default();

        let mut fields = record.splitn(4, |byte| *byte == b' ');
        let mut next = || std::str::from_utf8(fields.next()?).ok();
        let mode = u32::from_str_radix(next()?, 16).ok()?;
        let (size, modified) = (next()?.parse().ok(), next()?.parse().ok());
        // This is what is not text.
        let Some(name) = next().filter(|name| is_typeable(name)) else { continue };
        entries.push(Entry {
            name: name.into(),
            is_directory: mode & TYPE == DIRECTORY,
            // Only what it leads to is known.
            is_link: false,
            size: size.filter(|_| mode & TYPE == REGULAR),
            modified,
        });
    }
    (entries.len() <= MAX_ENTRIES).then_some((entries, count > MAX_ENTRIES))
}

/// What to say about a connection that could not be made.
fn reason(errors: &str, err: &io::Error) -> String {
    let mut lines = errors.lines().map(str::trim).filter(|line| !line.is_empty());
    let last = lines.next_back().unwrap_or_default();
    let text = match last.rsplit_once(": ") {
        // `me@jump-1: Permission denied (publickey).`
        Some((_, text)) if text.starts_with("Permission denied") => text,
        _ => last,
    };
    let mut text: String =
        text.trim_end_matches('.').chars().filter(|c| !c.is_control()).take(120).collect();
    if text.is_empty() {
        text = match err.kind() {
            io::ErrorKind::TimedOut => "no answer".into(),
            io::ErrorKind::UnexpectedEof => "the connection was closed".into(),
            _ => err.to_string(),
        };
    }
    let mut chars = text.chars();
    match chars.next() {
        // Words like `Host` and `Permission`, not `SSH`.
        Some(first) if chars.clone().next().is_some_and(char::is_lowercase) => {
            first.to_lowercase().chain(chars).collect()
        },
        _ => text,
    }
}

/// A name that nothing else has.
pub fn random_token() -> String {
    // The keys of these are random.
    let number = || RandomState::new().hash_one(std::process::id());
    format!("{:016x}{:016x}", number(), number())
}

fn parse_facts(lines: &[&[u8]]) -> Option<Facts> {
    let [numbers, user, group] = lines else { return None };
    let numbers = std::str::from_utf8(numbers).ok()?;
    let fields: Vec<_> = numbers.split(' ').collect();
    let [mode, uid, gid, size, modified, _, _, links] = fields[..] else { return None };
    // Otherwise it is what `ls` writes.
    let has_stat = mode.len() < 10;
    let name = |name: &[u8], id: &str| {
        let name: String = String::from_utf8_lossy(name).chars().take(64).collect();
        if name.is_empty() || name == "UNKNOWN" { id.to_owned() } else { name }
    };
    Some(Facts {
        mode: if has_stat { u32::from_str_radix(mode, 16).ok()? } else { parse_mode(mode)? },
        size: size.parse().unwrap_or_default(),
        modified: if has_stat { modified.parse().ok() } else { None },
        links: links.parse().unwrap_or(1),
        user: name(user, uid),
        group: name(group, gid),
    })
}

/// Read a mode as `ls` writes it.
fn parse_mode(text: &str) -> Option<u32> {
    let chars: Vec<char> = text.chars().take(10).collect();
    let kind = match chars.first()? {
        '-' => REGULAR,
        'd' => DIRECTORY,
        'l' => LINK,
        'c' => 0o020000,
        'b' => 0o060000,
        'p' => 0o010000,
        's' => 0o140000,
        _ => return None,
    };
    let bits = chars.get(1..10)?.iter().enumerate();
    let bits = bits.map(|(index, c)| {
        let bit = 1 << (8 - index);
        let special = [0o4000, 0o2000, 0o1000][index / 3];
        match c {
            '-' => 0,
            's' | 't' => bit | special,
            'S' | 'T' => special,
            _ => bit,
        }
    });
    Some(kind | bits.sum::<u32>())
}

fn parse_stat(text: &[u8]) -> Option<Stat> {
    // The target may have any byte in it, so it is what is left.
    let lines: Vec<&[u8]> = text.splitn(7, |byte| *byte == b'\n').collect();
    let [_, _, _, _, _, _, target] = lines[..] else { return None };
    let own = parse_facts(&lines[..3])?;
    let is_link = own.mode & TYPE == LINK;
    Some(Stat {
        target: is_link.then(|| target.to_vec()),
        followed: if is_link { parse_facts(&lines[3..6]) } else { None },
        own,
    })
}

fn parse_ident(text: &[u8]) -> Option<Ident> {
    let lines: Vec<&[u8]> = text.splitn(5, |byte| *byte == b'\n').collect();
    let [presence, key, pin, facts, path] = lines[..] else { return None };
    let text = |bytes: &[u8]| std::str::from_utf8(bytes).ok().map(str::to_owned);
    let known = |text: String| Some(text).filter(|text| text != "-" && !text.is_empty());
    let facts = text(facts)?;
    let facts: Vec<_> = facts.split(' ').collect();
    let [mode, _, _, _, _, _, writable] = facts[..] else { return None };
    let is_octal = !mode.is_empty() && mode.bytes().all(|byte| (b'0'..=b'7').contains(&byte));
    Some(Ident {
        presence: match presence {
            b"file" => Presence::File,
            b"dir" => Presence::Directory,
            b"none" => Presence::None,
            b"denied" => Presence::Denied,
            b"link" | b"other" => Presence::Other,
            _ => return None,
        },
        key: known(text(key)?),
        pin: known(text(pin)?),
        mode: is_octal.then(|| mode.to_owned()),
        writable: writable == "1",
        path: Some(path.to_vec()).filter(|path| path.first() == Some(&b'/'))?,
    })
}

#[cfg(test)]
pub const SOURCE: &str = AGENT;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        let line = command_line();
        // Some servers do not take more than 9000 bytes.
        println!("{} bytes", line.len());
        assert!(line.len() < 6000 && line.is_ascii(), "{}", line.len());
        assert!(!UNPACK.contains(['\'', '!', '\\', '\n']), "{UNPACK}");
        assert_eq!(line.matches('\'').count(), 4);
    }

    #[test]
    fn words() {
        assert_eq!(word(b"/a-b_c.d/x"), "/a-b_c.d/x");
        assert_eq!(word(b"a b\n$\\\xff"), "a\\0040b\\0012\\0044\\0134\\0377");
        assert!(path_word(b"relative").is_err() && path_word(b"/a\0b").is_err());
    }

    #[test]
    fn reasons() {
        let reason = |errors| reason(errors, &io::ErrorKind::UnexpectedEof.into());
        let denied = "me@jump-1: Permission denied (publickey).\r\n";
        assert_eq!(reason(denied), "permission denied (publickey)");
        let text = "Warning: x\nHost key verification failed.\n";
        assert_eq!(reason(text), "host key verification failed");
        assert_eq!(reason("ssh: connect to host x port 22: Connection refused"), {
            "ssh: connect to host x port 22: Connection refused"
        });
        assert_eq!(reason(""), "the connection was closed");
        assert_eq!(reason("a\x1b[31mb"), "a[31mb");
    }

    #[test]
    fn answers_that_make_no_sense() {
        let stat = b"81a4 0 0 5 9 1 2 1\nroot\nroot\n-\n-\n-\n";
        let parsed = parse_stat(stat).unwrap();
        assert_eq!((parsed.own.mode, parsed.own.size, parsed.target), (0o100644, 5, None));
        let link = b"a1ff 0 0 5 9 1 2 1\nroot\nUNKNOWN\n-\n-\n-\nx\ny";
        let parsed = parse_stat(link).unwrap();
        assert_eq!(parsed.target.as_deref(), Some(&b"x\ny"[..]));
        assert_eq!((parsed.own.group.as_str(), parsed.followed), ("0", None));
        for text in
            ["", "\n\n\n\n\n\n", "zz 0 0 5 9 1 2 1\na\nb\n-\n-\n-\n", "81a4\na\nb\n-\n-\n-\n"]
        {
            assert_eq!(parse_stat(text.as_bytes()), None, "{text:?}");
        }
        assert_eq!(parse_mode("-rwsr-xr-T"), Some(0o105754));
        assert_eq!(parse_mode("drwxrwxrwt"), Some(0o041777));
        for text in ["", "file\nk\np\n- - - - - - 1\nrelative", "what\nk\np\n- - - - - - 1\n/x"] {
            assert_eq!(parse_ident(text.as_bytes()), None, "{text:?}");
        }
    }
}
