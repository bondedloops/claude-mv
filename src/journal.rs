//! Journal of every change made during --apply (journal.jsonl next to the
//! backup) plus hard-link snapshots of replaced files, and the rollback that
//! replays it backwards.

use crate::util::{copy2, lexists, lossy};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Journal {
    snaps: PathBuf,
    file: fs::File,
    n: u64,
}

impl Journal {
    pub fn open(dir: &Path) -> io::Result<Journal> {
        let snaps = dir.join("snaps");
        fs::create_dir_all(&snaps)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("journal.jsonl"))?;
        Ok(Journal { snaps, file, n: 0 })
    }

    fn add(&mut self, e: Value) -> io::Result<()> {
        let mut line = serde_json::to_vec(&e).map_err(io::Error::other)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.flush()?;
        self.file.sync_data()
    }

    pub fn rename(&mut self, src: &Path, dst: &Path) -> io::Result<()> {
        self.add(json!({"op": "rename", "src": lossy(src), "dst": lossy(dst)}))
    }

    pub fn created(&mut self, path: &Path) -> io::Result<()> {
        self.add(json!({"op": "created", "path": lossy(path)}))
    }

    /// Keep the original of a file before it is replaced. `link` only for
    /// files we replace atomically ourselves (the old inode stays untouched).
    pub fn snap(&mut self, path: &Path, link: bool) -> io::Result<()> {
        self.n += 1;
        let s = self
            .snaps
            .join(format!("{}-{:06}", std::process::id(), self.n));
        let mut done = false;
        if link && fs::hard_link(path, &s).is_ok() {
            done = true;
        }
        if !done {
            copy2(path, &s)?;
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

fn remove_any(p: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(p)?;
    if m.file_type().is_dir() {
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p)
    }
}

/// Replay the journal in `dir` backwards.
pub fn rollback(dir: &Path) -> RollbackResult {
    let mut res = RollbackResult {
        actions: Vec::new(),
        failed: Vec::new(),
    };
    let text = fs::read(dir.join("journal.jsonl")).unwrap_or_default();
    let entries: Vec<Value> = text
        .split(|&b| b == b'\n')
        .filter(|l| !l.iter().all(|b| b.is_ascii_whitespace()))
        .filter_map(|l| serde_json::from_slice(l).ok())
        .collect();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for e in entries.iter().rev() {
        let op = e.get("op").and_then(|v| v.as_str()).unwrap_or("");
        let s = |k: &str| PathBuf::from(e.get(k).and_then(|v| v.as_str()).unwrap_or(""));
        let r: io::Result<()> = (|| {
            match op {
                "snap" => {
                    let (path, snap) = (s("path"), s("snap"));
                    if let Some(d) = path.parent() {
                        if !dirs.iter().any(|x| x == d) {
                            dirs.push(d.to_path_buf());
                        }
                    }
                    if lexists(&snap) {
                        if fs::rename(&snap, &path).is_err() {
                            let mut tmp = path.clone().into_os_string();
                            tmp.push(".claude-mv-restore");
                            let tmp = PathBuf::from(tmp);
                            copy2(&snap, &tmp)?;
                            fs::rename(&tmp, &path)?;
                            fs::remove_file(&snap)?;
                        }
                        res.actions.push(format!("restored {}", lossy(&path)));
                    }
                }
                "rename" => {
                    let (src, dst) = (s("src"), s("dst"));
                    if lexists(&dst) && !lexists(&src) {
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
                    if lexists(&path) {
                        remove_any(&path)?;
                        res.actions.push(format!("removed {}", lossy(&path)));
                    }
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(err) = r {
            res.failed.push(format!("{op} {e}: {err}"));
        }
    }
    // leftovers of interrupted atomic writes
    for d in dirs {
        if let Ok(rd) = fs::read_dir(&d) {
            for ent in rd.flatten() {
                let n = ent.file_name();
                let n = n.to_string_lossy();
                if n.starts_with(".claude-mv.") && n.ends_with(".tmp") {
                    let _ = fs::remove_file(ent.path());
                }
            }
        }
    }
    res
}
