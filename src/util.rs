//! Small filesystem, quoting and output helpers.

use std::ffi::{CString, OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const PROG: &str = "claude-mv";

// ------------------------------------------------------------------ output

static JSON_MODE: AtomicBool = AtomicBool::new(false);

pub fn set_json_mode(on: bool) {
    JSON_MODE.store(on, Ordering::SeqCst);
}

/// Human log line: stdout normally, stderr with --json (stdout is the report).
pub fn say(s: &str) {
    if JSON_MODE.load(Ordering::SeqCst) {
        let _ = writeln!(io::stderr(), "{s}");
    } else {
        let mut o = io::stdout().lock();
        let _ = writeln!(o, "{s}");
        let _ = o.flush();
    }
}

pub fn human_is_tty() -> bool {
    let fd = if JSON_MODE.load(Ordering::SeqCst) {
        2
    } else {
        1
    };
    unsafe { libc::isatty(fd) == 1 }
}

pub fn eprint_line(s: &str) {
    let _ = io::stdout().flush();
    let _ = writeln!(io::stderr(), "{s}");
}

pub fn warn(s: &str) {
    eprint_line(&format!("{PROG}: warning: {s}"));
}

pub fn hdr(s: &str) {
    say(&format!("\n== {s}"));
}

// ------------------------------------------------------------------ paths

pub fn os(s: &str) -> &OsStr {
    OsStr::new(s)
}

pub fn lossy(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

pub fn lexists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

pub fn is_symlink(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Regular file, not a symlink.
pub fn is_plain_file(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

/// Strip trailing slashes (but keep "/").
pub fn strip_slashes(p: &str) -> String {
    let mut s = p.to_string();
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}

/// Shell `dirname`.
pub fn dirname(p: &str) -> String {
    let s = strip_slashes(p);
    if s == "/" {
        return "/".into();
    }
    match s.rfind('/') {
        None => ".".into(),
        Some(i) => {
            let d = strip_slashes(&s[..i]);
            if d.is_empty() {
                "/".into()
            } else {
                d
            }
        }
    }
}

/// Shell `basename`.
pub fn basename(p: &str) -> String {
    let s = strip_slashes(p);
    if s == "/" {
        return "/".into();
    }
    match s.rfind('/') {
        None => s,
        Some(i) => s[i + 1..].to_string(),
    }
}

/// os.path.dirname semantics on an absolute string path (no trailing-slash games).
pub fn py_dirname(p: &str) -> String {
    match p.rfind('/') {
        None => String::new(),
        Some(0) => "/".into(),
        Some(i) => {
            let head = &p[..i];
            let t = head.trim_end_matches('/');
            if t.is_empty() {
                "/".into()
            } else {
                t.to_string()
            }
        }
    }
}

/// os.path.abspath: join with cwd and normalise, without resolving symlinks.
pub fn abspath(p: &str) -> String {
    let joined = if p.starts_with('/') {
        p.to_string()
    } else {
        let cwd = std::env::current_dir()
            .map(|c| lossy(&c))
            .unwrap_or_else(|_| "/".into());
        format!("{}/{}", cwd, p)
    };
    normpath(&joined)
}

/// os.path.normpath for paths (absolute or relative).
pub fn normpath(p: &str) -> String {
    let abs = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !abs {
                    parts.push("..");
                }
            }
            x => parts.push(x),
        }
    }
    let body = parts.join("/");
    if abs {
        format!("/{body}")
    } else if body.is_empty() {
        ".".into()
    } else {
        body
    }
}

pub fn realpath(p: &str) -> Option<String> {
    let c = fs::canonicalize(p).ok()?;
    c.to_str().map(|s| s.to_string())
}

pub fn join(a: &str, b: &str) -> String {
    if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

pub fn rel_to(p: &Path, base: &Path) -> String {
    p.strip_prefix(base).map(lossy).unwrap_or_else(|_| lossy(p))
}

// ------------------------------------------------------------------ quoting

/// Python shlex.quote.
pub fn sh_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    let safe = s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./-_".contains(&b));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}

/// Python repr() of a str.
pub fn py_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

pub fn py_repr_list(v: &[String]) -> String {
    format!(
        "[{}]",
        v.iter().map(|s| py_repr(s)).collect::<Vec<_>>().join(", ")
    )
}

// ------------------------------------------------------------------ files

pub fn count_nl(b: &[u8]) -> usize {
    memchr::memchr_iter(b'\n', b).count()
}

/// Regular files below `d` (no symlinks, not descending into symlinked dirs),
/// in os.walk order: a directory's own files (sorted), then its subdirs (sorted).
pub fn walk_files(d: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_inner(d, &mut out);
    out
}

fn walk_inner(d: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(d) else { return };
    let mut names: Vec<OsString> = rd.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let mut dirs = Vec::new();
    for n in names {
        let p = d.join(&n);
        let Ok(m) = fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_dir() {
            dirs.push(p);
        } else if m.file_type().is_file() {
            out.push(p);
        }
    }
    for p in dirs {
        walk_inner(&p, out);
    }
}

/// Every entry below `d` as (dirs, files) per directory, os.walk style, sorted.
/// Callback gets (dir, subdir names, file names). Does not follow symlinks.
/// Callback for `walk_all`: (dir, subdirs, files).
pub type WalkFn<'a> = dyn FnMut(&Path, &[PathBuf], &[PathBuf]) + 'a;

pub fn walk_all(d: &Path, f: &mut WalkFn) {
    let Ok(rd) = fs::read_dir(d) else { return };
    let mut names: Vec<OsString> = rd.filter_map(|e| e.ok().map(|e| e.file_name())).collect();
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for n in names {
        let p = d.join(&n);
        // os.walk: is_dir() follows symlinks for classification
        if p.is_dir() {
            dirs.push(p);
        } else {
            files.push(p);
        }
    }
    f(d, &dirs, &files);
    for p in dirs {
        if !is_symlink(&p) {
            walk_all(&p, f);
        }
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> String {
    let n = TMP_SEQ.fetch_add(1, Ordering::SeqCst);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{}{:x}{:x}", std::process::id(), t, n)
}

/// Write via a temp file in the same dir + fsync + rename; keeps the mode.
pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    let mode = fs::metadata(path)
        .map(|m| m.mode() & 0o7777)
        .unwrap_or(0o644);
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut tries = 0;
    loop {
        let tmp = dir.join(format!(".claude-mv.{}.tmp", unique_suffix()));
        let f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp);
        let mut f = match f {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < 100 => {
                tries += 1;
                continue;
            }
            Err(e) => return Err(e),
        };
        let res = (|| {
            f.write_all(data)?;
            f.flush()?;
            f.sync_all()?;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
            fs::rename(&tmp, path)
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        return res;
    }
}

/// Copy a file with its mode and times (shutil.copy2-like, no xattrs).
pub fn copy2(src: &Path, dst: &Path) -> io::Result<()> {
    fs::copy(src, dst)?;
    if let Ok(m) = fs::metadata(src) {
        let _ = set_times(dst, &m);
    }
    Ok(())
}

fn set_times(p: &Path, m: &fs::Metadata) -> io::Result<()> {
    let c = cstr(p)?;
    let ts = [
        libc::timespec {
            tv_sec: m.atime() as _,
            tv_nsec: m.atime_nsec() as _,
        },
        libc::timespec {
            tv_sec: m.mtime() as _,
            tv_nsec: m.mtime_nsec() as _,
        },
    ];
    let r = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), ts.as_ptr(), 0) };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn cstr(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes().to_vec()).map_err(|_| io::Error::other("NUL in path"))
}

/// access(2)
pub fn access(p: &Path, mode: libc::c_int) -> bool {
    match cstr(p) {
        Ok(c) => unsafe { libc::access(c.as_ptr(), mode) == 0 },
        Err(_) => false,
    }
}

pub fn user_name(uid: u32) -> String {
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut res: *mut libc::passwd = std::ptr::null_mut();
    let r = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr(), buf.len(), &mut res) };
    if r == 0 && !res.is_null() && !pw.pw_name.is_null() {
        let n = unsafe { std::ffi::CStr::from_ptr(pw.pw_name) };
        return n.to_string_lossy().into_owned();
    }
    uid.to_string()
}

