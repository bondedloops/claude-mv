//! --json report (same shape as the bash version's).

use crate::plan::{prob_json, Mode};
use crate::util::{join, lossy};
use crate::Run;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

fn none_if_empty(s: &str) -> Value {
    if s.is_empty() {
        Value::Null
    } else {
        json!(s)
    }
}

pub fn build(r: &Run, code: i32, status: &str, msg: &str) -> Value {
    let byp: HashMap<PathBuf, &crate::apply::Rec> =
        r.recs.iter().map(|x| (x.path.clone(), x)).collect();
    let p = r.plan.as_ref();
    let (hist_path, _) = r.claude_paths();

    let dirs: Vec<Value> = p
        .map(|p| {
            p.dirs
                .iter()
                .map(|x| {
                    let det: Vec<Value> = x
                        .files
                        .iter()
                        .map(|f| {
                            let rec = byp.get(&x.dst.join(&f.rel));
                            json!({"path": f.rel, "hits": f.hits, "lines_before": f.lines,
                                   "lines_after": rec.map(|r| r.lines_after)})
                        })
                        .collect();
                    json!({
                        "src": lossy(&x.src), "dst": lossy(&x.dst), "cwd": x.cwd, "new_cwd": x.new_cwd,
                        "matched_by": x.how, "files": x.nfiles, "files_with_hits": x.files.len(),
                        "occurrences": x.files.iter().map(|f| f.hits).sum::<usize>(), "files_detail": det,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let claude_json = p.map(|p| {
        let keys: Vec<Value> = p.cj.keys.iter().map(|(k, nk)| json!([k, nk])).collect();
        json!({"exists": p.cj.exists, "keys": keys, "other_refs": p.cj.other_refs})
    });
    let history = p.map(|p| {
        json!({"exists": p.hist.exists, "lines": p.hist.lines, "hits": p.hist.hits,
               "total_lines": p.hist.total_lines,
               "lines_after": byp.get(&hist_path).map(|r| r.lines_after)})
    });
    let sessions: Vec<Value> = p
        .map(|p| {
            p.sessions
                .iter()
                .map(|s| {
                    json!({"path": lossy(&s.path), "pid": s.pid, "cwd": s.cwd, "live": s.live, "state": s.state.as_str(), "hits": s.hits,
                           "action": if s.rewrite { "rewrite" } else { "skip-live" }})
                })
                .collect()
        })
        .unwrap_or_default();
    let project_files: Vec<Value> = p
        .map(|p| {
            p.pfiles
                .iter()
                .map(|c| {
                    let ap = PathBuf::from(join(&r.new, &c.rel));
                    json!({"rel": c.rel, "hits": c.hits, "valid_json": c.valid_json, "lines": c.lines,
                           "lines_after": byp.get(&ap).map(|r| r.lines_after)})
                })
                .collect()
        })
        .unwrap_or_default();
    let herdr = p.map(|p| {
        let e: Vec<Value> = p
            .herdr_entries
            .iter()
            .map(|(ptr, v)| json!({"ptr": ptr, "value": v}))
            .collect();
        json!({"action": p.herdr_action, "entries": e})
    });
    let mode = match r.mode() {
        Mode::Move => "move",
        Mode::Copy => "copy",
        Mode::Already => "already-moved",
    };
    json!({
        "tool": "claude-mv",
        "version": crate::version(),
        "mode": mode,
        "apply": r.applying(),
        "status": status,
        "exit_code": code,
        "message": none_if_empty(msg),
        "old": none_if_empty(&r.old),
        "new": none_if_empty(&r.new),
        "moved_into": none_if_empty(&r.into),
        "cross_filesystem": r.crossfs,
        "backup": r.backup.as_ref().map(|b| lossy(b)),
        "busy_sessions": r.busy.iter().map(|b| json!({"pid": b.pid, "cwd": b.cwd, "source": b.source}))
            .collect::<Vec<_>>(),
        "preflight": p.map(|p| p.preflight.iter().map(prob_json).collect::<Vec<_>>()).unwrap_or_default(),
        "projects_dirs": dirs,
        "claude_json": claude_json,
        "history": history,
        "sessions": sessions,
        "project_files": project_files,
        "herdr": herdr,
        "git_worktrees": r.wt,
        "xcode": {"apps": r.apps.iter().map(|a| lossy(a)).collect::<Vec<_>>(), "derived_data": r.derived, "derived_data_skipped": r.derived_other},
        "rewritten_files": r.recs.iter().map(|x| x.to_json()).collect::<Vec<_>>(),
        "integrity_ok": r.recs.iter().filter(|x| x.check_lines)
            .all(|x| x.lines_before + x.added.unwrap_or(0) == x.lines_after),
        "rollback": r.rollback.as_ref().map(|x| x.to_json()),
        "errors": p.map(|p| p.errors.clone()).unwrap_or_default(),
        "notes": p.map(|p| p.notes.clone()).unwrap_or_default(),
    })
}
