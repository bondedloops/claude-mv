//! Journal of every change made during --apply (journal.jsonl next to the
//! backup) plus hard-link snapshots of replaced files, and the rollback that
//! replays it backwards.

use crate::util::{copy2, lossy};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Journal {
    snaps: PathBuf,
    file: fs::File,
    n: u64,
    last_move: Option<(PathBuf, PathBuf)>,
}

impl Journal {
    pub fn open(dir: &Path) -> io::Result<Journal> {
        let snaps = dir.join("snaps");
        fs::create_dir_all(&snaps)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("journal.jsonl"))?;
        Ok(Journal {
            snaps,
            file,
            n: 0,
            last_move: None,
        })
    }

    fn add(&mut self, e: Value) -> io::Result<()> {
        self.last_move = None;
        let mut line = serde_json::to_vec(&e).map_err(io::Error::other)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.flush()?;
        self.file.sync_data()
    }

    pub fn rename(&mut self, src: &Path, dst: &Path) -> io::Result<()> {
        self.add(json!({"op": "rename", "src": lossy(src), "dst": lossy(dst)}))?;
        self.last_move = Some((src.to_owned(), dst.to_owned()));
        Ok(())
    }

    pub fn created(&mut self, path: &Path) -> io::Result<()> {
        // The optional compatibility symlink follows a move at its old path.
        if let Some((src, dst)) = self.last_move.take() {
            if src == path {
                if exists(path)? {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                return self.add(json!({"op":"created","path":lossy(path),"target":lossy(&dst)}));
            }
        }
        // Reserve exclusively before recording anything rollback could delete.
        fs::create_dir(path)?;
        let result = (|| {
            let m = fs::symlink_metadata(path)?;
            self.add(json!({"op":"created","path":lossy(path),"dev":m.dev(),"ino":m.ino()}))
        })();
        if result.is_err() {
            let _ = fs::remove_dir(path);
        }
        result
    }

    /// Keep the original of a file before it is replaced. `link` only for
    /// files we replace atomically ourselves (the old inode stays untouched).
    pub fn snap(&mut self, path: &Path, link: bool) -> io::Result<()> {
        self.n += 1;
        let s = self
            .snaps
            .join(format!("{}-{:06}", std::process::id(), self.n));
        if !link || fs::hard_link(path, &s).is_err() {
            // A failed copy must never be replayed or overwrite an older snapshot.
            fs::File::create_new(&s)?;
            if let Err(err) = copy2(path, &s) {
                let _ = fs::remove_file(&s);
                return Err(err);
            }
        }
        self.add(json!({"op": "snap", "path": lossy(path), "snap": lossy(&s)}))
    }
}

pub struct RollbackResult {
    pub actions: Vec<String>,
    pub failed: Vec<String>,
}

impl RollbackResult {
    pub fn ok(&self) -> bool {
        self.failed.is_empty()
    }
    pub fn to_json(&self) -> Value {
        json!({"actions": self.actions, "failed": self.failed, "ok": self.ok()})
    }
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn valid_entry(e: &Value) -> bool {
    let path = |k: &str| {
        e[k].as_str()
            .is_some_and(|v| !v.is_empty() && !v.contains('\0'))
    };
    match e["op"].as_str() {
        Some("rename") => path("src") && path("dst"),
        Some("snap") => path("path") && path("snap"),
        Some("created") => {
            let identity = e.get("dev").is_some() || e.get("ino").is_some();
            path("path")
                && if identity {
                    e["dev"].is_u64() && e["ino"].is_u64() && e.get("target").is_none()
                } else {
                    e.get("target").is_none() || path("target")
                }
        }
        _ => false,
    }
}

fn restore(snap: &Path, path: &Path) -> io::Result<()> {
    if fs::rename(snap, path).is_ok() {
        // POSIX rename is a no-op if both names still point at the original inode.
        if snap != path && exists(snap)? {
            fs::remove_file(snap)?;
        }
        return Ok(());
    }
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".claude-mv-restore-{}", std::process::id()));
    fs::File::create_new(&tmp)?;
    if let Err(err) = copy2(snap, &tmp).and_then(|_| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::remove_file(snap)
}

/// Replay the journal in `dir` backwards.
pub fn rollback(dir: &Path) -> RollbackResult {
    let mut res = RollbackResult {
        actions: Vec::new(),
        failed: Vec::new(),
    };
    let journal = dir.join("journal.jsonl");
    let text = match fs::read(&journal) {
        Ok(text) => text,
        Err(err) => {
            res.failed.push(format!("{}: {err}", journal.display()));
            return res;
        }
    };
    let mut entries = Vec::new();
    for (i, line) in text.split(|&b| b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<Value>(line) {
            Ok(entry) if valid_entry(&entry) => entries.push(entry),
            _ => {
                res.failed.push(format!(
                    "{}:{}: invalid journal entry",
                    journal.display(),
                    i + 1
                ));
                return res;
            }
        }
    }
    for e in entries.iter().rev() {
        let op = e.get("op").and_then(|v| v.as_str()).unwrap_or("");
        let s = |k: &str| PathBuf::from(e.get(k).and_then(|v| v.as_str()).unwrap_or(""));
        let r: io::Result<()> = (|| {
            match op {
                "snap" => {
                    let (path, snap) = (s("path"), s("snap"));
                    if exists(&snap)? {
                        restore(&snap, &path)?;
                        res.actions.push(format!("restored {}", lossy(&path)));
                    }
                }
                "rename" => {
                    let (src, dst) = (s("src"), s("dst"));
                    if exists(&dst)? {
                        if exists(&src)? {
                            return Err(io::Error::other("original path occupied"));
                        }
                        if fs::rename(&dst, &src).is_err() {
                            let st = Command::new("mv").arg("--").arg(&dst).arg(&src).status()?;
                            if !st.success() {
                                return Err(io::Error::other(format!("mv exited with {st}")));
                            }
                        }
                        res.actions
                            .push(format!("moved back {} -> {}", lossy(&dst), lossy(&src)));
                    }
                }
                "created" => {
                    let path = s("path");
                    if exists(&path)? {
                        let m = fs::symlink_metadata(&path)?;
                        if let Some(dev) = e["dev"].as_u64() {
                            if !m.is_dir() || m.dev() != dev || Some(m.ino()) != e["ino"].as_u64() {
                                return Err(io::Error::other("copy destination replaced"));
                            }
                        } else if let Some(target) = e["target"].as_str() {
                            if fs::read_link(&path)? != Path::new(target) {
                                return Err(io::Error::other("symlink replaced"));
                            }
                        }
                        // Older journals only recorded the path.
                        if m.is_dir() {
                            fs::remove_dir_all(&path)?;
                        } else {
                            fs::remove_file(&path)?;
                        }
                        res.actions.push(format!("removed {}", lossy(&path)));
                    }
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(err) = r {
            res.failed.push(format!("{op} {e}: {err}"));
            // Earlier renames may move the failed snapshot's destination.
            break;
        }
    }
    res
}
