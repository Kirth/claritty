//! Directories that paths in output start from, other than the one of the command.
//!
//! git and cargo print some paths relative to the top of the repository or workspace, wherever they
//! were started. Looks at the file system, so only for worker threads.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::claritty::overlay::links::resolve::same_file;

/// Most directories looked at on the way up.
const MAX_LEVELS: usize = 64;

/// Largest manifest read, in bytes.
const MAX_MANIFEST: u64 = 1 << 20;

/// A directory found by walking up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Root {
    /// Working tree of a git repository, the submodule if it is one.
    Repository,
    /// Workspace of a cargo package, or the package itself if it is in none.
    Workspace,
    /// The cargo package, unless commands there are about others as well.
    Package,
}

impl Root {
    /// Walk up from a directory.
    pub fn find(self, start: &Path) -> Option<PathBuf> {
        // This is how these programs see it: they ask where they are, and do not know about
        // symbolic links on the way there.
        let real = fs::canonicalize(start).ok()?;
        let (level, root) = match self {
            Self::Repository => above(&real, is_repository)?,
            Self::Workspace => workspace(&real)?,
            Self::Package => {
                let (level, package) = above(&real, |path| manifest(path).is_some())?;
                let manifest = manifest(&package)?;
                let has_members =
                    manifest.get("workspace").is_some_and(|w| w.get("default-members").is_some());
                (manifest.contains_key("package") && !has_members).then_some((level, package))?
            },
        };

        // Use the name the user knows if it leads to the same place.
        let known: PathBuf = start.components().collect();
        let known = known.ancestors().nth(level).filter(|known| {
            let metadata = fs::metadata(known).ok().zip(fs::metadata(&root).ok());
            metadata.is_some_and(|(known, root)| same_file(&known, &root))
        });
        Some(known.map(Path::to_owned).unwrap_or(root))
    }
}

/// The first directory for which something is true, and how many levels up it is.
fn above(start: &Path, is_root: impl Fn(&Path) -> bool) -> Option<(usize, PathBuf)> {
    let mut levels = start.ancestors().take(MAX_LEVELS).enumerate();
    levels.find(|(_, path)| is_root(path)).map(|(level, path)| (level, path.to_owned()))
}

fn is_repository(path: &Path) -> bool {
    // It is a file in submodules and additional working trees.
    let git = path.join(".git");
    fs::metadata(&git).is_ok_and(|metadata| metadata.is_file() || git.join("HEAD").exists())
}

fn manifest(directory: &Path) -> Option<Table> {
    let file = fs::File::open(directory.join("Cargo.toml")).ok()?;
    let mut text = String::new();
    file.take(MAX_MANIFEST).read_to_string(&mut text).ok()?;
    text.parse().ok()
}

/// Find the root of a workspace in the way cargo does.
fn workspace(start: &Path) -> Option<(usize, PathBuf)> {
    let (level, package) = above(start, |path| path.join("Cargo.toml").is_file())?;
    // While it is being edited it may not be readable, but its place is still known.
    let own = manifest(&package).unwrap_or_default();
    if own.contains_key("workspace") {
        return Some((level, package));
    }
    if own.get("package").is_some_and(|package| package.get("workspace").is_some()) {
        // It can be anywhere.
        return None;
    }

    let parents = package.ancestors().enumerate().skip(1).take(MAX_LEVELS);
    for (levels, path) in parents {
        let Some(manifest) = manifest(path) else { continue };
        let Some(workspace) = manifest.get("workspace") else { continue };
        let lists = |key: &str| {
            let paths = workspace.get(key).and_then(Value::as_array).into_iter().flatten();
            paths.filter_map(Value::as_str).any(|listed| package.starts_with(path.join(listed)))
        };
        if lists("exclude") && !lists("members") {
            break;
        }
        return Some((level + levels, path.to_owned()));
    }
    Some((level, package))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (file, text) in files {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    fn find(root: Root, dir: &tempfile::TempDir, start: &str) -> Option<String> {
        let found = root.find(&dir.path().join(start))?;
        Some(found.strip_prefix(dir.path()).ok()?.to_str()?.to_owned())
    }

    #[test]
    fn repositories() {
        let dir = tree(&[
            ("repo/.git/HEAD", ""),
            ("repo/src/deep/x", ""),
            ("repo/sub/.git", "gitdir: ../.git/modules/sub"),
            ("repo/sub/src/x", ""),
            // Not a repository.
            ("repo/fake/.git/x", ""),
        ]);
        let find = |start| find(Root::Repository, &dir, start);
        assert_eq!(find("repo").as_deref(), Some("repo"));
        assert_eq!(find("repo/src/deep").as_deref(), Some("repo"));
        assert_eq!(find("repo/sub/src").as_deref(), Some("repo/sub"));
        assert_eq!(find("repo/fake").as_deref(), Some("repo"));
        assert_eq!(find("repo/gone"), None);
        assert_eq!(find("."), None);
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links() {
        use std::os::unix::fs::symlink;

        let dir = tree(&[("a/repo/.git/HEAD", ""), ("a/repo/src/x", ""), ("b/.git/HEAD", "")]);
        symlink("a", dir.path().join("link")).unwrap();
        symlink("../a/repo/src", dir.path().join("b/src")).unwrap();
        // Keeps the name it was reached by, but only if that is where it is.
        assert_eq!(find(Root::Repository, &dir, "link/repo/src").as_deref(), Some("link/repo"));
        let real = fs::canonicalize(dir.path().join("a/repo")).unwrap();
        assert_eq!(Root::Repository.find(&dir.path().join("b/src")), Some(real));
    }

    #[test]
    fn workspaces() {
        let package = "[package]\nname = \"x\"\n";
        let dir = tree(&[
            (
                "ws/Cargo.toml",
                "[package]\nname = \"ws\"\n[workspace]\nmembers = [\"member\"]\nexclude = \
                 [\"other\"]\n",
            ),
            ("ws/member/Cargo.toml", package),
            ("ws/member/src/x", ""),
            ("ws/other/Cargo.toml", package),
            ("ws/broken/Cargo.toml", "[package"),
            ("ws/pointing/Cargo.toml", "[package]\nname = \"x\"\nworkspace = \"../elsewhere\"\n"),
            ("alone/Cargo.toml", package),
            ("alone/src/x", ""),
            ("virtual/Cargo.toml", "[workspace]\nmembers = [\"a\"]\n"),
            ("virtual/a/Cargo.toml", package),
        ]);
        let workspace = |start| find(Root::Workspace, &dir, start);
        assert_eq!(workspace("ws").as_deref(), Some("ws"));
        assert_eq!(workspace("ws/member/src").as_deref(), Some("ws"));
        assert_eq!(workspace("ws/other").as_deref(), Some("ws/other"));
        assert_eq!(workspace("ws/broken").as_deref(), Some("ws"));
        assert_eq!(workspace("ws/pointing"), None);
        assert_eq!(workspace("alone/src").as_deref(), Some("alone"));
        assert_eq!(workspace("virtual/a").as_deref(), Some("virtual"));
        assert_eq!(workspace("."), None);

        let package = |start| find(Root::Package, &dir, start);
        assert_eq!(package("ws/member/src").as_deref(), Some("ws/member"));
        assert_eq!(package("ws").as_deref(), Some("ws"));
        assert_eq!(package("virtual"), None);
    }
}
