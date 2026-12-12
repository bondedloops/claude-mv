//! --apply: rewrite Claude state. Every replaced file is snapshotted in the
//! journal first (except files of a fresh copy, which rollback removes whole).

use crate::encode::{rw, under};
use crate::herdr;
use crate::journal::Journal;
use crate::matcher::Matcher;
use crate::plan::{is_valid_json, split_lines_keep, Ctx, Plan};
use crate::procs;
use crate::util::*;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Why a step stopped.
pub enum Stop {
    Fail(String),
    Signal(i32),
}

impl From<std::io::Error> for Stop {
    fn from(e: std::io::Error) -> Self {
        Stop::Fail(e.to_string())
    }
}

impl From<String> for Stop {
    fn from(e: String) -> Self {
        Stop::Fail(e)
    }
}

/// Named test hook + pending-signal check.
pub fn checkpoint(name: &str) -> Result<(), Stop> {
    crate::hooks::point(name).map_err(Stop::Fail)?;
    tick()
}

/// Pending-signal check only.
pub fn tick() -> Result<(), Stop> {
    match crate::signals::pending() {
        Some(s) => Err(Stop::Signal(s)),
        None => Ok(()),
    }
}

/// One rewritten file, for verification and the --json report.
pub struct Rec {
    pub kind: &'static str,
    pub path: PathBuf,
    pub hits: usize,
    pub lines_before: usize,
    pub lines_after: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
    /// Some(..) only for rewrite(): was the file valid JSON before (None = not checked)
    pub valid_json_before: Option<Option<bool>>,
    pub check_lines: bool,
    pub added: Option<usize>,
}

impl Rec {
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("kind".into(), json!(self.kind));
        m.insert("path".into(), json!(lossy(&self.path)));
        m.insert("hits".into(), json!(self.hits));
        m.insert("lines_before".into(), json!(self.lines_before));
        m.insert("lines_after".into(), json!(self.lines_after));
        m.insert("bytes_before".into(), json!(self.bytes_before));
        m.insert("bytes_after".into(), json!(self.bytes_after));
        if let Some(v) = self.valid_json_before {
            m.insert("valid_json_before".into(), json!(v));
        }
        if !self.check_lines {
            m.insert("check_lines".into(), json!(false));
        }
        if let Some(a) = self.added {
            m.insert("added".into(), json!(a));
        }
        Value::Object(m)
    }
}

/// Replace matches in a file (several substitutions in order). Snapshot first
/// when a journal is given. With `validate`, a file that was valid JSON must
/// stay valid JSON.
pub fn rewrite(
    path: &Path,
    subs: &[(&Matcher, &[u8])],
    jr: Option<&mut Journal>,
    recs: &mut Vec<Rec>,
    kind: &'static str,
    validate: bool,
) -> Result<usize, Stop> {
    let data = fs::read(path).map_err(|e| Stop::Fail(format!("{}: {}", lossy(path), e)))?;
    let mut out = data.clone();
    let mut n = 0;
    for (rx, rep) in subs {
        let (o, k) = rx.replace(&out, rep);
        out = o;
        n += k;
    }
    if n == 0 {
        return Ok(0);
    }
    let mut was_valid = None;
    if validate {
        let v = is_valid_json(&data);
        was_valid = Some(v);
        if v && !is_valid_json(&out) {
            return Err(Stop::Fail(format!(
                "{}: rewrite would break its JSON",
                lossy(path)
            )));
        }
    }
    if let Some(j) = jr {
        j.snap(path, true)?;
    }
    atomic_write(path, &out).map_err(|e| Stop::Fail(format!("{}: {}", lossy(path), e)))?;
    recs.push(Rec {
        kind,
        path: path.to_path_buf(),
        hits: n,
        lines_before: count_nl(&data),
        lines_after: count_nl(&out),
        bytes_before: data.len(),
        bytes_after: out.len(),
        valid_json_before: Some(was_valid),
        check_lines: true,
        added: None,
    });
    Ok(n)
}

fn cp_tree(src: &Path, dst: &Path) -> Result<(), Stop> {
    // Journal::created already reserved dst. Copy the contents, including dotfiles.
    let st = Command::new("cp")
        .arg("-pPR")
        .arg(src.join("."))
        .arg(dst)
        .status()?;
    if st.success() {
        Ok(())
    } else {
        Err(Stop::Fail(format!(
            "cp -pPR {} {} failed ({st})",
            lossy(src),
            lossy(dst)
        )))
    }
}

