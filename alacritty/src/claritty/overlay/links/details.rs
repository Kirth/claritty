//! Metadata of a file for the hover card. Reads the file system, so only for worker threads.

use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::claritty::overlay::links::resolve::{EntryCount, count_entries};

/// What there is to know about a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    pub kind: FileKind,
    /// Size in bytes, of files.
    pub size: Option<u64>,
    /// Number of entries, of directories which can be read.
    pub entries: Option<EntryCount>,
    pub modified: Option<SystemTime>,
    /// Permission bits, with the special ones.
    pub mode: Option<u32>,
    /// Names of the owner and group, or their numbers.
    pub owner: Option<(String, String)>,
    /// Where a symbolic link leads. Everything else is about what is there, if it exists.
    pub link: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Directory,
    File,
    Executable,
    Socket,
    Pipe,
    BlockDevice,
    CharacterDevice,
    Unknown,
    /// A symbolic link to nothing.
    BrokenLink,
}

impl Details {
    /// `None` if there is nothing at the path.
    pub fn read(path: &Path) -> Option<Self> {
        let own = fs::symlink_metadata(path).ok()?;
        let link = own.is_symlink().then(|| fs::read_link(path).unwrap_or_default());
        let (kind, metadata) = match (&link, fs::metadata(path)) {
            (_, Ok(metadata)) => (FileKind::new(&metadata), metadata),
            (Some(_), Err(_)) => (FileKind::BrokenLink, own),
            (None, Err(_)) => return None,
        };

        let is_file = matches!(kind, FileKind::File | FileKind::Executable);
        Some(Self {
            kind,
            size: is_file.then_some(metadata.len()),
            entries: (kind == FileKind::Directory).then(|| count_entries(path)).flatten(),
            modified: metadata.modified().ok(),
            // The permissions of a link itself mean nothing.
            mode: (kind != FileKind::BrokenLink).then(|| mode(&metadata)).flatten(),
            owner: owner(&metadata),
            link,
        })
    }
}

impl FileKind {
    fn new(metadata: &Metadata) -> Self {
        if metadata.is_dir() {
            Self::Directory
        } else if metadata.is_file() {
            let executable = mode(metadata).is_some_and(|mode| mode & 0o111 != 0);
            if executable { Self::Executable } else { Self::File }
        } else {
            Self::special(metadata)
        }
    }

    #[cfg(unix)]
    fn special(metadata: &Metadata) -> Self {
        use std::os::unix::fs::FileTypeExt;
        let file_type = metadata.file_type();
        if file_type.is_socket() {
            Self::Socket
        } else if file_type.is_fifo() {
            Self::Pipe
        } else if file_type.is_block_device() {
            Self::BlockDevice
        } else if file_type.is_char_device() {
            Self::CharacterDevice
        } else {
            Self::Unknown
        }
    }

    #[cfg(not(unix))]
    fn special(_: &Metadata) -> Self {
        Self::Unknown
    }
}

#[cfg(unix)]
fn mode(metadata: &Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode(_: &Metadata) -> Option<u32> {
    None
}

#[cfg(unix)]
fn owner(metadata: &Metadata) -> Option<(String, String)> {
    use std::os::unix::fs::MetadataExt;
    let (uid, gid) = (metadata.uid(), metadata.gid());
    let user = user_name(uid).unwrap_or_else(|| uid.to_string());
    let group = group_name(gid).unwrap_or_else(|| gid.to_string());
    Some((user, group))
}

#[cfg(not(unix))]
fn owner(_: &Metadata) -> Option<(String, String)> {
    None
}

/// Size of the buffer for what the user database has on one user or group.
///
/// Groups list their members; one with more than fit is shown by its number.
#[cfg(unix)]
const NAME_BUFFER: usize = 16 * 1024;

#[cfg(unix)]
fn user_name(uid: u32) -> Option<String> {
    let mut buffer = vec![0; NAME_BUFFER];
    let mut found = std::ptr::null_mut();
    // SAFETY: `libc::passwd` is plain data. The function writes to it and to `buffer`, within the
    // length given, and points `found` to it only on success. The name points into `buffer`,
    // which is alive until it was copied.
    unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        libc::getpwuid_r(uid, &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut found);
        (!found.is_null()).then(|| copy_name(entry.pw_name)).flatten()
    }
}

#[cfg(unix)]
fn group_name(gid: u32) -> Option<String> {
    let mut buffer = vec![0; NAME_BUFFER];
    let mut found = std::ptr::null_mut();
    // SAFETY: like in `user_name`.
    unsafe {
        let mut entry: libc::group = std::mem::zeroed();
        libc::getgrgid_r(gid, &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut found);
        (!found.is_null()).then(|| copy_name(entry.gr_name)).flatten()
    }
}

/// # Safety
///
/// `name` is null or points to a C string.
#[cfg(unix)]
unsafe fn copy_name(name: *const libc::c_char) -> Option<String> {
    if name.is_null() {
        return None;
    }
    // SAFETY: up to the caller.
    let name = unsafe { std::ffi::CStr::from_ptr(name) };
    Some(name.to_string_lossy().into_owned()).filter(|name| !name.is_empty())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

    #[test]
    fn kinds() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        fs::write(path("file"), "12345").unwrap();
        fs::set_permissions(path("file"), fs::Permissions::from_mode(0o640)).unwrap();
        fs::write(path("run"), "").unwrap();
        fs::set_permissions(path("run"), fs::Permissions::from_mode(0o4755)).unwrap();
        fs::create_dir(path("dir")).unwrap();
        fs::write(path("dir/x"), "").unwrap();
        let _socket = UnixListener::bind(path("socket")).unwrap();
        symlink("file", path("link")).unwrap();
        symlink("dir", path("dir-link")).unwrap();
        symlink("gone", path("broken")).unwrap();

        let read = |name: &str| Details::read(&path(name)).unwrap();
        let file = read("file");
        assert_eq!((file.kind, file.size, file.mode), (FileKind::File, Some(5), Some(0o640)));
        assert_eq!((file.link, file.entries), (None, None));
        assert!(file.modified.is_some());
        let (user, group) = file.owner.unwrap();
        assert!(!user.is_empty() && !group.is_empty());

        let run = read("run");
        assert_eq!((run.kind, run.mode), (FileKind::Executable, Some(0o4755)));
        assert_eq!(read("socket").kind, FileKind::Socket);
        assert_eq!(read("dir").entries, Some(EntryCount { count: 1, more: false }));

        // Links show what they lead to.
        let link = read("link");
        assert_eq!((link.kind, link.size), (FileKind::File, Some(5)));
        assert_eq!(link.link, Some("file".into()));
        assert_eq!(read("dir-link").entries, Some(EntryCount { count: 1, more: false }));
        let broken = read("broken");
        assert_eq!((broken.kind, broken.mode), (FileKind::BrokenLink, None));
        assert_eq!(broken.link, Some("gone".into()));

        assert_eq!(Details::read(&path("gone")), None);
    }

    #[test]
    fn names_of_owners() {
        // Root has a name everywhere, nobody has this number.
        assert_eq!(user_name(0).as_deref(), Some("root"));
        assert_eq!(user_name(4_123_456_789), None);
        assert_eq!(group_name(4_123_456_789), None);
    }
}
