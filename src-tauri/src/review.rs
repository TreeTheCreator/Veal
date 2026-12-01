//! The Review view's git side (plan-23): what changed in a folder against
//! its base, one file's two versions, discarding a file and committing
//! everything. Shells out to `git`, like `core/worktree.rs`.
//!
//! Tauri-agnostic like `fs.rs`: the commands in `lib.rs` confine the root
//! first (`allowed`) and pass a relative path checked by `safe_rel`.

use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// Files bigger than this are listed but not shown.
const SHOW_CAP: usize = 1024 * 1024;
/// Untracked files bigger than this are not read to count their lines.
const COUNT_CAP: u64 = 8 * 1024 * 1024;

/// One changed file.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Changed {
    /// Relative to the root, `/`-separated, as git prints it.
    pub path: String,
    /// `M`, `A`, `D`, `T` from `--name-status`, or `?` for untracked.
    pub status: String,
    /// `None` for a binary file.
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Status {
    /// The commit (or empty tree) the files are compared with.
    pub base: String,
    pub files: Vec<Changed>,
}

/// One file's two sides, line endings normalised to `\n`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    /// `None`: not in the base (added).
    pub original: Option<String>,
    /// `None`: not on disk (deleted).
    pub current: Option<String>,
    pub binary: bool,
    pub too_large: bool,
}

fn command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    // Reads must not take the index lock an agent's own git may want.
    cmd.arg("--no-optional-locks").arg("-C").arg(dir).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = command(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { err })
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_bytes(dir, args).map(|b| String::from_utf8_lossy(&b).trim_end().to_string())
}

/// A path the commands may act on: relative, inside the root, plain names
/// only (no `..`, no drive, no `:` stream).
pub fn safe_rel(rel: &str) -> Result<&str, String> {
    let ok = !rel.is_empty()
        && !rel.contains(['\0', ':'])
        && Path::new(rel).components().all(|c| matches!(c, Component::Normal(_)));
    if ok {
        Ok(rel)
    } else {
        Err(format!("not a path inside the folder: {rel}"))
    }
}

/// A canonical root may be reviewed if it is under a pinned project root or
/// under Veal's worktrees folder (both canonical too).
pub fn allowed(root: &Path, pinned: &[PathBuf], worktrees: Option<&Path>) -> bool {
    pinned.iter().any(|p| root.starts_with(p)) || worktrees.is_some_and(|w| root.starts_with(w))
}

/// The base: for a worktree (`repo` given), where it forked from the repo's
/// HEAD; else HEAD; with no commits, the empty tree.
pub fn base(root: &Path, repo: Option<&Path>) -> Result<String, String> {
    let head = match git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]) {
        Ok(h) => h,
        Err(_) => {
            // Unborn branch: everything is new.
            git(root, &["rev-parse", "--show-toplevel"])?;
            return git(root, &["hash-object", "-t", "tree", "--stdin"]);
        }
    };
    if let Some(repo) = repo {
        if let Ok(theirs) = git(repo, &["rev-parse", "--verify", "--quiet", "HEAD"]) {
            if let Ok(fork) = git(root, &["merge-base", "HEAD", &theirs]) {
                return Ok(fork);
            }
        }
    }
    Ok(head)
}

/// `added\tremoved\tpath\0` records (`--numstat -z --no-renames`); `-` for
/// a binary file.
pub fn parse_numstat(out: &[u8]) -> Vec<(String, Option<u32>, Option<u32>)> {
    String::from_utf8_lossy(out)
        .split('\0')
        .filter_map(|rec| {
            let mut it = rec.splitn(3, '\t');
            let (a, r, p) = (it.next()?, it.next()?, it.next()?);
            (!p.is_empty()).then(|| (p.to_string(), a.parse().ok(), r.parse().ok()))
        })
        .collect()
}

/// `S\0path\0` pairs (`--name-status -z --no-renames`).
pub fn parse_name_status(out: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(out);
    let mut parts = text.split('\0').filter(|s| !s.is_empty());
    let mut v = Vec::new();
    while let (Some(s), Some(p)) = (parts.next(), parts.next()) {
        v.push((p.to_string(), s.chars().next().map(String::from).unwrap_or_default()));
    }
    v
}

