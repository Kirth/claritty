//! The connection to an agent: a program with pipes to talk over.
//!
//! Everything here blocks, but never for longer than [`IDLE`] without any progress, and only on the
//! thread of a [channel](super::channel).

use std::ffi::OsString;
use std::fmt::Debug;
use std::io;
#[cfg(unix)]
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

/// Longest time without a single byte in either direction while something is expected.
pub const IDLE: Duration = Duration::from_secs(30);

/// Most bytes kept of what the program says about errors.
#[cfg(unix)]
const MAX_ERRORS: u64 = 4096;

/// A way to start an agent.
pub trait Transport: Send + Debug {
    /// Start an agent that answers with `nonce` first.
    fn open(&self, nonce: &str) -> io::Result<Pipe>;
}

/// Runs a program that has the agent on its input and output, like `ssh`.
#[derive(Debug, Clone, Default)]
pub struct Program {
    /// Program and arguments. What [`NONCE`](super::agent::NONCE) stands for is replaced.
    pub command: Vec<String>,
    /// What it gets first.
    pub input: Vec<u8>,
    /// All of its environment, `None` for that of this process.
    pub environment: Option<Vec<(OsString, OsString)>>,
    pub directory: Option<PathBuf>,
}

/// Ends the connection from any thread.
#[derive(Debug, Clone, Default)]
pub struct Stopper(Arc<Mutex<Option<Child>>>);

impl Stopper {
    pub fn stop(&self) {
        if let Some(mut child) = self.0.lock().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Input and output of an agent.
#[derive(Debug)]
pub struct Pipe {
    /// `None` once it was closed.
    #[cfg(unix)]
    input: Option<std::process::ChildStdin>,
    #[cfg(unix)]
    output: std::process::ChildStdout,
    errors: Arc<Mutex<Vec<u8>>>,
    buffer: Vec<u8>,
    position: usize,
    stopper: Stopper,
    /// See [`IDLE`].
    pub idle: Duration,
}

impl Transport for Program {
    #[cfg(not(unix))]
    fn open(&self, _: &str) -> io::Result<Pipe> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    #[cfg(unix)]
    fn open(&self, nonce: &str) -> io::Result<Pipe> {
        use std::os::unix::process::CommandExt;

        let mut words = self.command.iter().map(|word| word.replace(super::agent::NONCE, nonce));
        let mut command = Command::new(words.next().unwrap_or_default());
        command.args(words);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Not reached by signals for what runs in the terminal Claritty was started from.
        command.process_group(0);
        if let Some(environment) = &self.environment {
            command.env_clear().envs(environment.iter().cloned());
        }
        if let Some(directory) = &self.directory {
            command.current_dir(directory);
        }
        // No window that asks for a password either.
        command.env("SSH_ASKPASS_REQUIRE", "never");
        let mut child = command.spawn()?;

        let missing = || io::Error::from(ErrorKind::BrokenPipe);
        let input = child.stdin.take().ok_or_else(missing)?;
        let output = child.stdout.take().ok_or_else(missing)?;
        let stderr = child.stderr.take().ok_or_else(missing)?;
        let stopper = Stopper(Arc::new(Mutex::new(Some(child))));
        set_nonblocking(&input)?;
        set_nonblocking(&output)?;

        let errors = Arc::new(Mutex::new(Vec::new()));
        let kept = errors.clone();
        std::thread::Builder::new().name("claritty remote errors".into()).spawn(move || {
            let mut stderr = stderr;
            let mut chunk = [0; 1024];
            while let Ok(count @ 1..) = stderr.read(&mut chunk) {
                let mut kept = kept.lock();
                kept.extend_from_slice(&chunk[..count]);
                // The last ones are what matters.
                let excess = (kept.len() as u64).saturating_sub(MAX_ERRORS) as usize;
                kept.drain(..excess);
            }
        })?;
        let (buffer, position) = (Vec::new(), 0);
        let input = Some(input);
        let mut pipe =
            Pipe { input, output, errors, buffer, position, stopper, idle: IDLE };
        // If it is gone already, it said why.
        let _ = pipe.write(&self.input);
        Ok(pipe)
    }
}

#[cfg(unix)]
fn set_nonblocking(file: &impl std::os::fd::AsRawFd) -> io::Result<()> {
    let fd = file.as_raw_fd();
    // SAFETY: only changes a flag of a descriptor that is open for as long as `file` lives.
    let result = unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 { flags } else { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) }
    };
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Wait until a descriptor is ready.
#[cfg(unix)]
fn wait(file: &impl std::os::fd::AsRawFd, events: libc::c_short, end: Instant) -> io::Result<()> {
    loop {
        let rest = end.saturating_duration_since(Instant::now());
        if rest.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        let milliseconds = rest.as_millis().clamp(1, 60_000) as libc::c_int;
        let mut poll = libc::pollfd { fd: file.as_raw_fd(), events, revents: 0 };
        // SAFETY: `poll` is one valid structure.
        match unsafe { libc::poll(&mut poll, 1, milliseconds) } {
            0 => (),
            count if count > 0 => return Ok(()),
            _ => {
                let err = io::Error::last_os_error();
                if err.kind() != ErrorKind::Interrupted {
                    return Err(err);
                }
            },
        }
    }
}

impl Pipe {
    pub fn stopper(&self) -> Stopper {
        self.stopper.clone()
    }

