//! Filesystem access for the Files view: list one directory, read one file,
//! write one file back (plan-06), create / rename / delete an entry
//! (plan-09), read an image's bytes (plan-25). Own commands rather than `tauri-plugin-fs` for the same
//! reason `db.rs` is not `tauri-plugin-sql` — a handful of calls do not
//! need a scoped plugin.
//!
//! Every command is confined to pinned project roots (plan-04, decision 4).
//! The webview only ever runs our own code, so this is hardening, not a
//! security boundary.

use crate::db::Db;
use serde::Serialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Files above this are reported by size, not read (`too large`).
pub const READ_CAP: u64 = 2 * 1024 * 1024;
/// A NUL byte within this many leading bytes marks a file as binary.
const SNIFF_LEN: usize = 8 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Entry {
    pub name: String,
    pub kind: &'static str,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileText {
    pub text: String,
    pub size: u64,
    /// Modification time in whole milliseconds since the epoch; the save's
    /// conflict check compares against it.
    pub mtime: u64,
    /// True when a UTF-8 BOM was stripped from `text`; `write` restores it.
    pub bom: bool,
    /// True when the bytes were not valid UTF-8 and `text` holds U+FFFD
    /// replacements (plan-16): shown, never written back.
    pub lossy: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Stat {
    pub size: u64,
    pub mtime: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Written {
    pub size: u64,
    pub mtime: u64,
}

const BOM: &str = "\u{feff}";
const TMP_SUFFIX: &str = ".veal-tmp";

fn mtime_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Directories first, then case-insensitive by name; `.git` is hidden.
pub fn list(dir: &Path) -> Result<Vec<Entry>, String> {
    let read = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries: Vec<Entry> = read
        .filter_map(|r| r.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                return None;
            }
            // `metadata` follows symlinks, so a link to a directory lists as
            // one; a broken link falls through as a zero-byte file.
            let (kind, size) = match std::fs::metadata(e.path()) {
                Ok(m) if m.is_dir() => ("dir", 0),
                Ok(m) => ("file", m.len()),
                Err(_) => ("file", 0),
            };
            Some(Entry { name, kind, size })
        })
        .collect();
    entries.sort_by(|a, b| {
        (a.kind != "dir")
            .cmp(&(b.kind != "dir"))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

/// UTF-8 (lossily decoded, BOM stripped). Errors: `too large: N bytes`,
/// `binary`, or the io error.
pub fn read(path: &Path) -> Result<FileText, String> {
    // Raster images go through `read_image` (plan-25). SVG is text: the
    // viewer shows it as a picture, and as this text when Source is on.
    if is_raster(path) {
        return Err("image".into());
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let size = meta.len();
    let mtime = mtime_ms(&meta);
    if size > READ_CAP {
        return Err(format!("too large: {size} bytes"));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    std::fs::File::open(path)
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes[..bytes.len().min(SNIFF_LEN)].contains(&0) {
        return Err("binary".into());
    }
    let (mut text, lossy) = match String::from_utf8(bytes) {
        Ok(s) => (s, false),
        Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), true),
    };
    let bom = text.starts_with(BOM);
    if bom {
        text.drain(..BOM.len());
    }
    Ok(FileText { text, size, mtime, bom, lossy })
}

// ---- images (plan-25) ----

/// Images above this are reported by size, not read.
pub const IMAGE_CAP: u64 = 32 * 1024 * 1024;
/// Raster images whose header claims more pixels than this are refused:
/// about 256 MB once WebView2 decodes them to RGBA.
pub const PIXEL_CAP: u64 = 64_000_000;

/// The mime type the viewer shows a file as, by extension (case-insensitive),
/// or `None` when it is not an image. A name with no stem (`.png`) is not an
/// image. Mirrored in src/files/image.ts.
pub fn image_mime(path: &Path) -> Option<&'static str> {
    // `Path::extension` already treats `.png` as a stem with no extension.
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

/// An image other than SVG: never text, so never read as text or written.
pub fn is_raster(path: &Path) -> bool {
    image_mime(path).is_some_and(|m| m != "image/svg+xml")
}

/// An image's bytes, for an `<img>` in the webview. Errors: `not an image`,
/// `too large: N bytes`, `too many pixels: W x H`, or the io error. A header
/// that cannot be parsed is not an error here: the webview's decode reports it.
pub fn read_image(path: &Path) -> Result<Vec<u8>, String> {
    let mime = image_mime(path).ok_or("not an image")?;
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let size = meta.len();
    if size > IMAGE_CAP {
        return Err(format!("too large: {size} bytes"));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // SVG is rasterised at the size it is displayed, so only raster headers are checked.
    if mime != "image/svg+xml" {
        if let Ok(dim) = imagesize::blob_size(&bytes) {
            if dim.width as u64 * dim.height as u64 > PIXEL_CAP {
                return Err(format!("too many pixels: {} x {}", dim.width, dim.height));
            }
        }
    }
    Ok(bytes)
}

/// Size and mtime without reading: the watcher's re-read of an open image
/// skips the bytes when neither changed.
pub fn stat(path: &Path) -> Result<Stat, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Stat { size: meta.len(), mtime: mtime_ms(&meta) })
}

/// Hidden / system / archive etc. on Windows (plan-13): the rename below
/// makes a new file, so what the old one had is put back afterwards.
#[cfg(windows)]
fn file_attributes(meta: &std::fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes()
}

#[cfg(windows)]
fn restore_attributes(path: &Path, attrs: u32) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_NORMAL};
    if attrs == 0 || attrs == FILE_ATTRIBUTE_NORMAL {
        return;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // Best effort: the content is saved either way, and the mtime was read after the rename.
    unsafe {
        SetFileAttributesW(wide.as_ptr(), attrs);
    }
}

/// Writes `text` (LF-joined, as CodeMirror hands it over) back to `path`,
/// re-applying CRLF and the BOM the file had, atomically via a sibling temp
/// file. `expected_mtime: Some(m)` refuses the write unless the file's
/// current mtime is still `m` — the "never clobber an agent's edit" rule.
/// A read-only file is refused up front (`read-only on disk`), and on
/// Windows the file's attributes survive the rename.
pub fn write(
    path: &Path,
    text: &str,
    crlf: bool,
    bom: bool,
    expected_mtime: Option<u64>,
) -> Result<Written, String> {
    // Raster images are never written from the editor (plan-25), Overwrite
    // included. SVG is text and is saved from its Source view.
    if is_raster(path) {
        return Err("image files are not written from Veal".into());
    }
    let before = match std::fs::metadata(path) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if let Some(expected) = expected_mtime {
        match &before {
            Some(meta) if mtime_ms(meta) == expected => {}
            Some(_) => return Err("changed on disk".into()),
            None => return Err("deleted on disk".into()),
        }
    }
    if before.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err("read-only on disk".into());
    }
    #[cfg(windows)]
    let attrs = before.as_ref().map(file_attributes);
    let mut out = String::with_capacity(text.len() + BOM.len() + text.len() / 16);
    if bom {
        out.push_str(BOM);
    }
    if crlf {
        out.push_str(&text.replace('\n', "\r\n"));
    } else {
        out.push_str(text);
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(TMP_SUFFIX);
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, out.as_bytes()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("rename {}: {e}", path.display()));
    }
    #[cfg(windows)]
    if let Some(attrs) = attrs {
        restore_attributes(path, attrs);
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Written {
        size: meta.len(),
        mtime: mtime_ms(&meta),
    })
}

