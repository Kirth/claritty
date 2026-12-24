//! Finding out what paths in output lead to, on the other side.

use std::path::{Path, PathBuf};

use super::agent::{Agent, DIRECTORY, MAX_PATHS, Result, Stat, TYPE};

/// Paths of which the first existing one is wanted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Query(pub Vec<Candidate>);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Candidate {
    /// Absolute, or relative to the first directory from `above` on up that has the entry in it.
    pub path: PathBuf,
    pub above: Option<(PathBuf, &'static str)>,
    /// A symbolic link that leads nowhere is fine.
    pub broken_links: bool,
    pub directories: bool,
}

/// Something that is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub index: usize,
    pub path: PathBuf,
    pub stat: Stat,
    /// Number of entries of a directory that can be read, at most 1001.
    pub entries: Option<usize>,
}

impl Query {
    pub fn run(&self, agent: &mut Agent) -> Result<Option<Found>> {
        let mut paths = Vec::new();
        for (index, candidate) in self.0.iter().take(MAX_PATHS).enumerate() {
            match &candidate.above {
                None => paths.push((index, candidate.path.clone())),
                Some((start, entry)) => {
                    let root = above(agent, start, entry)?;
                    paths.extend(root.map(|root| (index, root.join(&candidate.path))));
                },
            }
        }
        if paths.is_empty() {
            return Ok(None);
        }
        let stats = agent.stat(&paths.iter().map(|(_, path)| bytes(path)).collect::<Vec<_>>())?;
        let found = paths.into_iter().zip(stats).find_map(|((index, path), stat)| {
            let stat = stat?;
            let candidate = &self.0[index];
            let facts = stat.followed.as_ref().or(stat.target.is_none().then_some(&stat.own));
            let fits = match facts {
                Some(facts) => candidate.directories || facts.mode & TYPE != DIRECTORY,
                None => candidate.broken_links,
            };
            fits.then_some(Found { index, path, stat, entries: None })
        });
        let Some(mut found) = found else { return Ok(None) };
        let facts = found.stat.followed.as_ref().unwrap_or(&found.stat.own);
        if facts.mode & TYPE == DIRECTORY {
            found.entries = match agent.count(bytes(&found.path)) {
                Err(err) if err.is_broken() => return Err(err),
                count => count.ok(),
            };
        }
        Ok(Some(found))
    }
}

/// The first directory from `start` on up that has an entry with some name.
fn above(agent: &mut Agent, start: &Path, entry: &str) -> Result<Option<PathBuf>> {
    let directories: Vec<&Path> = start.ancestors().take(MAX_PATHS).collect();
    let entries: Vec<PathBuf> = directories.iter().map(|path| path.join(entry)).collect();
    let stats = agent.stat(&entries.iter().map(|path| bytes(path)).collect::<Vec<_>>())?;
    Ok(stats.iter().position(Option::is_some).map(|index| directories[index].into()))
}

/// A path over there as the bytes it consists of.
pub fn bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}
