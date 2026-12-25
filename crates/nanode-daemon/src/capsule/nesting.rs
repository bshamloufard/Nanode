//! Repositories inside repositories: which are taken as their own (the
//! capsule and `git.diff` decide alike).

use std::path::Path;

use super::git::Git;

/// What becomes of a repository that was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// It is one of its own.
    Own,
    /// It is a submodule's checkout, or inside one: its outer repository's
    /// business.
    Submodule,
    /// This outer repository tracks files in it (or could not say).
    Tracked(String),
}

/// The repositories taken so far, for the ones inside them.
#[derive(Default)]
pub struct Nesting {
    taken: Vec<String>,
    submodules: Vec<String>,
}

impl Nesting {
    /// Where the repository at `path` belongs. Asked in sorted order, so that
    /// a repository comes before those inside it.
    pub async fn place(&mut self, git: &Git, workspace: &Path, path: &str) -> Place {
        if self.submodules.iter().any(|s| is_under(path, s)) {
            return Place::Submodule;
        }
        let outer = self.taken.iter().filter(|t| is_under(path, t));
        let Some(outer) = outer.max_by_key(|t| t.len()) else {
            return Place::Own;
        };
        match tracked_under(git, workspace, outer, &path[outer.len() + 1..]).await {
            Some(Tracked::Nothing) => Place::Own,
            Some(Tracked::Submodule) => {
                self.submodules.push(path.to_owned());
                Place::Submodule
            }
            Some(Tracked::Files) | None => Place::Tracked(outer.clone()),
        }
    }

    /// The repository at `path` is taken as its own.
    pub fn took(&mut self, path: &str) {
        self.taken.push(path.to_owned());
    }

    pub fn has(&self, path: &str) -> bool {
        self.taken.iter().any(|t| t == path)
    }
}

/// Whether the relative path `path` lies inside the directory `dir`.
pub fn is_under(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// What a repository tracks at or under a path.
enum Tracked {
    Nothing,
    /// A submodule at the path itself.
    Submodule,
    Files,
}

/// What the repository at `workspace/path` tracks at or under `rel` (a
/// path inside it): a submodule's checkout is not captured, nor one whose
/// files the outer one tracks. `None` when git does not say.
async fn tracked_under(git: &Git, workspace: &Path, path: &str, rel: &str) -> Option<Tracked> {
    let spec = format!(":(literal){rel}");
    let args = ["ls-files", "--stage", "-z", "--", &spec];
    let ran = git.run(&workspace.join(path), &args, &[], None).await;
    if !ran.ok {
        return None;
    }
    let submodule = format!("\t{rel}");
    let is_submodule = |e: &[u8]| e.starts_with(b"160000 ") && e.ends_with(submodule.as_bytes());
    Some(match ran.entries().next() {
        None => Tracked::Nothing,
        Some(_) if ran.entries().any(is_submodule) => Tracked::Submodule,
        Some(_) => Tracked::Files,
    })
}