// ---- create / rename / delete (plan-09) ----

const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1",
    "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Windows-strict on every platform (decision 3): a name a teammate on
/// Windows cannot check out is not a name. Mirrored in src/files/names.ts.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("name is empty".into());
    }
    if name != name.trim() {
        return Err("no leading or trailing spaces".into());
    }
    if name == "." || name == ".." {
        return Err("not a valid name".into());
    }
    if name.contains(['\\', '/']) {
        return Err("no slashes in a name".into());
    }
    if let Some(c) = name.chars().find(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || c.is_control()) {
        return Err(if c.is_control() { "no control characters".into() } else { format!("{c} is not allowed in a name") });
    }
    if name.ends_with('.') {
        return Err("a name cannot end with a dot".into());
    }
    // NTFS's limit is 255 UTF-16 units (plan-16), not bytes.
    if name.encode_utf16().count() > 255 {
        return Err("name is too long".into());
    }
    let stem = name.split('.').next().unwrap_or("").to_lowercase();
    if RESERVED.contains(&stem.as_str()) {
        return Err(format!("{} is a reserved name on Windows", stem.to_uppercase()));
    }
    Ok(())
}

/// Creates an empty file or a directory named `name` in `dir`; refuses an
/// existing entry. Returns the new path.
pub fn create(dir: &Path, name: &str, kind: &str) -> Result<PathBuf, String> {
    validate_name(name)?;
    let path = dir.join(name);
    let exists = || format!("already exists: {name}");
    match kind {
        "dir" => {
            if path.exists() {
                return Err(exists());
            }
            std::fs::create_dir(&path).map_err(|e| format!("create {}: {e}", path.display()))?;
        }
        "file" => {
            std::fs::File::create_new(&path).map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => exists(),
                _ => format!("create {}: {e}", path.display()),
            })?;
        }
        other => return Err(format!("unknown kind: {other}")),
    }
    Ok(path)
}

