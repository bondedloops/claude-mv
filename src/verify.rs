//! Verification after --apply: nothing left at the old path, line counts
//! unchanged, JSON still parses, Herdr session.json clean when rewritten.

use crate::apply::Rec;
use crate::herdr;
use crate::plan::{is_valid_json, Ctx, Plan};
use crate::procs;
use crate::util::*;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

pub fn verify(cx: &Ctx, p: &Plan, recs: &[Rec]) -> Vec<String> {
    let rx = cx.rx();
    let copy = cx.copy();
    let mut bad = Vec::new();
    for r in recs {
        let ps = lossy(&r.path);
        if !r.path.exists() {
            bad.push(format!("rewritten file is missing: {ps}"));
            continue;
        }
        if r.check_lines {
            let exp = r.lines_before + r.added.unwrap_or(0);
            if r.lines_after != exp {
                bad.push(format!(
                    "line count changed in {}: {} -> {}",
                    ps, r.lines_before, r.lines_after
                ));
            }
            let cur = fs::read(&r.path)
                .map(|b| count_nl(&b))
                .unwrap_or(usize::MAX);
            if cur != r.lines_after {
                bad.push(format!(
                    "{} changed after rewrite: {} lines, expected {}",
                    ps, cur, r.lines_after
                ));
            }
        }
    }
    for x in &p.dirs {
        let d = &x.dst;
        if !d.is_dir() {
            bad.push(format!("missing projects dir {}", lossy(d)));
            continue;
        }
        for f in walk_files(d) {
            let n = fs::read(&f).map(|b| rx.count(&b)).unwrap_or(0);
            if n > 0 {
                bad.push(format!("{}: {} occurrence(s) of old path", lossy(&f), n));
            }
        }
        if copy {
            if !x.src.is_dir() {
                bad.push(format!(
                    "original projects dir disappeared: {}",
                    lossy(&x.src)
                ));
            }
        } else if &x.src != d && lexists(&x.src) {
            bad.push(format!("old projects dir still exists: {}", lossy(&x.src)));
        }
    }
    if cx.cj.exists() {
        let cjs = lossy(&cx.cj);
        match fs::read(&cx.cj)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()))
        {
            Ok(data) => {
                let empty = serde_json::Map::new();
                let keys = data
                    .get("projects")
                    .and_then(|v| v.as_object())
                    .unwrap_or(&empty);
                for (k, nk) in &p.cj.keys {
                    if !keys.contains_key(nk) {
                        bad.push(format!("{cjs}: key missing: {nk}"));
                    }
                    if copy && !keys.contains_key(k) {
                        bad.push(format!("{cjs}: original key missing: {k}"));
                    }
                    if !copy && keys.contains_key(k) {
                        bad.push(format!("{cjs}: key still at old path: {k}"));
                    }
                }
            }
            Err(e) => bad.push(format!("{cjs} does not parse: {e}")),
        }
    }
    if !copy && cx.hist.exists() && p.hist.hits > 0 {
        let n = fs::read(&cx.hist).map(|b| rx.count(&b)).unwrap_or(0);
        if n > 0 {
            bad.push(format!(
                "{}: {} occurrence(s) of old path left",
                lossy(&cx.hist),
                n
            ));
        }
    }
    for c in &p.pfiles {
        let ap = PathBuf::from(join(&cx.new, &c.rel));
        if c.hits > 0 && (!ap.is_file() || fs::read(&ap).map(|b| rx.is_match(&b)).unwrap_or(true)) {
            bad.push(format!(
                "{} still mentions old path (or is missing)",
                lossy(&ap)
            ));
        }
    }
    for s in &p.sessions {
        if s.rewrite
            && s.path.exists()
            && fs::read(&s.path).map(|b| rx.is_match(&b)).unwrap_or(false)
            && !procs::session_live(&s.pid)
        {
            bad.push(format!("{} still mentions old path", lossy(&s.path)));
        }
    }
    for r in recs {
        if !matches!(r.kind, "session" | "project-file" | "herdr") {
            continue;
        }
        let data = fs::read(&r.path).unwrap_or_default();
        if r.kind != "herdr" && rx.is_match(&data) {
            bad.push(format!("{} still mentions old path", lossy(&r.path)));
        }
        if r.kind == "herdr" {
            // the rewritten session.json must not reference the old folder anywhere
            match herdr::scan_bytes(&data, &cx.old, &cx.new) {
                Some((_, hits)) if !hits.is_empty() => bad.push(format!(
                    "{}: {} value(s) still reference the old path",
                    lossy(&r.path),
                    hits.len()
                )),
                _ => {}
            }
        }
        if r.valid_json_before.flatten() != Some(false) && !is_valid_json(&data) {
            bad.push(format!("{} is no longer valid JSON", lossy(&r.path)));
        }
    }
    bad
}