/// Copy a project folder (ditto on macOS keeps xattrs/resource forks).
pub fn copy_tree(src: &Path, dst: &Path) -> Result<(), Stop> {
    let ditto = Path::new("/usr/bin/ditto");
    if cfg!(target_os = "macos") && ditto.exists() {
        let st = Command::new(ditto).arg(src).arg(dst).status()?;
        if st.success() {
            return Ok(());
        }
        return Err(Stop::Fail(format!(
            "ditto {} {} failed ({st})",
            lossy(src),
            lossy(dst)
        )));
    }
    cp_tree(src, dst)
}

pub fn apply_state(cx: &Ctx, p: &Plan, jr: &mut Journal, recs: &mut Vec<Rec>) -> Result<(), Stop> {
    let (old, new) = (cx.old.as_str(), cx.new.as_str());
    let rx = cx.rx();
    let newb = new.as_bytes();
    let copy = cx.copy();
    let mut total = 0;
    let mut first = true;
    for x in &p.dirs {
        let (src, dst) = (&x.src, &x.dst);
        if copy {
            jr.created(dst)?;
            cp_tree(src, dst)?;
        } else if src != dst {
            jr.rename(src, dst)?;
            fs::rename(src, dst).map_err(|e| {
                Stop::Fail(format!("rename {} -> {}: {}", lossy(src), lossy(dst), e))
            })?;
        }
        let self_rx;
        let srcb = std::os::unix::ffi::OsStrExt::as_bytes(src.as_os_str()).to_vec();
        let dstb = std::os::unix::ffi::OsStrExt::as_bytes(dst.as_os_str()).to_vec();
        let mut subs: Vec<(&Matcher, &[u8])> = vec![(&rx, newb)];
        if x.new_name != x.name {
            self_rx = Matcher::new(&srcb);
            subs.push((&self_rx, &dstb));
        }
        let mut n = 0;
        for f in walk_files(dst) {
            let k = rewrite(
                &f,
                &subs,
                if copy { None } else { Some(&mut *jr) },
                recs,
                "projects",
                false,
            )?;
            n += k;
            if k > 0 && first {
                first = false;
                checkpoint("mid_projects")?;
            }
            tick()?;
        }
        total += n;
        say(&format!(
            "  {} -> {}: {} replacement(s){}",
            x.name,
            x.new_name,
            n,
            if copy { " (copy)" } else { "" }
        ));
    }
    say(&format!("  projects total replacements: {total}"));
    checkpoint("after_projects")?;

    // ~/.claude.json
    if p.cj.exists && !p.cj.keys.is_empty() {
        let raw = fs::read(&cx.cj)?;
        let mut data: Value = serde_json::from_slice(&raw)
            .map_err(|e| Stop::Fail(format!("{}: {}", lossy(&cx.cj), e)))?;
        let pr = data
            .get("projects")
            .and_then(|v| v.as_object())
            .cloned()
            .ok_or_else(|| Stop::Fail(format!("{}: projects vanished", lossy(&cx.cj))))?;
        let mut newpr = Map::new();
        for (k, v) in pr {
            if under(&k, old) {
                let nk = rw(&k, old, new);
                if copy {
                    newpr.insert(k, v.clone());
                    newpr.insert(nk, v);
                } else {
                    newpr.insert(nk, v);
                }
            } else {
                newpr.insert(k, v);
            }
        }
        data["projects"] = Value::Object(newpr);
        let out = herdr::dumps_like(&data, &raw);
        if !is_valid_json(&out) {
            return Err(Stop::Fail(format!(
                "{}: produced invalid JSON",
                lossy(&cx.cj)
            )));
        }
        jr.snap(&cx.cj, true)?;
        atomic_write(&cx.cj, &out)?;
        recs.push(Rec {
            kind: "claude.json",
            path: cx.cj.clone(),
            hits: p.cj.keys.len(),
            lines_before: count_nl(&raw),
            lines_after: count_nl(&out),
            bytes_before: raw.len(),
            bytes_after: out.len(),
            valid_json_before: None,
            check_lines: false,
            added: None,
        });
        say(&format!(
            "  {}: {} {} projects key(s)",
            lossy(&cx.cj),
            if copy { "duplicated" } else { "moved" },
            p.cj.keys.len()
        ));
    }
    checkpoint("after_claudejson")?;

    // history
    if p.hist.hits > 0 {
        if copy {
            let raw = fs::read(&cx.hist)?;
            let mut out = Vec::with_capacity(raw.len() * 2);
            let mut dup = 0;
            for line in split_lines_keep(&raw) {
                out.extend_from_slice(line);
                if rx.is_match(line) {
                    let (mut nl, _) = rx.replace(line, newb);
                    if !nl.ends_with(b"\n") {
                        nl.insert(0, b'\n');
                    }
                    out.extend_from_slice(&nl);
                    dup += 1;
                }
            }
            jr.snap(&cx.hist, true)?;
            atomic_write(&cx.hist, &out)?;
            recs.push(Rec {
                kind: "history",
                path: cx.hist.clone(),
                hits: dup,
                lines_before: count_nl(&raw),
                lines_after: count_nl(&out),
                bytes_before: raw.len(),
                bytes_after: out.len(),
                valid_json_before: None,
                check_lines: true,
                added: Some(dup),
            });
            say(&format!(
                "  {}: duplicated {} line(s)",
                lossy(&cx.hist),
                dup
            ));
        } else {
            let n = rewrite(&cx.hist, &[(&rx, newb)], Some(jr), recs, "history", false)?;
            say(&format!("  {}: {} replacement(s)", lossy(&cx.hist), n));
        }
    }
    checkpoint("after_history")?;

    // stale session records
    for s in &p.sessions {
        if !s.rewrite || !s.path.exists() {
            continue;
        }
        if procs::session_live(&s.pid) {
            say(&format!(
                "  {}: process came alive meanwhile; left alone",
                lossy(&s.path)
            ));
            continue;
        }
        let n = rewrite(&s.path, &[(&rx, newb)], Some(jr), recs, "session", true)?;
        say(&format!("  {}: {} replacement(s)", lossy(&s.path), n));
        tick()?;
    }
    checkpoint("after_sessions")?;

    // project config files (now inside the new folder)
    for c in &p.pfiles {
        if c.hits == 0 {
            continue;
        }
        let ap = PathBuf::from(join(new, &c.rel));
        let n = rewrite(
            &ap,
            &[(&rx, newb)],
            if copy { None } else { Some(&mut *jr) },
            recs,
            "project-file",
            true,
        )?;
        say(&format!("  {}: {} replacement(s)", lossy(&ap), n));
        tick()?;
    }
    checkpoint("after_configs")?;
    Ok(())
}

