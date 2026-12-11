//! Planning: find every piece of Claude state that refers to the old path,
//! check permissions (preflight) and print the plan. Changes nothing.

use crate::encode::{enc, projname, rw, under, MAXLEN};
use crate::herdr;
use crate::matcher::Matcher;
use crate::procs;
use crate::util::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const CONFIGS: [&str; 3] = [
    ".mcp.json",
    ".claude/settings.json",
    ".claude/settings.local.json",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Move,
    Copy,
    Already,
}

pub struct Ctx {
    pub mode: Mode,
    pub old: String,
    pub new: String,
    pub root: String,
    pub ch: PathBuf,
    pub cj: PathBuf,
    pub hist: PathBuf,
    pub herdr: PathBuf,
    pub backups: PathBuf,
    pub wt_rels: Vec<String>,
    pub wt_count: usize,
    pub herdr_action: String,
}

impl Ctx {
    pub fn copy(&self) -> bool {
        self.mode == Mode::Copy
    }
    pub fn rx(&self) -> Matcher {
        Matcher::new(self.old.as_bytes())
    }
}

pub struct FileHit {
    pub rel: String,
    pub hits: usize,
    pub lines: usize,
}

pub struct ProjDir {
    pub src: PathBuf,
    pub name: String,
    pub cwd: String,
    pub new_cwd: String,
    pub new_name: String,
    pub dst: PathBuf,
    pub how: String,
    pub nfiles: usize,
    pub files: Vec<FileHit>,
}

pub struct CjPlan {
    pub exists: bool,
    pub keys: Vec<(String, String)>,
    pub other_refs: usize,
}

pub struct HistPlan {
    pub exists: bool,
    pub lines: usize,
    pub hits: usize,
    pub total_lines: usize,
}

pub struct SessPlan {
    pub path: PathBuf,
    pub pid: Value,
    pub cwd: String,
    pub live: bool,
    pub state: procs::RecState,
    pub hits: usize,
    pub rewrite: bool,
}

pub struct PFile {
    pub rel: String,
    pub hits: usize,
    pub valid_json: bool,
    pub lines: usize,
}

pub struct Prob {
    pub path: String,
    pub needs: Vec<&'static str>,
    pub owner: String,
    pub mode: String,
    pub fix: String,
}

pub struct Plan {
    pub dirs: Vec<ProjDir>,
    pub candidates: Vec<PathBuf>,
    pub cj: CjPlan,
    pub hist: HistPlan,
    pub sessions: Vec<SessPlan>,
    pub pfiles: Vec<PFile>,
    pub herdr_action: String,
    pub herdr_entries: Vec<(String, String)>,
    pub errors: Vec<String>,
    pub notes: Vec<String>,
    pub preflight: Vec<Prob>,
    pub nothing_to_do: bool,
}

/// First non-empty "cwd" string in a transcript.
pub fn first_cwd(path: &Path) -> Option<String> {
    let data = fs::read(path).ok()?;
    for line in data.split(|&b| b == b'\n') {
        if memchr::memmem::find(line, b"\"cwd\"").is_none() {
            continue;
        }
        let Ok(o) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if let Some(c) = o.get("cwd").and_then(|c| c.as_str()) {
            if !c.is_empty() {
                return Some(c.to_string());
            }
        }
    }
    None
}

/// Most common element; ties go to the one seen first.
fn most_common(v: &[String]) -> String {
    let mut order: Vec<(&String, usize)> = Vec::new();
    for s in v {
        if let Some(e) = order.iter_mut().find(|(k, _)| *k == s) {
            e.1 += 1;
        } else {
            order.push((s, 1));
        }
    }
    let mut best = order[0];
    for e in &order[1..] {
        if e.1 > best.1 {
            best = *e;
        }
    }
    best.0.clone()
}