pub fn getuid() -> u32 {
    unsafe { libc::getuid() }
}

/// Local time as YYYYmmdd-HHMMSS.
pub fn stamp() -> String {
    let t = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Find an executable in PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for d in std::env::split_paths(&path) {
        let p = d.join(name);
        if p.is_file() && access(&p, libc::X_OK) {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("/a/b-c_d.e"), "/a/b-c_d.e");
        assert_eq!(sh_quote("/a b"), "'/a b'");
        assert_eq!(sh_quote("it's"), "'it'\"'\"'s'");
        assert_eq!(py_repr("/a b"), "'/a b'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr_list(&["a".into(), "b".into()]), "['a', 'b']");
    }

    #[test]
    fn path_helpers() {
        assert_eq!(strip_slashes("/a/b//"), "/a/b");
        assert_eq!(strip_slashes("/"), "/");
        assert_eq!(dirname("/a/b/"), "/a");
        assert_eq!(dirname("/a"), "/");
        assert_eq!(dirname("a"), ".");
        assert_eq!(basename("/a/b/"), "b");
        assert_eq!(normpath("/a/./b/../c//d"), "/a/c/d");
        assert_eq!(normpath("x/../../y"), "../y");
        assert_eq!(
            normpath(".claude/worktrees/wt1/.mcp.json"),
            ".claude/worktrees/wt1/.mcp.json"
        );
        assert_eq!(py_dirname("/a/b"), "/a");
        assert_eq!(py_dirname("/a"), "/");
    }
}
