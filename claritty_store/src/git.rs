//! Git branch and commit of a directory, read straight from `.git`.

use std::fs;
use std::path::{Path, PathBuf};

/// Repository state at the time a command ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitContext {
    /// Checked out branch, `None` for a detached HEAD.
    pub branch: Option<String>,

    /// Full hash of HEAD, `None` for a branch without commits.
    pub commit: Option<String>,
}

/// Find the repository containing `cwd` and read its HEAD.
///
/// Walks up the parent directories looking for `.git`, which may be a directory or, for worktrees
/// and submodules, a file pointing at the real git directory. Does not run `git`.
pub fn git_context(cwd: &Path) -> Option<GitContext> {
    for dir in cwd.ancestors() {
        let dot_git = dir.join(".git");
        let git_dir = match fs::metadata(&dot_git) {
            Ok(meta) if meta.is_dir() => dot_git,
            Ok(meta) if meta.is_file() => match resolve_git_file(dir, &dot_git) {
                Some(git_dir) => git_dir,
                None => return None,
            },
            _ => continue,
        };
        return read_head(&git_dir);
    }
    None
}

/// Follow a `.git` file (`gitdir: PATH`).
fn resolve_git_file(dir: &Path, dot_git: &Path) -> Option<PathBuf> {
    let content = fs::read_to_string(dot_git).ok()?;
    let target = content.lines().find_map(|line| line.strip_prefix("gitdir:"))?.trim();
    if target.is_empty() {
        return None;
    }
    let target = dir.join(target);
    target.is_dir().then_some(target)
}

fn read_head(git_dir: &Path) -> Option<GitContext> {
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();

    // Linked worktrees keep their refs in the main repository's directory.
    let common_dir = fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|rel| git_dir.join(rel.trim()))
        .filter(|path| path.is_dir());
    let mut dirs = vec![git_dir.to_path_buf()];
    dirs.extend(common_dir);

    match head.strip_prefix("ref:") {
        Some(reference) => {
            let reference = reference.trim();
            let branch = reference
                .strip_prefix("refs/heads/")
                .or_else(|| reference.strip_prefix("refs/"))
                .unwrap_or(reference)
                .to_owned();
            let commit = resolve_ref(&dirs, reference);
            Some(GitContext { branch: Some(branch), commit })
        },
        None if is_hash(head) => Some(GitContext { branch: None, commit: Some(head.to_owned()) }),
        None => None,
    }
}