/// Renames `path` to a sibling called `name`. An existing sibling is
/// refused — unless it is this very entry under a different case
/// (decision 7), which a case-insensitive filesystem renames in place.
/// "This very entry" is checked by canonical path (plan-16): on a
/// case-sensitive filesystem `A.txt` beside `a.txt` is a distinct file
/// that `std::fs::rename` would silently overwrite.
pub fn rename(path: &Path, name: &str) -> Result<PathBuf, String> {
    validate_name(name)?;
    let parent = path.parent().ok_or_else(|| format!("no parent: {}", path.display()))?;
    let target = parent.join(name);
    let same_entry = path
        .file_name()
        .map(|f| f.to_string_lossy().to_lowercase() == name.to_lowercase())
        .unwrap_or(false);
    // `symlink_metadata`, not `exists`: a dangling link is still an entry
    // that the rename would replace.
    if std::fs::symlink_metadata(&target).is_ok() {
        let same_file = same_entry
            && matches!(
                (std::fs::canonicalize(path), std::fs::canonicalize(&target)),
                (Ok(a), Ok(b)) if a == b
            );
        if !same_file {
            return Err(format!("already exists: {name}"));
        }
    }
    std::fs::rename(path, &target).map_err(|e| format!("rename {}: {e}", path.display()))?;
    Ok(target)
}

/// Moves `path` to the Recycle Bin (decision 1). Not unit-tested — it would
/// fill the developer's bin on every `cargo test`; acceptance covers it.
pub fn delete(path: &Path) -> Result<(), String> {
    // A dangling junction or symlink is still an entry to remove (plan-16).
    if std::fs::symlink_metadata(path).is_err() {
        return Err("not found".into());
    }
    trash::delete(path).map_err(|e| format!("delete {}: {e}", path.display()))
}

/// The canonical form of `path` if it lies under a pinned project root.
/// Follows symlinks and junctions: this is the confinement for reading
/// *through* an entry (list, read, write, create-in).
pub fn confine(db: &Db, path: &str) -> Result<PathBuf, String> {
    let canon = std::fs::canonicalize(path.trim()).map_err(|e| format!("{path}: {e}"))?;
    if under_pinned_root(db, &canon)? {
        Ok(canon)
    } else {
        Err(format!("outside pinned projects: {path}"))
    }
}

/// Confinement for acting on a directory *entry* (rename, delete, plan-16):
/// the parent is canonicalised and must be under a pinned root, but the
/// last component is kept as written, so a junction or symlink names
/// itself, never its target. The entry must exist (`symlink_metadata`).
pub fn confine_entry(db: &Db, path: &str) -> Result<PathBuf, String> {
    let p = Path::new(path.trim());
    let name = p.file_name().ok_or_else(|| format!("no file name: {path}"))?;
    let parent = p.parent().ok_or_else(|| format!("no parent: {path}"))?;
    let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
    let parent = std::fs::canonicalize(parent).map_err(|e| format!("{path}: {e}"))?;
    if !under_pinned_root(db, &parent)? {
        return Err(format!("outside pinned projects: {path}"));
    }
    let entry = parent.join(name);
    std::fs::symlink_metadata(&entry).map_err(|e| format!("{path}: {e}"))?;
    Ok(entry)
}