fn list_dir_sorted(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(d)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub fn scan_projects(
    cx: &Ctx,
    errors: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> (Vec<ProjDir>, Vec<PathBuf>) {
    let (old, new) = (&cx.old, &cx.new);
    let projects = cx.ch.join("projects");
    let e_old = enc(old);
    let prefix: String = e_old.chars().take(MAXLEN).collect();
    let mut dirs = Vec::new();
    let mut cands = Vec::new();
    if !projects.is_dir() {
        return (dirs, cands);
    }
    let rx = cx.rx();
    for name in list_dir_sorted(&projects) {
        let d = projects.join(&name);
        if !d.is_dir() || is_symlink(&d) || !name.starts_with(&prefix) {
            continue;
        }
        cands.push(d.clone());
        let mut jsonls: Vec<PathBuf> = list_dir_sorted(&d)
            .into_iter()
            .filter(|f| f.ends_with(".jsonl"))
            .map(|f| d.join(f))
            .collect();
        if jsonls.is_empty() {
            jsonls = walk_files(&d)
                .into_iter()
                .filter(|p| p.to_string_lossy().ends_with(".jsonl"))
                .collect();
            jsonls.sort();
        }
        let cwds: Vec<String> = jsonls.iter().filter_map(|p| first_cwd(p)).collect();
        let home: String;
        let how: String;
        if !cwds.is_empty() {
            let m: Vec<String> = cwds
                .iter()
                .filter(|c| projname(c) == name)
                .cloned()
                .collect();
            let mut h: Option<String> = None;
            if !m.is_empty() {
                let homes: BTreeSet<&String> = m.iter().collect();
                if homes.len() > 1
                    && homes.iter().any(|c| under(c, old))
                    && !homes.iter().all(|c| under(c, old))
                {
                    let list: Vec<String> = homes.iter().map(|s| s.to_string()).collect();
                    errors.push(format!(
                        "{}: holds sessions of several folders that encode the same, some inside old and some \
                         not: {}; cannot split it automatically",
                        name,
                        py_repr_list(&list)
                    ));
                    continue;
                }
                h = Some(most_common(&m));
            } else if cwds.iter().all(|c| under(c, old)) {
                let mc = most_common(&cwds);
                notes.push(format!(
                    "{}: no cwd encodes to the dir name; using {}",
                    name,
                    py_repr(&mc)
                ));
                h = Some(mc);
            }
            match h {
                Some(hh) if under(&hh, old) => home = hh,
                other => {
                    if cwds.iter().any(|c| under(c, old)) {
                        let who = other.unwrap_or_else(|| cwds[0].clone());
                        notes.push(format!(
                            "{}: belongs to {} (not under old) but mentions old path; NOT touched",
                            name,
                            py_repr(&who)
                        ));
                    }
                    continue;
                }
            }
            how = "cwd".into();
        } else {
            if name != projname(old) {
                if name.starts_with(&format!("{e_old}-")) {
                    notes.push(format!(
                        "{name}: no transcripts with cwd; name is ambiguous; NOT touched"
                    ));
                }
                continue;
            }
            home = old.clone();
            how = "name (no transcripts)".into();
        }
        let new_home = rw(&home, old, new);
        let new_name = projname(&new_home);
        let rx_self = if new_name != name {
            Some(Matcher::new(std::os::unix::ffi::OsStrExt::as_bytes(
                d.as_os_str(),
            )))
        } else {
            None
        };
        let mut nfiles = 0;
        let mut hits = Vec::new();
        for p in walk_files(&d) {
            nfiles += 1;
            let Ok(data) = fs::read(&p) else { continue }; // reported by preflight
            let n = rx.count(&data) + rx_self.as_ref().map(|r| r.count(&data)).unwrap_or(0);
            if n > 0 {
                hits.push(FileHit {
                    rel: rel_to(&p, &d),
                    hits: n,
                    lines: count_nl(&data),
                });
            }
        }
        dirs.push(ProjDir {
            src: d.clone(),
            name: name.clone(),
            cwd: home,
            new_cwd: new_home,
            dst: projects.join(&new_name),
            new_name,
            how,
            nfiles,
            files: hits,
        });
    }
    (dirs, cands)
}

pub fn is_valid_json(b: &[u8]) -> bool {
    serde_json::from_slice::<Value>(b).is_ok()
}

pub fn make_plan(cx: &Ctx) -> Plan {
    let (old, new) = (&cx.old, &cx.new);
    let rx = cx.rx();
    let mut errors = Vec::new();
    let mut notes = Vec::new();
    let (dirs, candidates) = scan_projects(cx, &mut errors, &mut notes);
    for x in &dirs {
        if (x.new_name != x.name || cx.copy()) && lexists(&x.dst) {
            errors.push(format!(
                "target projects dir already exists (no merging): {}",
                lossy(&x.dst)
            ));
        }
        if dirs.iter().filter(|y| y.new_name == x.new_name).count() > 1 {
            errors.push(format!("two projects dirs would map to {}", x.new_name));
        }
    }

    let mut cj = CjPlan {
        exists: lexists(&cx.cj) && cx.cj.exists(),
        keys: Vec::new(),
        other_refs: 0,
    };
    if cj.exists {
        let raw = fs::read(&cx.cj).unwrap_or_default();
        let data: Value = match serde_json::from_slice(&raw) {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!("cannot parse {}: {}", lossy(&cx.cj), e));
                json!({})
            }
        };
        if let Some(pr) = data.get("projects").and_then(|p| p.as_object()) {
            let moving: BTreeSet<&String> = pr.keys().filter(|k| under(k, old)).collect();
            for k in pr.keys() {
                if under(k, old) {
                    let nk = rw(k, old, new);
                    if pr.contains_key(&nk) && !moving.contains(&nk) {
                        errors.push(format!(
                            "{}: projects key already exists: {}",
                            lossy(&cx.cj),
                            nk
                        ));
                    }
                    cj.keys.push((k.clone(), nk));
                }
            }
        }
        cj.other_refs = rx.count(&raw).saturating_sub(cj.keys.len());
    }

    let mut hist = HistPlan {
        exists: cx.hist.exists(),
        lines: 0,
        hits: 0,
        total_lines: 0,
    };
    if hist.exists {
        let raw = fs::read(&cx.hist).unwrap_or_default();
        for line in split_lines_keep(&raw) {
            hist.total_lines += 1;
            let n = rx.count(line);
            if n > 0 {
                hist.lines += 1;
                hist.hits += n;
            }
        }
    }

    let mut sessions = Vec::new();
    if !cx.copy() {
        for f in session_files(&cx.ch) {
            let Ok(raw) = fs::read(&f) else { continue };
            let Ok(d) = serde_json::from_slice::<Value>(&raw) else {
                continue;
            };
            let Some(c) = d.get("cwd").and_then(|c| c.as_str()) else {
                continue;
            };
            if !d.is_object() || !under(c, old) {
                continue;
            }
            let pid = d.get("pid").cloned().unwrap_or(Value::Null);
            let state = procs::session_state(&pid);
            let live = state.live();
            sessions.push(SessPlan {
                path: f.clone(),
                pid,
                cwd: c.to_string(),
                live,
                state,
                hits: rx.count(&raw),
                rewrite: !live,
            });
        }
    }

    let mut pfiles = Vec::new();
    let mut bases = vec![String::new()];
    bases.extend(cx.wt_rels.iter().cloned());
    for base in &bases {
        for c in CONFIGS {
            let rel = normpath(&if base.is_empty() {
                c.to_string()
            } else {
                format!("{base}/{c}")
            });
            let ap = PathBuf::from(join(&cx.root, &rel));
            if is_plain_file(&ap) {
                let data = fs::read(&ap).unwrap_or_default();
                pfiles.push(PFile {
                    rel,
                    hits: rx.count(&data),
                    valid_json: is_valid_json(&data),
                    lines: count_nl(&data),
                });
            }
        }
    }

    let mut herdr_entries = Vec::new();
    if cx.herdr_action != "none" && cx.herdr.exists() {
        if let Some((_, hits)) = herdr::scan(&cx.herdr, old, new) {
            herdr_entries = hits;
        }
    }

    let mut p = Plan {
        dirs,
        candidates,
        cj,
        hist,
        sessions,
        pfiles,
        herdr_action: cx.herdr_action.clone(),
        herdr_entries,
        errors,
        notes,
        preflight: Vec::new(),
        nothing_to_do: false,
    };
    p.preflight = preflight(cx, &p);
    p.nothing_to_do = p.dirs.is_empty()
        && p.cj.keys.is_empty()
        && p.hist.hits == 0
        && !p.sessions.iter().any(|s| s.rewrite && s.hits > 0)
        && !p.pfiles.iter().any(|c| c.hits > 0)
        && p.herdr_entries.is_empty()
        && cx.wt_count == 0;
    p
}

