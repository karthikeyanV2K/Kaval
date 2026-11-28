//! AFOT worktrees: thin, async wrappers around `git worktree` plus a
//! one-file-one-owner registry.
//!
//! The [`WorktreeManager`] shells out to `git` (via [`tokio::process::Command`])
//! to create, remove and list worktrees for a repository. Every builder in a
//! swarm gets its own worktree so parallel edits never collide; the owner
//! registry enforces a single writer per path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use thiserror::Error;
use tokio::process::Command;

/// Errors produced by worktree operations and the owner registry.
#[derive(Debug, Error)]
pub enum WorktreeError {
    /// A `git` invocation failed; carries the trimmed stderr.
    #[error("git error: {0}")]
    Git(String),
    /// The requested worktree path is unknown to the manager.
    #[error("worktree not found: {0}")]
    NotFound(PathBuf),
    /// An I/O error from the filesystem or process layer.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// A second, different owner tried to claim an already-claimed path.
    #[error("worktree already claimed by {owner}: {path}")]
    Conflict { path: PathBuf, owner: String },
}

/// Convenience result alias used throughout this crate.
pub type Result<T> = std::result::Result<T, WorktreeError>;

/// A git worktree: its checkout directory and the branch it has checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// Absolute path to the worktree checkout.
    pub path: PathBuf,
    /// Branch checked out in the worktree (short name, no `refs/heads/`).
    pub branch: String,
}

impl Worktree {
    /// Construct a worktree value directly (primarily for tests).
    pub fn new(path: impl Into<PathBuf>, branch: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            branch: branch.into(),
        }
    }
}

/// Creates, removes and lists git worktrees and tracks per-path ownership.
#[derive(Debug, Clone)]
pub struct WorktreeManager {
    repo: PathBuf,
    root: PathBuf,
    owners: Arc<Mutex<HashMap<PathBuf, String>>>,
}

impl WorktreeManager {
    /// Create a manager for `repo`, storing worktrees beside the repository in
    /// a sibling `<repo-name>-worktrees` directory (or the temp dir if the
    /// repository has no parent).
    pub fn new(repo: impl Into<PathBuf>) -> Self {
        let repo = repo.into();
        let root = default_root(&repo);
        Self::with_root(repo, root)
    }