/// Lines in a text file, `None` if it looks binary.
pub fn count_lines(bytes: &[u8]) -> Option<u32> {
    if bytes.contains(&0) {
        return None;
    }
    let n = bytes.iter().filter(|&&b| b == b'\n').count();
    let partial = !bytes.is_empty() && !bytes.ends_with(b"\n");
    Some((n + partial as usize) as u32)
}

/// What changed in `root` against `base`, tracked and untracked, by path.
pub fn status(root: &Path, repo: Option<&Path>) -> Result<Status, String> {
    let base = base(root, repo)?;
    let numstat = parse_numstat(&git_bytes(root, &["diff", "--numstat", "-z", "--no-renames", &base, "--"])?);
    let names = parse_name_status(&git_bytes(root, &["diff", "--name-status", "-z", "--no-renames", &base, "--"])?);
    let mut files: Vec<Changed> = numstat
        .into_iter()
        .map(|(path, added, removed)| {
            let status = names.iter().find(|(p, _)| *p == path).map_or("M".to_string(), |(_, s)| s.clone());
            Changed { path, status, added, removed }
        })
        .collect();
    let others = git_bytes(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    for path in String::from_utf8_lossy(&others).split('\0').filter(|p| !p.is_empty()) {
        let full = root.join(path);
        let small = std::fs::metadata(&full).map(|m| m.len() <= COUNT_CAP).unwrap_or(false);
        let added = if small { std::fs::read(&full).ok().and_then(|b| count_lines(&b)) } else { None };
        files.push(Changed { path: path.to_string(), status: "?".into(), added, removed: added.map(|_| 0) });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Status { base, files })
}

/// Text for the viewer, or why not: `Err(true)` binary, `Err(false)` too big.
fn as_text(bytes: Vec<u8>) -> Result<String, bool> {
    if bytes.len() > SHOW_CAP {
        return Err(false);
    }
    if bytes.contains(&0) {
        return Err(true);
    }
    Ok(String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
}

/// `rel` at `base` and on disk.
pub fn file(root: &Path, base: &str, rel: &str) -> Result<FileDiff, String> {
    let rel = safe_rel(rel)?;
    let original = git_bytes(root, &["show", &format!("{base}:{rel}")]).ok();
    // A link shows as git stores it, its target's path, and is never followed.
    let full = root.join(rel);
    let current = match std::fs::symlink_metadata(&full) {
        Ok(m) if m.file_type().is_symlink() => {
            std::fs::read_link(&full).ok().map(|t| t.to_string_lossy().replace('\\', "/").into_bytes())
        }
        Ok(m) if m.is_file() => std::fs::read(&full).ok(),
        _ => None,
    };
    let mut d = FileDiff { original: None, current: None, binary: false, too_large: false };
    for (bytes, slot) in [(original, &mut d.original), (current, &mut d.current)] {
        if let Some(b) = bytes {
            match as_text(b) {
                Ok(t) => *slot = Some(t),
                Err(true) => d.binary = true,
                Err(false) => d.too_large = true,
            }
        }
    }
    Ok(d)
}

/// Make `rel` show no change: back to its base content, or, if the base
/// has no such file, out of the index and removed with `remove` (the
/// Recycle Bin in the app).
pub fn discard(root: &Path, base: &str, rel: &str, remove: impl Fn(&Path) -> Result<(), String>) -> Result<(), String> {
    let rel = safe_rel(rel)?;
    if git(root, &["cat-file", "-e", &format!("{base}:{rel}")]).is_ok() {
        git(root, &["restore", "--source", base, "--staged", "--worktree", "--", rel])?;
        return Ok(());
    }
    git(root, &["rm", "--cached", "--quiet", "--ignore-unmatch", "--", rel])?;
    let full = root.join(rel);
    if std::fs::symlink_metadata(&full).is_ok() {
        remove(&full)?;
    }
    Ok(())
}

/// `git add -A` then commit; the new commit's short hash.
pub fn commit(root: &Path, message: &str) -> Result<String, String> {
    let message = message.trim();
    if message.is_empty() {
        return Err("a commit needs a message".into());
    }
    git(root, &["add", "-A"])?;
    git(root, &["commit", "--quiet", "-m", message])?;
    git(root, &["rev-parse", "--short", "HEAD"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(dir: &Path, args: &[&str]) -> String {
        git(dir, args).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        run(d.path(), &["init", "--quiet", "-b", "main"]);
        run(d.path(), &["config", "user.email", "t@example.com"]);
        run(d.path(), &["config", "user.name", "t"]);
        run(d.path(), &["config", "core.autocrlf", "false"]);
        fs::write(d.path().join("keep.txt"), "a\nb\nc\n").unwrap();
        fs::write(d.path().join("gone.txt"), "x\n").unwrap();
        run(d.path(), &["add", "-A"]);
        run(d.path(), &["commit", "--quiet", "-m", "start"]);
        d
    }

    fn by_path(s: &Status) -> Vec<(&str, &str, Option<u32>, Option<u32>)> {
        s.files.iter().map(|f| (f.path.as_str(), f.status.as_str(), f.added, f.removed)).collect()
    }

    #[test]
    fn numstat_records_and_binary() {
        let out = b"3\t1\tsrc/a b.ts\0-\t-\timg.png\0";
        assert_eq!(
            parse_numstat(out),
            vec![("src/a b.ts".to_string(), Some(3), Some(1)), ("img.png".to_string(), None, None)]
        );
        assert!(parse_numstat(b"").is_empty());
    }

    #[test]
    fn name_status_pairs() {
        let out = b"M\0a.ts\0A\0new dir/b.ts\0D\0c.ts\0";
        assert_eq!(
            parse_name_status(out),
            vec![("a.ts".into(), "M".into()), ("new dir/b.ts".into(), "A".into()), ("c.ts".into(), "D".into())]
        );
    }

    #[test]
    fn lines_are_counted_and_binary_is_not() {
        assert_eq!(count_lines(b""), Some(0));
        assert_eq!(count_lines(b"a\nb\n"), Some(2));
        assert_eq!(count_lines(b"a\nb"), Some(2));
        assert_eq!(count_lines(b"a\0b"), None);
    }

    #[test]
    fn safe_rel_refuses_escapes() {
        assert!(safe_rel("src/a.ts").is_ok());
        for bad in ["", "../x", "src/../../x", "/etc/passwd", "C:\\x", "C:x", "a.txt:stream", "./a"] {
            assert!(safe_rel(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn allowed_roots() {
        let pinned = vec![PathBuf::from("/p/veal")];
        let wt = PathBuf::from("/local/Veal/worktrees");
        assert!(allowed(Path::new("/p/veal"), &pinned, Some(&wt)));
        assert!(allowed(Path::new("/p/veal/sub"), &pinned, Some(&wt)));
        assert!(allowed(Path::new("/local/Veal/worktrees/veal-1/helper"), &pinned, Some(&wt)));
        assert!(!allowed(Path::new("/p/veal2"), &pinned, Some(&wt)));
        assert!(!allowed(Path::new("/elsewhere"), &pinned, None));
    }

    #[test]
    fn status_lists_every_kind_of_change() {
        let d = repo();
        let root = d.path();
        fs::write(root.join("keep.txt"), "a\nB\nc\nd\n").unwrap();
        fs::remove_file(root.join("gone.txt")).unwrap();
        fs::write(root.join("staged.txt"), "1\n2\n").unwrap();
        run(root, &["add", "staged.txt"]);
        fs::write(root.join("loose.txt"), "one\ntwo\nthree").unwrap();
        let s = status(root, None).unwrap();
        assert_eq!(s.base, run(root, &["rev-parse", "HEAD"]));
        assert_eq!(
            by_path(&s),
            vec![
                ("gone.txt", "D", Some(0), Some(1)),
                ("keep.txt", "M", Some(2), Some(1)),
                ("loose.txt", "?", Some(3), Some(0)),
                ("staged.txt", "A", Some(2), Some(0)),
            ]
        );
    }

    #[test]
    fn a_repo_with_no_commits_diffs_against_the_empty_tree() {
        let d = tempfile::tempdir().unwrap();
        run(d.path(), &["init", "--quiet"]);
        fs::write(d.path().join("a.txt"), "x\n").unwrap();
        let s = status(d.path(), None).unwrap();
        assert_eq!(by_path(&s), vec![("a.txt", "?", Some(1), Some(0))]);
    }

    #[test]
    fn a_worktree_is_compared_with_where_it_forked() {
        let d = repo();
        let wt = tempfile::tempdir().unwrap();
        let path = wt.path().join("helper");
        run(d.path(), &["worktree", "add", "--quiet", "-b", "helper", path.to_str().unwrap(), "HEAD"]);
        fs::write(path.join("new.txt"), "n\n").unwrap();
        run(&path, &["add", "-A"]);
        run(&path, &["commit", "--quiet", "-m", "agent work"]);
        fs::write(path.join("keep.txt"), "a\nb\nc\nmore\n").unwrap();
        // The main checkout moves on; the fork point stays the base.
        fs::write(d.path().join("main.txt"), "m\n").unwrap();
        run(d.path(), &["add", "-A"]);
        run(d.path(), &["commit", "--quiet", "-m", "main moves"]);

        let s = status(&path, Some(d.path())).unwrap();
        assert_eq!(s.base, run(d.path(), &["rev-parse", "HEAD~1"]));
        assert_eq!(by_path(&s), vec![("keep.txt", "M", Some(1), Some(0)), ("new.txt", "A", Some(1), Some(0))]);
        // Without the repo it is plain uncommitted work.
        assert_eq!(by_path(&status(&path, None).unwrap()), vec![("keep.txt", "M", Some(1), Some(0))]);
    }

    #[test]
    fn file_gives_both_sides() {
        let d = repo();
        let root = d.path();
        fs::write(root.join("keep.txt"), "a\r\nz\r\n").unwrap();
        fs::write(root.join("new.txt"), "n\n").unwrap();
        fs::write(root.join("bin.dat"), b"a\0b").unwrap();
        let base = base(root, None).unwrap();
        let f = file(root, &base, "keep.txt").unwrap();
        assert_eq!((f.original.as_deref(), f.current.as_deref()), (Some("a\nb\nc\n"), Some("a\nz\n")));
        let f = file(root, &base, "new.txt").unwrap();
        assert_eq!((f.original, f.current.as_deref()), (None, Some("n\n")));
        let f = file(root, &base, "gone.txt").unwrap();
        fs::remove_file(root.join("gone.txt")).unwrap();
        assert_eq!(f.original.as_deref(), Some("x\n"));
        assert_eq!(file(root, &base, "gone.txt").unwrap().current, None);
        assert!(file(root, &base, "bin.dat").unwrap().binary);
        assert!(file(root, &base, "../keep.txt").is_err());
    }

    #[test]
    fn discard_restores_or_removes() {
        let d = repo();
        let root = d.path();
        fs::write(root.join("keep.txt"), "changed\n").unwrap();
        run(root, &["add", "keep.txt"]);
        fs::write(root.join("staged.txt"), "s\n").unwrap();
        run(root, &["add", "staged.txt"]);
        fs::write(root.join("loose.txt"), "l\n").unwrap();
        fs::remove_file(root.join("gone.txt")).unwrap();
        let base = base(root, None).unwrap();
        let rm = |p: &Path| fs::remove_file(p).map_err(|e| e.to_string());
        for f in ["keep.txt", "staged.txt", "loose.txt", "gone.txt"] {
            discard(root, &base, f, rm).unwrap();
        }
        assert_eq!(fs::read_to_string(root.join("keep.txt")).unwrap(), "a\nb\nc\n");
        assert_eq!(fs::read_to_string(root.join("gone.txt")).unwrap(), "x\n");
        assert!(!root.join("staged.txt").exists() && !root.join("loose.txt").exists());
        assert!(status(root, None).unwrap().files.is_empty());
    }

    #[test]
    fn commit_stages_everything() {
        let d = repo();
        let root = d.path();
        assert!(commit(root, "  ").is_err());
        fs::write(root.join("keep.txt"), "new\n").unwrap();
        fs::write(root.join("loose.txt"), "l\n").unwrap();
        let short = commit(root, "Review fixes").unwrap();
        assert_eq!(short, run(root, &["rev-parse", "--short", "HEAD"]));
        assert_eq!(run(root, &["log", "-1", "--format=%s"]), "Review fixes");
        assert!(status(root, None).unwrap().files.is_empty());
    }
}