    /// What the program said about errors so far.
    pub fn errors(&self) -> String {
        String::from_utf8_lossy(&self.errors.lock()).into_owned()
    }

    /// Get more of the output into the buffer. An end is an error, as nobody asked for that.
    #[cfg(unix)]
    fn fill(&mut self, end: Instant) -> io::Result<()> {
        self.buffer.clear();
        self.position = 0;
        self.buffer.resize(64 * 1024, 0);
        let count = loop {
            match self.output.read(&mut self.buffer) {
                Ok(count) => break count,
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    if let Err(err) = wait(&self.output, libc::POLLIN, end) {
                        self.buffer.clear();
                        return Err(err);
                    }
                },
                Err(err) if err.kind() == ErrorKind::Interrupted => (),
                Err(err) => {
                    self.buffer.clear();
                    return Err(err);
                },
            }
        };
        self.buffer.truncate(count);
        if count == 0 { Err(ErrorKind::UnexpectedEof.into()) } else { Ok(()) }
    }

    #[cfg(not(unix))]
    fn fill(&mut self, _: Instant) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Read a line of at most `limit` bytes, without its end.
    pub fn read_line(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        let end = Instant::now() + self.idle;
        let mut line = Vec::new();
        loop {
            let rest = &self.buffer[self.position..];
            let found = rest.iter().position(|byte| *byte == b'\n');
            let taken = found.unwrap_or(rest.len());
            if line.len() + taken > limit {
                return Err(io::ErrorKind::InvalidData.into());
            }
            line.extend_from_slice(&rest[..taken]);
            self.position += taken + usize::from(found.is_some());
            if found.is_some() {
                return Ok(line);
            }
            self.fill(end)?;
        }
    }

    /// Hand `count` bytes to `take`, a piece at a time.
    pub fn read_bytes(
        &mut self,
        count: u64,
        take: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut left = count;
        while left > 0 {
            if self.position == self.buffer.len() {
                self.fill(Instant::now() + self.idle)?;
            }
            let rest = &self.buffer[self.position..];
            let taken = usize::try_from(left).unwrap_or(usize::MAX).min(rest.len());
            take(&rest[..taken])?;
            self.position += taken;
            left -= taken as u64;
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        let input = self.input.as_mut().ok_or(ErrorKind::BrokenPipe)?;
        while !bytes.is_empty() {
            match input.write(&bytes[..bytes.len().min(64 * 1024)]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(count) => bytes = &bytes[count..],
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    wait(input, libc::POLLOUT, Instant::now() + self.idle)?;
                },
                Err(err) if err.kind() == ErrorKind::Interrupted => (),
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn write(&mut self, _: &[u8]) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, unix))]
impl Pipe {
    pub fn close_input(&mut self) {
        self.input = None;
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        self.stopper.stop();
    }
}
