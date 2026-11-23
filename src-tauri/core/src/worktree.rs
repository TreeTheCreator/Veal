//! A child agent's own git worktree (plan-21 section 9), by shelling out to
//! `git`. Worktrees live outside the repo, under
//! `%LOCALAPPDATA%\Veal\worktrees\<repo>-<hash>\<agent>`, so nothing needs
//! gitignoring. When the child is done, one is removed only if nothing would
//! be lost; otherwise it is kept and listed until the user removes it.

use crate::orchestra::Worktree;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, PartialEq)]
pub enum AddError {
    /// The caller's folder is not in a git repository.
    NoRepo,
    Other(String),
}

/// What `cleanup` did.
#[derive(Debug, PartialEq)]
pub enum Cleanup {
    /// No changes and no new commits: worktree gone, and the branch if Veal
    /// made it.
    Removed,
    /// Commits on the branch: worktree gone, branch kept.
    KeptBranch,
    /// Uncommitted changes: everything kept.
    Kept,
}

/// Where Veal's worktrees go.
pub fn base() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    local.join("Veal").join("worktrees")
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // The daemon has no console; without this each git would flash one.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// 8 hex digits of FNV-1a over the repo root, lowercased: two repos with the
/// same folder name get different worktree folders.
fn short_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.to_lowercase().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{:08x}", h as u32)
}

/// The folder a worktree for `agent` in the repo at `root` goes in.
pub fn folder_for(base: &Path, root: &Path, agent: &str) -> PathBuf {
    let name = root.file_name().map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned());
    base.join(format!("{name}-{}", short_hash(&root.to_string_lossy()))).join(agent)
}

/// `git worktree add` from the repo `cwd` is in, on `branch`: made from the
/// current HEAD if it does not exist, reused if it does.
pub fn add(base: &Path, cwd: &Path, agent: &str, branch: &str) -> Result<Worktree, AddError> {
    let root = git(cwd, &["rev-parse", "--show-toplevel"]).map_err(|_| AddError::NoRepo)?;
    let root = PathBuf::from(root);
    git(&root, &["check-ref-format", "--branch", branch]).map_err(|_| AddError::Other(format!("bad branch name {branch:?}")))?;
    let folder = folder_for(base, &root, agent);
    if folder.exists() {
        return Err(AddError::Other(format!("{} already exists; remove it or pick another name", folder.display())));
    }
    std::fs::create_dir_all(folder.parent().expect("has a parent")).map_err(|e| AddError::Other(e.to_string()))?;
    let path = folder.to_string_lossy().into_owned();
    let exists = git(&root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok();
    let made = if exists {
        git(&root, &["worktree", "add", &path, branch])
    } else {
        git(&root, &["worktree", "add", "-b", branch, &path, "HEAD"])
    };
    made.map_err(AddError::Other)?;
    let start = git(&folder, &["rev-parse", "HEAD"]).map_err(AddError::Other)?;
    Ok(Worktree { path: folder, repo: root, branch: branch.to_string(), start, keep: false, created: !exists })
}

/// Files with uncommitted changes (untracked included), and commits on the
/// branch since it started: what removing the worktree would lose.
pub fn at_risk(w: &Worktree) -> (Vec<String>, u32) {
    let dirty = git(&w.path, &["status", "--porcelain"])
        .map(|s| s.lines().map(|l| l.get(3..).unwrap_or(l).to_string()).collect())
        .unwrap_or_default();
    let ahead = git(&w.repo, &["rev-list", "--count", &format!("{}..{}", w.start, w.branch)])
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    (dirty, ahead)
}

/// The child is done: remove what can go without losing anything.
pub fn cleanup(w: &Worktree) -> Result<Cleanup, String> {
    let (dirty, ahead) = at_risk(w);
    if !dirty.is_empty() || !w.path.exists() {
        return Ok(Cleanup::Kept);
    }
    let path = w.path.to_string_lossy().into_owned();
    git(&w.repo, &["worktree", "remove", &path])?;
    if ahead > 0 {
        return Ok(Cleanup::KeptBranch);
    }
    if w.created {
        git(&w.repo, &["branch", "-d", &w.branch])?;
    }
    Ok(Cleanup::Removed)
}

/// The user's Remove: `force` also throws away uncommitted changes. The
/// branch stays, so commits on it are never lost this way.
pub fn remove(w: &Worktree, force: bool) -> Result<(), String> {
    let path = w.path.to_string_lossy().into_owned();
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(&path);
    git(&w.repo, &args).map(|_| ())
}

/// A worktree kept after its agent finished, remembered across restarts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub path: PathBuf,
    pub repo: PathBuf,
    pub branch: String,
    pub start: String,
    pub agent: String,
}

impl Kept {
    pub fn worktree(&self) -> Worktree {
        Worktree {
            path: self.path.clone(),
            repo: self.repo.clone(),
            branch: self.branch.clone(),
            start: self.start.clone(),
            keep: true,
            created: false,
        }
    }
}