fn is_hash(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Resolve a ref to a hash, trying loose refs before `packed-refs`.
fn resolve_ref(dirs: &[PathBuf], reference: &str) -> Option<String> {
    // Never follow a ref out of the git directory.
    if reference.split('/').any(|part| part == ".." || part.is_empty()) {
        return None;
    }

    for dir in dirs {
        if let Ok(content) = fs::read_to_string(dir.join(reference)) {
            let content = content.trim();
            if is_hash(content) {
                return Some(content.to_owned());
            }
        }
    }

    for dir in dirs {
        let Ok(packed) = fs::read_to_string(dir.join("packed-refs")) else { continue };
        for line in packed.lines() {
            if line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((hash, name)) = line.split_once(' ') {
                if name.trim() == reference && is_hash(hash) {
                    return Some(hash.to_owned());
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH_A: &str = "0123456789abcdef0123456789abcdef01234567";
    const HASH_B: &str = "fedcba9876543210fedcba9876543210fedcba98";

    #[test]
    fn normal_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let git = tmp.path().join(".git");
        fs::create_dir_all(git.join("refs/heads/feature")).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        fs::write(git.join("refs/heads/feature/x"), format!("{HASH_A}\n")).unwrap();

        let ctx = git_context(tmp.path()).unwrap();
        assert_eq!(ctx.branch.as_deref(), Some("feature/x"));
        assert_eq!(ctx.commit.as_deref(), Some(HASH_A));
    }

    #[test]
    fn walks_up_from_subdirectory() {
        let tmp = tempfile::tempdir().unwrap();
        let git = tmp.path().join(".git");
        fs::create_dir_all(git.join("refs/heads")).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(git.join("refs/heads/main"), HASH_A).unwrap();
        let deep = tmp.path().join("a/b/c");
        fs::create_dir_all(&deep).unwrap();

        let ctx = git_context(&deep).unwrap();
        assert_eq!(ctx.branch.as_deref(), Some("main"));
        assert_eq!(ctx.commit.as_deref(), Some(HASH_A));
    }

    #[test]
    fn worktree_git_file() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main/.git");
        let wt_git = main.join("worktrees/wt");
        fs::create_dir_all(main.join("refs/heads")).unwrap();
        fs::create_dir_all(&wt_git).unwrap();
        fs::write(main.join("refs/heads/topic"), format!("{HASH_B}\n")).unwrap();
        fs::write(wt_git.join("HEAD"), "ref: refs/heads/topic\n").unwrap();
        fs::write(wt_git.join("commondir"), "../..\n").unwrap();

        let work = tmp.path().join("wt");
        fs::create_dir_all(work.join("src")).unwrap();
        fs::write(work.join(".git"), format!("gitdir: {}\n", wt_git.display())).unwrap();

        let ctx = git_context(&work.join("src")).unwrap();
        assert_eq!(ctx.branch.as_deref(), Some("topic"));
        assert_eq!(ctx.commit.as_deref(), Some(HASH_B));
    }

    #[test]
    fn git_file_with_relative_path() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("modules/sub");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("HEAD"), format!("{HASH_A}\n")).unwrap();
        let work = tmp.path().join("sub");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join(".git"), "gitdir: ../modules/sub\n").unwrap();

        let ctx = git_context(&work).unwrap();
        assert_eq!(ctx, GitContext { branch: None, commit: Some(HASH_A.into()) });
    }

    #[test]
    fn detached_head() {
        let tmp = tempfile::tempdir().unwrap();
        let git = tmp.path().join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("HEAD"), format!("{HASH_A}\n")).unwrap();

        let ctx = git_context(tmp.path()).unwrap();
        assert_eq!(ctx.branch, None);
        assert_eq!(ctx.commit.as_deref(), Some(HASH_A));
    }

    #[test]
    fn packed_refs() {
        let tmp = tempfile::tempdir().unwrap();
        let git = tmp.path().join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/release\n").unwrap();
        fs::write(
            git.join("packed-refs"),
            format!(
                "# pack-refs with: peeled fully-peeled sorted\n{HASH_B} refs/heads/other\n{HASH_A} \
                 refs/heads/release\n^{HASH_B}\n"
            ),
        )
        .unwrap();

        let ctx = git_context(tmp.path()).unwrap();
        assert_eq!(ctx.branch.as_deref(), Some("release"));
        assert_eq!(ctx.commit.as_deref(), Some(HASH_A));
    }

    #[test]
    fn loose_ref_wins_over_packed() {
        let tmp = tempfile::tempdir().unwrap();
        let git = tmp.path().join(".git");
        fs::create_dir_all(git.join("refs/heads")).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/m\n").unwrap();
        fs::write(git.join("refs/heads/m"), HASH_A).unwrap();
        fs::write(git.join("packed-refs"), format!("{HASH_B} refs/heads/m\n")).unwrap();

        assert_eq!(git_context(tmp.path()).unwrap().commit.as_deref(), Some(HASH_A));
    }

    #[test]
    fn unborn_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let git = tmp.path().join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        let ctx = git_context(tmp.path()).unwrap();
        assert_eq!(ctx, GitContext { branch: Some("main".into()), commit: None });
    }

    #[test]
    fn broken_git_file() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(".git"), "gitdir: /does/not/exist\n").unwrap();
        assert_eq!(git_context(tmp.path()), None);
    }
}