/// Lines including their trailing '\n' (last one may lack it).
pub fn split_lines_keep(b: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut s = 0;
    for i in memchr::memchr_iter(b'\n', b) {
        out.push(&b[s..=i]);
        s = i + 1;
    }
    if s < b.len() {
        out.push(&b[s..]);
    }
    out
}

pub fn session_files(ch: &Path) -> Vec<PathBuf> {
    let d = ch.join("sessions");
    let mut v: Vec<PathBuf> = list_dir_sorted(&d)
        .into_iter()
        .filter(|n| n.ends_with(".json") && !n.starts_with('.'))
        .map(|n| d.join(n))
        .filter(|p| p.exists())
        .collect();
    v.sort();
    v
}

pub fn preflight(cx: &Ctx, p: &Plan) -> Vec<Prob> {
    let me = getuid();
    let mut probs = Vec::new();
    let mut seen: BTreeSet<(PathBuf, &'static str)> = BTreeSet::new();
    let mut chk = |path: &Path, need: &'static str, probs: &mut Vec<Prob>| {
        if !lexists(path) || !seen.insert((path.to_path_buf(), need)) {
            return;
        }
        let mut bad = Vec::new();
        if need.contains('r') && !access(path, libc::R_OK) {
            bad.push("read");
        }
        if need.contains('w') && !access(path, libc::W_OK) {
            bad.push("write");
        }
        if need.contains('x') && !access(path, libc::X_OK) {
            bad.push("enter");
        }
        if bad.is_empty() {
            return;
        }
        let Ok(st) = fs::symlink_metadata(path) else {
            return;
        };
        let isdir = st.file_type().is_dir();
        let owner = user_name(st.uid());
        let ps = lossy(path);
        let fix = if st.uid() != me {
            let user = std::env::var("USER").unwrap_or_else(|_| me.to_string());
            format!("sudo chown {} {}", user, sh_quote(&ps))
        } else {
            format!(
                "chmod u+{} {}",
                if isdir { "rwx" } else { "rw" },
                sh_quote(&ps)
            )
        };
        probs.push(Prob {
            path: ps,
            needs: bad,
            owner,
            mode: format!("0o{:o}", st.mode() & 0o7777),
            fix,
        });
    };
    let projects = cx.ch.join("projects");
    if !p.dirs.is_empty() {
        chk(&projects, "rwx", &mut probs);
    }
    // anything unreadable in a candidate dir could hide a transcript that belongs to old
    for c in &p.candidates {
        chk(c, "rx", &mut probs);
        walk_all(c, &mut |_, dirs, files| {
            for d in dirs {
                chk(d, "rx", &mut probs);
            }
            for f in files {
                chk(f, "r", &mut probs);
            }
        });
    }
    for x in &p.dirs {
        chk(&x.src, "rwx", &mut probs);
        let withhits: BTreeSet<&str> = x.files.iter().map(|f| f.rel.as_str()).collect();
        let src = x.src.clone();
        walk_all(&x.src, &mut |root, dirs, files| {
            for d in dirs {
                chk(d, "rx", &mut probs);
            }
            if files
                .iter()
                .any(|f| withhits.contains(rel_to(f, &src).as_str()))
            {
                chk(root, "rwx", &mut probs);
            }
            for f in files {
                let rel = rel_to(f, &src);
                let need = if withhits.contains(rel.as_str()) && !cx.copy() {
                    "rw"
                } else {
                    "r"
                };
                chk(f, need, &mut probs);
            }
        });
    }
    let herdr_active = p.herdr_action == "rewrite" && !p.herdr_entries.is_empty();
    for (f, active) in [
        (&cx.cj, !p.cj.keys.is_empty()),
        (&cx.hist, p.hist.hits > 0),
        (&cx.herdr, herdr_active),
    ] {
        if active {
            chk(f, "rw", &mut probs);
            chk(f.parent().unwrap_or(Path::new("/")), "rwx", &mut probs);
        }
    }
    for s in &p.sessions {
        if s.rewrite {
            chk(&s.path, "rw", &mut probs);
            chk(s.path.parent().unwrap_or(Path::new("/")), "rwx", &mut probs);
        }
    }
    for c in &p.pfiles {
        if c.hits > 0 {
            let ap = PathBuf::from(join(&cx.root, &c.rel));
            chk(&ap, "rw", &mut probs);
            chk(ap.parent().unwrap_or(Path::new("/")), "rwx", &mut probs);
        }
    }
    if matches!(cx.mode, Mode::Move | Mode::Copy) {
        chk(Path::new(&py_dirname(&cx.new)), "rwx", &mut probs);
    }
    if cx.mode == Mode::Move {
        chk(Path::new(&py_dirname(&cx.old)), "rwx", &mut probs);
        chk(Path::new(&cx.old), "w", &mut probs);
    }
    if cx.copy() {
        chk(Path::new(&cx.old), "rx", &mut probs);
    }
    let mut b = cx.backups.clone();
    while !b.as_os_str().is_empty() && !b.exists() {
        match b.parent() {
            Some(pp) => b = pp.to_path_buf(),
            None => break,
        }
    }
    if !b.as_os_str().is_empty() {
        chk(&b, "rwx", &mut probs);
    }
    probs
}