    /// Create a manager that materialises worktrees under `root`.
    pub fn with_root(repo: impl Into<PathBuf>, root: impl Into<PathBuf>) -> Self {
        Self {
            repo: repo.into(),
            root: root.into(),
            owners: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The repository this manager operates on.
    pub fn repo(&self) -> &Path {
        &self.repo
    }

    /// The directory new worktrees are created under.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Add a worktree on a new branch `branch`, based on `base` (a branch name
    /// or commit-ish such as `HEAD`).
    pub async fn create(&self, branch: &str, base: &str) -> Result<Worktree> {
        let path = self.root.join(sanitize(branch));
        let _ = tokio::fs::create_dir_all(&self.root).await;
        // `-b` creates the branch; `base` is the start point.
        git_output(
            &self.repo,
            &["worktree", "add", "-b", branch, &path_string(&path), base],
        )
        .await?;
        Ok(Worktree {
            path,
            branch: branch.to_string(),
        })
    }

    /// Remove the worktree at `path` and drop any owner claim on it.
    pub async fn remove(&self, path: &Path) -> Result<()> {
        git_output(
            &self.repo,
            &["worktree", "remove", "--force", &path_string(path)],
        )
        .await?;
        self.release(path);
        Ok(())
    }

    /// List every worktree known to the repository.
    pub async fn list(&self) -> Result<Vec<Worktree>> {
        let out = git_output(&self.repo, &["worktree", "list", "--porcelain"]).await?;
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(parse_porcelain(&text))
    }

    /// The short branch name currently checked out at `path`.
    pub async fn current_branch(&self, path: &Path) -> Result<String> {
        let out = git_output(path, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
        let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(branch)
    }

    /// Claim `path` for `owner`. Re-claiming with the same owner is allowed;
    /// a different owner receives [`WorktreeError::Conflict`].
    pub fn claim(&self, path: &Path, owner: &str) -> Result<()> {
        let mut owners = self.owners.lock().unwrap();
        match owners.get(path) {
            Some(existing) if existing == owner => Ok(()),
            Some(existing) => Err(WorktreeError::Conflict {
                path: path.to_path_buf(),
                owner: existing.clone(),
            }),
            None => {
                owners.insert(path.to_path_buf(), owner.to_string());
                Ok(())
            }
        }
    }

    /// The owner of `path`, if any.
    pub fn owner_of(&self, path: &Path) -> Option<String> {
        self.owners.lock().unwrap().get(path).cloned()
    }

    /// Release any claim on `path`. Returns `true` if a claim was removed.
    pub fn release(&self, path: &Path) -> bool {
        self.owners.lock().unwrap().remove(path).is_some()
    }
}

fn default_root(repo: &Path) -> PathBuf {
    let name = repo
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "repo".to_string());
    match repo.parent() {
        Some(parent) => parent.join(format!("{name}-worktrees")),
        None => std::env::temp_dir().join(format!("kaval-{name}-worktrees")),
    }
}

fn sanitize(branch: &str) -> String {
    branch
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            _ => c,
        })
        .collect()
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

async fn git_output(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .await?;
    if !out.status.success() {
        return Err(WorktreeError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(out)
}

fn parse_porcelain(text: &str) -> Vec<Worktree> {
    let mut out = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("worktree ") {
            if let Some(p) = path.take() {
                out.push(Worktree {
                    path: p,
                    branch: branch.take().unwrap_or_default(),
                });
            }
            path = Some(PathBuf::from(rest.trim()));
            branch = None;
        } else if let Some(rest) = line.strip_prefix("branch ") {
            branch = rest
                .strip_prefix("refs/heads/")
                .map(|s| s.to_string())
                .or_else(|| Some(rest.trim().to_string()));
        }
    }
    if let Some(p) = path {
        out.push(Worktree {
            path: p,
            branch: branch.unwrap_or_default(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        p.push(format!("kaval-wt-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn git_available() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    async fn init_repo(dir: &Path) {




        git_output(dir, &["init"]).await.unwrap();
        git_output(dir, &["config", "user.email", "afot@example.com"])
            .await
            .unwrap();
        git_output(dir, &["config", "user.name", "AFOT"]).await.unwrap();
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        git_output(dir, &["add", "."]).await.unwrap();
        git_output(dir, &["commit", "-m", "init"]).await.unwrap();
    }

    #[tokio::test]
    async fn owner_registry_claim_conflict_and_release() {
        let mgr = WorktreeManager::new(temp_dir("owner"));
        let a = PathBuf::from("/repo/wt-a");
        let b = PathBuf::from("/repo/wt-b");

        mgr.claim(&a, "builder-1").unwrap();
        assert_eq!(mgr.owner_of(&a).as_deref(), Some("builder-1"));
        // Re-claim by the same owner is fine.
        assert!(mgr.claim(&a, "builder-1").is_ok());
        // A different owner is rejected.
        let err = mgr.claim(&a, "builder-2").unwrap_err();
        assert!(matches!(err, WorktreeError::Conflict { .. }));
        // An unclaimed path has no owner.
        assert_eq!(mgr.owner_of(&b), None);
        // Release removes the claim.
        assert!(mgr.release(&a));
        assert_eq!(mgr.owner_of(&a), None);
        assert!(mgr.claim(&a, "builder-2").is_ok());
    }

    #[tokio::test]
    async fn create_list_remove_worktree() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let dir = temp_dir("repo");
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo).await;

        let mgr = WorktreeManager::with_root(&repo, dir.join("worktrees"));
        let wt = mgr.create("feature/x", "HEAD").await.unwrap();
        assert_eq!(wt.branch, "feature/x");
        assert!(wt.path.exists(), "worktree path should exist");

        let list = mgr.list().await.unwrap();
        assert!(
            list.iter().any(|w| w.path == wt.path),
            "list should contain the new worktree: {list:?}"
        );

        let branch = mgr.current_branch(&wt.path).await.unwrap();
        assert_eq!(branch, "feature/x");

        mgr.remove(&wt.path).await.unwrap();
        assert!(!wt.path.exists(), "worktree path should be gone");
    }
}
