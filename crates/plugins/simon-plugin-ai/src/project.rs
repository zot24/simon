//! Working folder → project: the git repo it belongs to, with worktrees
//! folded into their main repo. Cached — logs repeat the same few folders.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Project {
    /// Root folder (main repo for worktrees), or the folder itself when it
    /// is not in a git repo.
    pub root: PathBuf,
    /// Folder name of `root`.
    pub name: String,
}

#[derive(Default)]
pub struct Resolver {
    cache: HashMap<String, Project>,
    home: Option<PathBuf>,
}

/// Folder layouts tools use for worktrees, so a deleted worktree still
/// folds into its repo: `<repo>/.worktrees/<x>`, `<repo>/.claude/worktrees/<x>`, …
const WORKTREE_MARKERS: &[&str] =
    &["/.worktrees/", "/.claude/worktrees/", "/.codex/worktrees/", "/.git/worktrees/"];

impl Resolver {
    pub fn new(home: Option<PathBuf>) -> Self {
        Self { cache: HashMap::new(), home }
    }

    pub fn resolve(&mut self, cwd: &str) -> Project {
        if let Some(hit) = self.cache.get(cwd) {
            return hit.clone();
        }
        let project = resolve_uncached(Path::new(cwd));
        self.cache.insert(cwd.to_string(), project.clone());
        project
    }

    /// `/Users/me/code/x` → `~/code/x`.
    pub fn display_path(&self, path: &Path) -> String {
        if let Some(home) = &self.home
            && let Ok(rest) = path.strip_prefix(home)
        {
            if rest.as_os_str().is_empty() {
                return "~".to_string();
            }
            return format!("~/{}", rest.display());
        }
        path.display().to_string()
    }
}

fn project_at(root: PathBuf) -> Project {
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string());
    Project { root, name }
}

fn resolve_uncached(cwd: &Path) -> Project {
    // Walk up looking for `.git`.
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        let git = d.join(".git");
        if git.is_dir() {
            return project_at(d.to_path_buf());
        }
        if git.is_file() {
            // Worktree or submodule: `gitdir: <main>/.git/worktrees/<id>`.
            if let Some(main) = main_repo_from_gitfile(&git) {
                return project_at(main);
            }
            return project_at(d.to_path_buf());
        }
        dir = d.parent();
    }
    // Not (or no longer) on disk: fold known worktree layouts by path.
    let text = cwd.to_string_lossy();
    for marker in WORKTREE_MARKERS {
        if let Some(i) = text.find(marker) {
            return project_at(PathBuf::from(&text[..i]));
        }
    }
    project_at(cwd.to_path_buf())
}

fn main_repo_from_gitfile(gitfile: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(gitfile).ok()?;
    let target = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let target = if Path::new(target).is_absolute() {
        PathBuf::from(target)
    } else {
        gitfile.parent()?.join(target)
    };
    // <main>/.git/worktrees/<id> → <main>
    let mut p = target.as_path();
    while let Some(parent) = p.parent() {
        if p.file_name().is_some_and(|n| n == ".git") {
            return Some(parent.to_path_buf());
        }
        p = parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_missing_worktree_paths() {
        let p = resolve_uncached(Path::new("/nonexistent/tower/.worktrees/s16-memory-seam"));
        assert_eq!(p.root, PathBuf::from("/nonexistent/tower"));
        assert_eq!(p.name, "tower");
    }

    #[test]
    fn folds_real_worktree_via_gitfile() {
        let base = std::env::temp_dir().join(format!("simon-ai-proj-{}", std::process::id()));
        let main = base.join("repo");
        let wt = base.join("elsewhere").join("wt");
        std::fs::create_dir_all(main.join(".git").join("worktrees").join("wt")).unwrap();
        std::fs::create_dir_all(wt.join("sub")).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", main.join(".git/worktrees/wt").display()),
        )
        .unwrap();
        let p = resolve_uncached(&wt.join("sub"));
        assert_eq!(p.root, main);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn display_path_abbreviates_home() {
        let r = Resolver::new(Some(PathBuf::from("/Users/me")));
        assert_eq!(r.display_path(Path::new("/Users/me/code/x")), "~/code/x");
        assert_eq!(r.display_path(Path::new("/opt/x")), "/opt/x");
    }
}
