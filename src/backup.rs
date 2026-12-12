//! Backup tar.gz of every file and projects dir that --apply may change.
//! Paths are stored relative to / so `tar -C / -xzf <backup>` restores them.

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// `<dir>/<stamp>-<name>.tar.gz`, then `-1`, `-2`, ... until neither the
/// archive nor its `.rollback` dir exists.
pub fn backup_name(dir: &Path, stamp: &str, name: &str, exists: &dyn Fn(&Path) -> bool) -> PathBuf {
    let mut n = 0u32;
    loop {
        let base = if n == 0 {
            format!("{stamp}-{name}")
        } else {
            format!("{stamp}-{name}-{n}")
        };
        let tgz = dir.join(format!("{base}.tar.gz"));
        let rb = dir.join(format!("{base}.rollback"));
        if !exists(&tgz) && !exists(&rb) {
            return tgz;
        }
        n += 1;
    }
}

/// The rollback dir that belongs to a backup name.
pub fn rollback_dir(backup: &Path) -> PathBuf {
    let s = backup.as_os_str().to_string_lossy();
    PathBuf::from(format!(
        "{}.rollback",
        s.strip_suffix(".tar.gz").unwrap_or(&s)
    ))
}

fn rel(p: &Path) -> PathBuf {
    p.strip_prefix("/")
        .map(|r| r.to_path_buf())
        .unwrap_or_else(|_| p.to_path_buf())
}

pub fn write(backup: &Path, paths: &[PathBuf]) -> io::Result<()> {
    // Another process may have claimed the name since backup_name ran.
    let f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(backup)?;
    let result = write_archive(f, paths);
    if result.is_err() {
        let _ = fs::remove_file(backup);
    }
    result
}

fn write_archive(f: fs::File, paths: &[PathBuf]) -> io::Result<()> {
    let enc = GzEncoder::new(f, Compression::default());
    let mut b = tar::Builder::new(enc);
    b.follow_symlinks(false);
    for p in paths {
        let m = fs::symlink_metadata(p)?;
        if m.file_type().is_dir() {
            b.append_dir_all(rel(p), p)?;
        } else {
            b.append_path_with_name(p, rel(p))?;
        }
    }
    let enc = b.into_inner()?;
    let f = enc.finish()?;
    f.sync_all()
}

/// Read the whole archive back (checks gzip CRC and tar structure).
pub fn check(backup: &Path) -> io::Result<usize> {
    let f = fs::File::open(backup)?;
    let mut a = tar::Archive::new(GzDecoder::new(f));
    let mut n = 0;
    for e in a.entries()? {
        let mut e = e?;
        io::copy(&mut e, &mut io::sink())?;
        n += 1;
    }
    // drain trailing bytes so the gzip trailer (CRC) is verified
    let mut rest = a.into_inner();
    let mut sink = Vec::new();
    rest.read_to_end(&mut sink)?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn names_count_up_without_eating_digits() {
        let dir = Path::new("/b");
        let taken: HashSet<PathBuf> = [
            "/b/20260101-000000-proj12.tar.gz",
            "/b/20260101-000000-proj12-1.tar.gz",
            "/b/20260101-000000-proj12-2.rollback",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        let got = backup_name(dir, "20260101-000000", "proj12", &|p| taken.contains(p));
        assert_eq!(got, PathBuf::from("/b/20260101-000000-proj12-3.tar.gz"));
        // ten collisions -> -10, not -10-11 or -1-10
        let mut taken: HashSet<PathBuf> = HashSet::new();
        taken.insert(PathBuf::from("/b/s-v2.tar.gz"));
        for i in 1..10 {
            taken.insert(PathBuf::from(format!("/b/s-v2-{i}.tar.gz")));
        }
        let got = backup_name(dir, "s", "v2", &|p| taken.contains(p));
        assert_eq!(got, PathBuf::from("/b/s-v2-10.tar.gz"));
        let got = backup_name(dir, "s", "v2", &|_| false);
        assert_eq!(got, PathBuf::from("/b/s-v2.tar.gz"));
        assert_eq!(rollback_dir(&got), PathBuf::from("/b/s-v2.rollback"));
    }
}