fn pid_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => other.to_string(),
    }
}

pub fn print_plan(cx: &Ctx, p: &Plan) {
    let verb = if cx.copy() { "copy" } else { "move" };
    say(&format!(
        "Claude projects dirs to {}: {}",
        verb,
        p.dirs.len()
    ));
    for x in &p.dirs {
        let nh: usize = x.files.iter().map(|f| f.hits).sum();
        say(&format!("  {}", x.name));
        say(&format!("    cwd   {}   (matched by {})", x.cwd, x.how));
        say(&format!("    ->    {}", x.new_name));
        say(&format!(
            "    files {}, files with old path {}, occurrences {}",
            x.nfiles,
            x.files.len(),
            nh
        ));
    }
    for n in &p.notes {
        say(&format!("  note: {n}"));
    }
    let cjs = lossy(&cx.cj);
    if !p.cj.exists {
        say(&format!("{cjs}: missing"));
    } else {
        say(&format!(
            "{}: {} projects key(s) to {}",
            cjs,
            p.cj.keys.len(),
            if cx.copy() { "duplicate" } else { "move" }
        ));
    }
    for (k, nk) in &p.cj.keys {
        say(&format!("    {k}  ->  {nk}"));
    }
    if p.cj.other_refs > 0 {
        say(&format!(
            "    note: {} other mention(s) of old path elsewhere in the file (left unchanged)",
            p.cj.other_refs
        ));
    }
    let hs = lossy(&cx.hist);
    if !p.hist.exists {
        say(&format!("{hs}: missing"));
    } else {
        say(&format!(
            "{}: {} line(s), {} occurrence(s) to {}",
            hs,
            p.hist.lines,
            p.hist.hits,
            if cx.copy() { "duplicate" } else { "rewrite" }
        ));
    }
    if !cx.copy() {
        say(&format!(
            "Session records ({}/sessions) under old: {}",
            lossy(&cx.ch),
            p.sessions.len()
        ));
        for s in &p.sessions {
            let b = s
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            say(&format!(
                "    {}  pid {}  {}",
                b,
                pid_str(&s.pid),
                match s.state {
                    procs::RecState::Live => "LIVE: left alone",
                    procs::RecState::LiveUnverified =>
                        "LIVE (running, cannot check that it is Claude): left alone",
                    procs::RecState::Dead => "dead: rewrite",
                    procs::RecState::NotClaude =>
                        "stale (pid now belongs to a non-Claude process): rewrite",
                }
            ));
        }
    }
    say(&format!(
        "Project config files with old path: {}",
        p.pfiles.iter().filter(|c| c.hits > 0).count()
    ));
    for c in &p.pfiles {
        if c.hits > 0 {
            say(&format!(
                "    {}: {} occurrence(s){}",
                c.rel,
                c.hits,
                if c.valid_json {
                    ""
                } else {
                    " (not valid JSON now)"
                }
            ));
        }
    }
    if !p.herdr_entries.is_empty() {
        say(&format!(
            "Herdr session.json entries with old path: {} ({})",
            p.herdr_entries.len(),
            if p.herdr_action == "rewrite" {
                "will be rewritten"
            } else {
                "Herdr server running: will NOT be changed"
            }
        ));
        for (ptr, v) in &p.herdr_entries {
            say(&format!("    {ptr}: {v}"));
        }
    }
    for e in &p.errors {
        say(&format!("  ERROR: {e}"));
    }
    if !p.preflight.is_empty() {
        say(&format!(
            "\nPREFLIGHT: {} path(s) are not accessible enough:",
            p.preflight.len()
        ));
        for q in p.preflight.iter().take(40) {
            say(&format!(
                "  {}  (needs {}; owner {}, mode {})\n      fix: {}",
                q.path,
                q.needs.join("+"),
                q.owner,
                q.mode,
                q.fix
            ));
        }
        if p.preflight.len() > 40 {
            say(&format!("  ... and {} more", p.preflight.len() - 40));
        }
    }
}