/// The kept list in `<base>\kept.json`. A missing or unreadable file is an
/// empty list; entries whose folder is gone drop out on load.
pub fn load_kept(base: &Path) -> Vec<Kept> {
    let list: Vec<Kept> =
        std::fs::read(base.join("kept.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    list.into_iter().filter(|k| k.path.exists()).collect()
}

pub fn save_kept(base: &Path, list: &[Kept]) -> std::io::Result<()> {
    std::fs::create_dir_all(base)?;
    let tmp = base.join("kept.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(list).expect("serializes"))?;
    std::fs::rename(tmp, base.join("kept.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A repo with one commit, and a base for worktrees, both in a fresh temp dir.
    fn repo(tag: &str) -> (Tmp, PathBuf, PathBuf) {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("veal-wt-{tag}-{}-{n}", std::process::id()));
        let repo = dir.join("proj");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.invalid"],
            &["config", "user.name", "t"],
            &["config", "commit.gpgsign", "false"],
        ] {
            git(&repo, args).unwrap();
        }
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        git(&repo, &["add", "."]).unwrap();
        git(&repo, &["commit", "-q", "-m", "one"]).unwrap();
        let base = dir.join("base");
        (Tmp(dir), repo, base)
    }

    fn branches(repo: &Path) -> String {
        git(repo, &["branch", "--list"]).unwrap()
    }

    #[test]
    fn not_a_repo_is_no_repo() {
        let dir = std::env::temp_dir().join(format!("veal-wt-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _t = Tmp(dir.clone());
        // Above any repo: the temp dir is not in one on a normal machine.
        if git(&dir, &["rev-parse", "--show-toplevel"]).is_ok() {
            return;
        }
        assert_eq!(add(&dir.join("base"), &dir, "h", "b").unwrap_err(), AddError::NoRepo);
    }

    #[test]
    fn a_clean_unused_worktree_goes_with_its_branch() {
        let (_t, repo, base) = repo("clean");
        let w = add(&base, &repo.join("."), "helper", "try-clean").unwrap();
        assert!(w.path.join("a.txt").is_file());
        assert!(w.path.starts_with(&base));
        assert!(branches(&repo).contains("try-clean"));
        assert_eq!(cleanup(&w).unwrap(), Cleanup::Removed);
        assert!(!w.path.exists());
        assert!(!branches(&repo).contains("try-clean"));
    }

    #[test]
    fn commits_keep_the_branch() {
        let (_t, repo, base) = repo("commits");
        let w = add(&base, &repo, "helper", "try-commits").unwrap();
        std::fs::write(w.path.join("b.txt"), "b\n").unwrap();
        git(&w.path, &["add", "."]).unwrap();
        git(&w.path, &["commit", "-q", "-m", "two"]).unwrap();
        assert_eq!(at_risk(&w), (vec![], 1));
        assert_eq!(cleanup(&w).unwrap(), Cleanup::KeptBranch);
        assert!(!w.path.exists());
        assert!(branches(&repo).contains("try-commits"));
    }

    #[test]
    fn uncommitted_changes_keep_everything() {
        let (_t, repo, base) = repo("dirty");
        let w = add(&base, &repo, "helper", "try-dirty").unwrap();
        std::fs::write(w.path.join("new.txt"), "x\n").unwrap();
        assert_eq!(at_risk(&w).0, vec!["new.txt".to_string()]);
        assert_eq!(cleanup(&w).unwrap(), Cleanup::Kept);
        assert!(w.path.join("new.txt").is_file());
        assert!(remove(&w, false).is_err(), "dirty needs force");
        remove(&w, true).unwrap();
        assert!(!w.path.exists());
        assert!(branches(&repo).contains("try-dirty"), "remove never deletes the branch");
    }

    #[test]
    fn an_existing_branch_is_reused_and_never_deleted() {
        let (_t, repo, base) = repo("reuse");
        git(&repo, &["branch", "feature"]).unwrap();
        let w = add(&base, &repo, "helper", "feature").unwrap();
        assert!(!w.created);
        assert_eq!(cleanup(&w).unwrap(), Cleanup::Removed);
        assert!(branches(&repo).contains("feature"), "not Veal's to delete");
    }

    #[test]
    fn bad_branch_and_taken_folder() {
        let (_t, repo, base) = repo("bad");
        assert!(matches!(add(&base, &repo, "h", "bad..name"), Err(AddError::Other(_))));
        let w = add(&base, &repo, "h", "one").unwrap();
        assert!(matches!(add(&base, &repo, "h", "two"), Err(AddError::Other(e)) if e.contains("already exists")));
        cleanup(&w).unwrap();
    }

    #[test]
    fn the_kept_list_survives_and_forgets_missing_folders() {
        let (_t, repo, base) = repo("kept");
        let real = Kept { path: repo.clone(), repo: repo.clone(), branch: "b".into(), start: "s".into(), agent: "h".into() };
        let gone = Kept { path: repo.join("nope"), ..real.clone() };
        save_kept(&base, &[real.clone(), gone]).unwrap();
        assert_eq!(load_kept(&base), vec![real]);
        assert!(load_kept(&repo.join("no-base")).is_empty());
    }

    #[test]
    fn folders_differ_by_repo_path() {
        let a = folder_for(Path::new("B"), Path::new(r"C:\x\proj"), "h");
        let b = folder_for(Path::new("B"), Path::new(r"C:\y\proj"), "h");
        assert_ne!(a, b);
        assert!(a.to_string_lossy().contains("proj-"));
        assert!(a.ends_with("h"));
    }
}