fn under_pinned_root(db: &Db, canon: &Path) -> Result<bool, String> {
    Ok(db.projects_list()?.iter().any(|p| {
        std::fs::canonicalize(&p.path)
            .map(|root| canon.starts_with(root))
            .unwrap_or(false)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn list_sorts_dirs_first_case_insensitive_and_hides_git() {
        let tmp = tempfile::tempdir().unwrap();
        for d in ["b", "A", ".git"] {
            fs::create_dir(tmp.path().join(d)).unwrap();
        }
        fs::write(tmp.path().join("z.txt"), "z").unwrap();
        fs::write(tmp.path().join("B.txt"), "bb").unwrap();
        let entries = list(tmp.path()).unwrap();
        assert_eq!(names(&entries), ["A", "b", "B.txt", "z.txt"]);
        assert_eq!(entries[0].kind, "dir");
        assert_eq!(entries[2], Entry { name: "B.txt".into(), kind: "file", size: 2 });
    }

    #[test]
    fn write_refuses_a_read_only_file_and_leaves_no_temp() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("locked.txt");
        fs::write(&path, "keep").unwrap();
        let mut perm = fs::metadata(&path).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&path, perm).unwrap();
        assert_eq!(write(&path, "new", false, false, None), Err("read-only on disk".into()));
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
        assert!(!path.with_extension("txt.veal-tmp").exists());
        let mut perm = fs::metadata(&path).unwrap().permissions();
        perm.set_readonly(false);
        fs::set_permissions(&path, perm).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn write_keeps_the_hidden_attribute() {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secret.txt");
        fs::write(&path, "old").unwrap();
        restore_attributes(&path, fs::metadata(&path).unwrap().file_attributes() | FILE_ATTRIBUTE_HIDDEN);
        assert_ne!(fs::metadata(&path).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN, 0, "setup");
        write(&path, "new", false, false, None).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_ne!(fs::metadata(&path).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN, 0, "hidden bit survives a save");
    }

    #[test]
    fn validate_name_is_windows_strict() {
        for ok in ["a.txt", ".gitignore", "émoji 🐟.md", "console.log", "connect.rs", "nulls.md"] {
            assert_eq!(validate_name(ok), Ok(()), "{ok}");
        }
        let bad = [
            ("", "name is empty"),
            (" ", "name is empty"),
            (" a", "no leading or trailing spaces"),
            ("a ", "no leading or trailing spaces"),
            (".", "not a valid name"),
            ("..", "not a valid name"),
            ("a/b", "no slashes in a name"),
            ("a\\b", "no slashes in a name"),
            ("a:b", ": is not allowed in a name"),
            ("a?b", "? is not allowed in a name"),
            ("a\tb", "no control characters"),
            ("con", "CON is a reserved name on Windows"),
            ("CON.txt", "CON is a reserved name on Windows"),
            ("lpt1", "LPT1 is a reserved name on Windows"),
            ("a.", "a name cannot end with a dot"),
        ];
        for (name, err) in bad {
            assert_eq!(validate_name(name), Err(err.into()), "{name:?}");
        }
        assert_eq!(validate_name(&"x".repeat(256)), Err("name is too long".into()));
        assert_eq!(validate_name(&"x".repeat(255)), Ok(()));
        // 64 fish are 128 UTF-16 units (256 bytes) and legal on NTFS; 128 are not.
        assert_eq!(validate_name(&"🐟".repeat(64)), Ok(()));
        assert_eq!(validate_name(&"🐟".repeat(128)), Err("name is too long".into()));
    }

    #[test]
    fn create_file_and_dir_refuse_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        let f = create(tmp.path(), "a.txt", "file").unwrap();
        assert_eq!(f, tmp.path().join("a.txt"));
        assert_eq!(fs::metadata(&f).unwrap().len(), 0);
        let d = create(tmp.path(), "sub", "dir").unwrap();
        assert!(d.is_dir());
        assert_eq!(create(tmp.path(), "a.txt", "file"), Err("already exists: a.txt".into()));
        assert_eq!(create(tmp.path(), "sub", "dir"), Err("already exists: sub".into()));
        assert_eq!(create(tmp.path(), "a.txt", "dir"), Err("already exists: a.txt".into()));
        assert!(create(tmp.path(), "con", "file").is_err());
        assert!(create(tmp.path(), "x", "link").is_err());
        assert_eq!(names(&list(tmp.path()).unwrap()), ["sub", "a.txt"]);
    }

    #[test]
    fn rename_moves_refuses_clobber_and_allows_case_only() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("readme.md"), "r").unwrap();
        fs::write(tmp.path().join("other.md"), "o").unwrap();
        fs::create_dir(tmp.path().join("src")).unwrap();
        fs::write(tmp.path().join("src").join("a.rs"), "a").unwrap();

        let moved = rename(&tmp.path().join("readme.md"), "notes.md").unwrap();
        assert_eq!(moved, tmp.path().join("notes.md"));
        assert_eq!(fs::read_to_string(&moved).unwrap(), "r");
        assert!(!tmp.path().join("readme.md").exists());

        assert_eq!(rename(&tmp.path().join("notes.md"), "other.md"), Err("already exists: other.md".into()));
        assert_eq!(fs::read_to_string(tmp.path().join("other.md")).unwrap(), "o");
        assert_eq!(fs::read_to_string(tmp.path().join("notes.md")).unwrap(), "r");

        let cased = rename(&tmp.path().join("notes.md"), "NOTES.md").unwrap();
        assert!(names(&list(tmp.path()).unwrap()).contains(&"NOTES.md"));
        assert_eq!(fs::read_to_string(&cased).unwrap(), "r");

        let dir = rename(&tmp.path().join("src"), "lib").unwrap();
        assert_eq!(fs::read_to_string(dir.join("a.rs")).unwrap(), "a");
        assert!(rename(&tmp.path().join("missing"), "x").is_err());
    }

    /// Plan-16: where the filesystem tells `a.txt` from `A.txt`, a
    /// case-only rename onto the other one is a clobber, not a recase.
    #[cfg(unix)]
    #[test]
    fn case_only_rename_refuses_a_distinct_file() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.txt"), "lower").unwrap();
        fs::write(tmp.path().join("A.txt"), "upper").unwrap();
        assert_eq!(rename(&tmp.path().join("a.txt"), "A.txt"), Err("already exists: A.txt".into()));
        assert_eq!(fs::read_to_string(tmp.path().join("a.txt")).unwrap(), "lower");
        assert_eq!(fs::read_to_string(tmp.path().join("A.txt")).unwrap(), "upper");
    }

    #[test]
    fn list_missing_dir_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(list(&tmp.path().join("nope")).is_err());
    }

    #[test]
    fn read_strips_bom_and_keeps_crlf() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a.txt");
        fs::write(&p, b"\xEF\xBB\xBFone\r\ntwo\n").unwrap();
        let f = read(&p).unwrap();
        assert_eq!(f.text, "one\r\ntwo\n");
        assert_eq!(f.size, 12);
        assert!(f.bom);
        assert_eq!(f.mtime, mtime_ms(&fs::metadata(&p).unwrap()));
        assert!(f.mtime > 1_600_000_000_000);

        fs::write(&p, b"plain").unwrap();
        let f = read(&p).unwrap();
        assert!(!f.bom);
        assert!(!f.lossy);
    }

    #[test]
    fn read_flags_a_lossy_decode() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("latin1.txt");
        fs::write(&p, b"caf\xE9\r\n").unwrap();
        let f = read(&p).unwrap();
        assert!(f.lossy);
        assert_eq!(f.text, "caf\u{fffd}\r\n");
        assert_eq!(f.size, 6, "size is the on-disk byte count");
        assert!(!f.bom);
        assert_eq!(fs::read(&p).unwrap(), b"caf\xE9\r\n", "reading never touches the file");
    }

    #[test]
    fn write_restores_crlf_and_bom_and_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a.txt");
        let w = write(&p, "one\ntwo\n", true, true, None).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"\xEF\xBB\xBFone\r\ntwo\r\n");
        let f = read(&p).unwrap();
        assert_eq!(f.text, "one\r\ntwo\r\n");
        assert!(f.bom);
        assert_eq!((f.size, f.mtime), (w.size, w.mtime));
        assert!(!tmp.path().join(format!("a.txt{TMP_SUFFIX}")).exists());

        write(&p, "x", false, false, None).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"x");
    }

    #[test]
    fn write_checks_the_expected_mtime() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a.txt");
        fs::write(&p, b"orig").unwrap();
        let now = read(&p).unwrap().mtime;

        let w = write(&p, "ok", false, false, Some(now)).unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"ok");

        let err = write(&p, "stale", false, false, Some(w.mtime.wrapping_sub(1))).unwrap_err();
        assert_eq!(err, "changed on disk");
        assert_eq!(fs::read(&p).unwrap(), b"ok", "file must be untouched");

        let gone = tmp.path().join("gone.txt");
        assert_eq!(write(&gone, "x", false, false, Some(now)).unwrap_err(), "deleted on disk");
        write(&gone, "x", false, false, None).unwrap();
        assert_eq!(fs::read(&gone).unwrap(), b"x");
    }

    #[test]
    fn read_rejects_binary_and_too_large() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("a.bin");
        fs::write(&bin, [0u8, 1, 2]).unwrap();
        assert_eq!(read(&bin).unwrap_err(), "binary");

        let big = tmp.path().join("big.txt");
        fs::write(&big, vec![b'x'; READ_CAP as usize + 1]).unwrap();
        assert!(read(&big).unwrap_err().starts_with("too large: "));
    }

    /// A directory link `link` → `target` (junction on Windows: no privilege needed).
    fn link_dir(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let out = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .expect("mklink");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).expect("symlink");
    }

    #[test]
    fn confine_entry_names_the_link_and_rename_moves_only_the_link() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let target = root.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep.txt"), "k").unwrap();
        let link = root.join("link");
        link_dir(&link, &target);

        let db = Db::open_in_memory().unwrap();
        db.projects_add("p", root.to_str().unwrap()).unwrap();

        // `confine` follows the link; `confine_entry` does not.
        assert_eq!(confine(&db, link.to_str().unwrap()).unwrap(), target.canonicalize().unwrap());
        let entry = confine_entry(&db, link.to_str().unwrap()).unwrap();
        assert_eq!(entry.file_name().unwrap(), "link");
        assert!(fs::symlink_metadata(&entry).unwrap().file_type().is_symlink() || cfg!(windows));

        let moved = rename(&entry, "moved").unwrap();
        assert!(fs::symlink_metadata(&moved).is_ok(), "link renamed");
        assert!(fs::symlink_metadata(&link).is_err(), "old link gone");
        assert!(target.join("keep.txt").is_file(), "target untouched");
        assert!(moved.join("keep.txt").is_file(), "link still resolves");

        // A missing entry, or one whose parent is outside every root, is refused.
        assert!(confine_entry(&db, root.join("nope").to_str().unwrap()).is_err());
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("f.txt"), "x").unwrap();
        let err = confine_entry(&db, outside.path().join("f.txt").to_str().unwrap()).unwrap_err();
        assert!(err.starts_with("outside pinned projects: "), "{err}");
    }

    #[test]
    fn confine_requires_a_pinned_root() {
        let inside = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(inside.path().join("f.txt"), "x").unwrap();
        fs::write(outside.path().join("f.txt"), "x").unwrap();

        let db = Db::open_in_memory().unwrap();
        db.projects_add("in", inside.path().to_str().unwrap()).unwrap();

        assert!(confine(&db, inside.path().join("f.txt").to_str().unwrap()).is_ok());
        let err = confine(&db, outside.path().join("f.txt").to_str().unwrap()).unwrap_err();
        assert!(err.starts_with("outside pinned projects: "));
    }

    // ---- images (plan-25) ----

    /// A valid 1x1 transparent PNG.
    const PNG_1X1: [u8; 67] = [
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
        0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D,
        0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    /// A PNG signature and an IHDR claiming `w` x `h` (CRC not checked by the header probe).
    fn png_header(w: u32, h: u32) -> Vec<u8> {
        let mut b = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        b
    }

    #[test]
    fn image_mime_by_extension() {
        let cases = [
            ("a.PNG", Some("image/png")),
            ("a.png", Some("image/png")),
            ("a.jpg", Some("image/jpeg")),
            ("a.jpeg", Some("image/jpeg")),
            ("a.gif", Some("image/gif")),
            ("a.webp", Some("image/webp")),
            ("a.bmp", Some("image/bmp")),
            ("a.ico", Some("image/x-icon")),
            ("a.svg", Some("image/svg+xml")),
            ("a.svgz", None),
            ("a.tiff", None),
            ("a.png.txt", None),
            (".png", None),
            ("png", None),
        ];
        for (name, want) in cases {
            assert_eq!(image_mime(Path::new(name)), want, "{name}");
        }
    }

    #[test]
    fn read_image_returns_bytes_and_enforces_caps() {
        let tmp = tempfile::tempdir().unwrap();
        let png = tmp.path().join("dot.png");
        fs::write(&png, PNG_1X1).unwrap();
        assert_eq!(read_image(&png).unwrap(), PNG_1X1);

        let big = tmp.path().join("big.png");
        fs::File::create(&big).unwrap().set_len(IMAGE_CAP + 1).unwrap();
        assert_eq!(read_image(&big).unwrap_err(), format!("too large: {} bytes", IMAGE_CAP + 1));

        let huge = tmp.path().join("huge.png");
        fs::write(&huge, png_header(10_000, 10_000)).unwrap();
        assert_eq!(read_image(&huge).unwrap_err(), "too many pixels: 10000 x 10000");
        let ok = tmp.path().join("ok.png");
        fs::write(&ok, png_header(8000, 8000)).unwrap();
        assert!(read_image(&ok).is_ok(), "64 megapixels is the cap, inclusive");

        let corrupt = tmp.path().join("corrupt.png");
        fs::write(&corrupt, b"not a png at all").unwrap();
        assert_eq!(read_image(&corrupt).unwrap(), b"not a png at all", "decoding is the webview's job");

        let svg = tmp.path().join("a.svg");
        fs::write(&svg, "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        assert!(read_image(&svg).is_ok());

        let txt = tmp.path().join("a.txt");
        fs::write(&txt, "x").unwrap();
        assert_eq!(read_image(&txt).unwrap_err(), "not an image");
        assert!(read_image(&tmp.path().join("missing.png")).is_err());
    }

    #[test]
    fn raster_images_are_never_read_as_text_or_written() {
        let tmp = tempfile::tempdir().unwrap();
        let png = tmp.path().join("x.png");
        fs::write(&png, PNG_1X1).unwrap();
        let svg = tmp.path().join("x.svg");
        fs::write(&svg, "<svg/>").unwrap();
        assert_eq!(read(&png).unwrap_err(), "image");
        // SVG is text: its Source view reads and saves it like any other file.
        assert_eq!(read(&svg).unwrap().text, "<svg/>");
        let mtime = stat(&svg).unwrap().mtime;
        write(&svg, "<svg width='1'/>", false, false, Some(mtime)).unwrap();
        assert_eq!(fs::read_to_string(&svg).unwrap(), "<svg width='1'/>");

        for (path, bytes) in [(&png, &PNG_1X1[..])] {
            let mtime = stat(path).unwrap().mtime;
            for expected in [None, Some(mtime)] {
                assert_eq!(
                    write(path, "text", false, false, expected).unwrap_err(),
                    "image files are not written from Veal"
                );
            }
            assert_eq!(fs::read(path).unwrap(), bytes, "untouched");
        }
        let names = names(&list(tmp.path()).unwrap()).join(",");
        assert!(!names.contains(TMP_SUFFIX), "{names}");
        assert_eq!(write(&tmp.path().join("new.PNG"), "x", false, false, None).unwrap_err(), "image files are not written from Veal");
        assert!(!tmp.path().join("new.PNG").exists());
        assert!(is_raster(Path::new("a.png")) && !is_raster(Path::new("a.svg")) && !is_raster(Path::new("a.txt")));
    }

    #[test]
    fn stat_matches_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a.png");
        fs::write(&p, PNG_1X1).unwrap();
        let meta = fs::metadata(&p).unwrap();
        assert_eq!(stat(&p).unwrap(), Stat { size: 67, mtime: mtime_ms(&meta) });
        assert!(stat(&tmp.path().join("gone.png")).is_err());
    }
}