pub fn prob_json(q: &Prob) -> Value {
    json!({"path": q.path, "needs": q.needs, "owner": q.owner, "mode": q.mode, "fix": q.fix})
}

/// --already-moved with only <new>: candidates for the old location.
/// Returns the sorted list (exactly one = detected).
pub fn detect_old(cx_ch: &Path, cj: &Path, hist: &Path, newp: &str) -> Vec<String> {
    let base = basename(newp);
    let mut cands: BTreeSet<String> = BTreeSet::new();
    if let Some(d) = fs::read(cj)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    {
        if let Some(pr) = d.get("projects").and_then(|p| p.as_object()) {
            cands.extend(pr.keys().cloned());
        }
    }
    if let Ok(raw) = fs::read(hist) {
        for line in raw.split(|&b| b == b'\n') {
            if let Ok(o) = serde_json::from_slice::<Value>(line) {
                if let Some(p) = o.get("project").and_then(|p| p.as_str()) {
                    cands.insert(p.to_string());
                }
            }
        }
    }
    let projects = cx_ch.join("projects");
    for name in list_dir_sorted(&projects) {
        let dd = projects.join(&name);
        if !dd.is_dir() {
            continue;
        }
        for f in list_dir_sorted(&dd) {
            if f.ends_with(".jsonl") {
                if let Some(c) = first_cwd(&dd.join(&f)) {
                    cands.insert(c);
                }
            }
        }
    }
    let keep: Vec<String> = cands
        .into_iter()
        .filter(|c| {
            c.starts_with('/')
                && basename(c.trim_end_matches('/')) == base
                && !lexists(Path::new(c))
                && !under(c, newp)
                && !under(newp, c)
        })
        .collect();
    let mut out: Vec<String> = keep
        .iter()
        .filter(|c| !keep.iter().any(|o| o != *c && under(c, o)))
        .cloned()
        .collect();
    out.sort();
    out
}