/// Rewrite (or just report) Herdr's session.json.
pub fn herdr_step(
    cx: &Ctx,
    rewrite_it: bool,
    jr: &mut Journal,
    recs: &mut Vec<Rec>,
) -> Result<(), Stop> {
    if !cx.herdr.exists() {
        say("  no Herdr session.json");
        return Ok(());
    }
    let raw = fs::read(&cx.herdr)?;
    let Some((out, hits)) = herdr::scan_bytes(&raw, &cx.old, &cx.new) else {
        say("  session.json does not mention old path");
        return Ok(());
    };
    if hits.is_empty() {
        say("  session.json does not mention old path");
        return Ok(());
    }
    for (ptr, v) in &hits {
        say(&format!("  {ptr}: {v}"));
    }
    if rewrite_it {
        let b = herdr::dumps_like(&out, &raw);
        jr.snap(&cx.herdr, true)?;
        atomic_write(&cx.herdr, &b)?;
        recs.push(Rec {
            kind: "herdr",
            path: cx.herdr.clone(),
            hits: hits.len(),
            lines_before: count_nl(&raw),
            lines_after: count_nl(&b),
            bytes_before: raw.len(),
            bytes_after: b.len(),
            valid_json_before: None,
            check_lines: false,
            added: None,
        });
        say(&format!("  rewrote {} value(s)", hits.len()));
    } else {
        say(&format!(
            "  {} value(s) reference old path (not changed)",
            hits.len()
        ));
    }
    Ok(())
}
