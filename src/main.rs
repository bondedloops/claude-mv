//! claude-mv — move (or copy) a project folder and carry Claude Code's per-path
//! state with it: transcripts, memory, ~/.claude.json project settings, prompt
//! history, stale session records, project .mcp.json/settings, git worktree
//! links and Herdr pane folders.
//!
//! Default is a DRY RUN (changes nothing). See --help.

mod apply;
mod backup;
mod encode;
mod herdr;
mod hooks;
mod journal;
mod matcher;
mod plan;
mod procs;
mod report;
mod signals;
mod util;
mod verify;

use apply::{checkpoint, Rec, Stop};
use journal::Journal;
use plan::{Ctx, Mode, Plan};
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use util::*;

const VERSION: &str = include_str!("../VERSION");

pub fn version() -> &'static str {
    VERSION.trim()
}

// Exit codes
const E_OK: i32 = 0;
const E_ERR: i32 = 1;
const E_NOOP: i32 = 2;
const E_BUSY: i32 = 3;
const E_ROLLEDBACK: i32 = 4;
const E_CANCEL: i32 = 5;
const E_RBFAIL: i32 = 6;

#[cfg(target_os = "macos")]
const DEFAULT_LSREGISTER: &str =
    "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

fn env_path(name: &str, default: impl FnOnce() -> PathBuf) -> PathBuf {
    match std::env::var_os(name) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => default(),
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub struct Env {
    claude_home: PathBuf,
    claude_json: PathBuf,
    herdr_home: PathBuf,
    backups: PathBuf,
}

impl Env {
    fn load() -> Env {
        Env {
            claude_home: env_path("CLAUDE_HOME", || home().join(".claude")),
            claude_json: env_path("CLAUDE_JSON", || home().join(".claude.json")),
            herdr_home: env_path("HERDR_HOME", || home().join(".config/herdr")),
            backups: env_path("CLAUDE_MV_BACKUPS", || home().join(".claude-mv-backups")),
        }
    }
}

const ABOUT: &str = "Cleanly and safely move/rename a coding project folder, \
without breaking or losing Claude context.";

fn synopsis() -> String {
    format!(
        "Usage: {PROG} [options] <old-folder> <new-folder>
       {PROG} [options] --copy <folder> <new-folder>
       {PROG} [options] --already-moved [<old-folder>] <new-folder>
"
    )
}

/// A path for the help text: below $HOME it is shown as `~/<rest>`.
fn tilde(p: &Path) -> String {
    let s = lossy(p);
    let h = std::env::var("HOME").unwrap_or_default();
    let h = h.trim_end_matches('/');
    if h.is_empty() {
        return s;
    }
    match s.strip_prefix(h) {
        Some("") => "~".to_string(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => s,
    }
}

fn usage(e: &Env) -> String {
    let (ch, cj, hh, bk) = (
        tilde(&e.claude_home),
        tilde(&e.claude_json),
        tilde(&e.herdr_home),
        tilde(&e.backups),
    );
    format!(
        "{PROG}: {ABOUT}

{}
Move a project folder and move Claude Code's per-path state with it:
  - {ch}/projects/<encoded-path>/ (transcripts, subagents, tool-results,
    *.meta.json, memory) for the folder and all its subfolders/worktrees
  - \"projects\" keys in {cj}
  - \"project\" paths in {ch}/history.jsonl
  - stale {ch}/sessions/*.json records (only if their pid is no longer
    a running Claude process)
  - .mcp.json, .claude/settings.json, .claude/settings.local.json in the folder
    and in its git worktrees
  - git worktree links, Herdr pane folders ({hh}/session.json, only
    while the Herdr server is not running); on macOS: .app bundles are
    unregistered from LaunchServices and DerivedData* dirs that look like
    Xcode's (ModuleCache.noindex, Build, Index(.noindex), Logs or info.plist
    at the top) are deleted after success

Default is a DRY RUN: nothing is changed, the full plan is printed with counts.
With --apply a backup tar.gz is written first, and if anything fails (or you
press Ctrl-C) every change is rolled back automatically.

--apply refuses while a Claude session runs inside the folder: a `claude`
process (or `node` running Claude Code) whose working directory is inside it,
or a {ch}/sessions/*.json record for it whose pid is a running Claude
process (a pid that exists but cannot be inspected also counts). Checked
again right before the folder is moved.

Destination (like GNU mv):
  {PROG} ~/code/proj ~/work/proj2   new does not exist: rename -> ~/work/proj2
  {PROG} ~/code/proj ~/contrib/     existing dir + trailing slash: move INTO it
                                     -> ~/contrib/proj (no question)
  {PROG} ~/code/proj ~/contrib      existing dir, no trailing slash: also INTO it
                                     -> ~/contrib/proj, but asks first [y/N]
                                     (add the trailing slash or -y to skip)
  A new path that exists but is a file or a symlink (even to a dir) is refused.

Options:
  --apply           actually do it
  --copy            copy the folder and duplicate its Claude state for the copy;
                    the original folder and its state stay untouched
  --already-moved   the folder was already moved by hand: only fix Claude state.
                    <new> must exist and <old> must not. With only <new>, <old>
                    is detected from recorded state (same folder name, path no
                    longer exists); if that is ambiguous the candidates are listed
  --symlink         leave a symlink old -> new after moving
  -y, --yes         don't ask when <new-folder> is an existing dir without slash
  --json            machine-readable report on stdout (human log goes to stderr)
  --encode <path>   print the ~/.claude/projects folder name Claude Code uses
                    for <path> (absolute path, as recorded) and exit
  --version         print version
  -h, --help        show this help

Exit codes:
  0  ok (or dry run ok)
  1  error / refused (bad arguments, checks or preflight failed)
  2  nothing to do
  3  Claude sessions are running inside the folder (quit them first)
  4  something failed during --apply and everything was rolled back
  5  cancelled by the user (answered no, or Ctrl-C before anything changed)
  6  rollback itself failed: follow the printed manual UNDO steps

Environment overrides (defaults shown):
  CLAUDE_HOME={ch}
  CLAUDE_JSON={cj}
  HERDR_HOME={hh}
  CLAUDE_MV_BACKUPS={bk}
  CLAUDE_MV_HERDR_RUNNING=0|1   force Herdr-server detection (testing)
  CLAUDE_MV_LSREGISTER=<path>   lsregister binary to use (macOS)
  CLAUDE_MV_FORCE_CROSSFS=1     treat the destination as another filesystem
",
        synopsis()
    )
}

fn usage_err(msg: &str) -> ! {
    eprint_line(&format!("{PROG}: error: {msg} (see --help)"));
    std::process::exit(E_ERR);
}

// ------------------------------------------------------------------ labels

/// Herdr progress label on our own terminal. Silent, best-effort, never fails.
fn lbl(text: &str) {
    let Some(id) = std::env::var_os("HC_TERMINAL_ID").filter(|v| !v.is_empty()) else {
        return;
    };
    let Some(hc) = which("hc") else { return };
    let mut arg = OsString::from("claude-mv=");
    arg.push(text);
    let child = Command::new(hc)
        .arg("label")
        .arg(id)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return };
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if t0.elapsed() > Duration::from_secs(2) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

// ------------------------------------------------------------------ run state

struct Args {
    apply: bool,
    symlink: bool,
    yes: bool,
    json: bool,
    mode: Mode,
    paths: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// nothing changed yet: a signal cancels
    Checks,
    /// changes may have been made: failures and signals roll back
    Armed,
    /// rolling back or committed: signals no longer roll back
    Done,
}

pub struct Run {
    env: Env,
    apply: bool,
    symlink: bool,
    mode: Mode,
    json: bool,
    cur_step: String,
    phase: Phase,
    pub old: String,
    pub new: String,
    pub into: String,
    pub crossfs: bool,
    pub backup: Option<PathBuf>,
    rbdir: Option<PathBuf>,
    cx: Option<Ctx>,
    pub plan: Option<Plan>,
    pub busy: Vec<procs::Busy>,
    pub wt: Vec<String>,
    is_git: bool,
    pub apps: Vec<PathBuf>,
    pub derived: Vec<String>,
    pub derived_other: Vec<String>,
    pub recs: Vec<Rec>,
    pub rollback: Option<journal::RollbackResult>,
}

impl Run {
    pub fn mode(&self) -> Mode {
        self.mode
    }
    pub fn applying(&self) -> bool {
        self.apply
    }
    pub fn claude_paths(&self) -> (PathBuf, PathBuf) {
        (
            self.env.claude_home.join("history.jsonl"),
            self.env.claude_json.clone(),
        )
    }

    fn stage(&mut self, a: &str, b: &str) {
        self.cur_step = b.to_string();
        lbl(&format!("{a} {b}"));
    }

    fn finish(&mut self, code: i32, status: &str, msg: &str) -> ! {
        if self.json {
            let r = report::build(self, code, status, msg);
            let mut out = serde_json::to_vec_pretty(&r).unwrap_or_default();
            out.push(b'\n');
            let mut so = std::io::stdout().lock();
            let _ = so.write_all(&out);
            let _ = so.flush();
        }
        match status {
            "ok" => lbl("done"),
            "dry-run" => lbl("dry run done"),
            "cancelled" => lbl("cancelled"),
            "nothing-to-do" => lbl("nothing to do"),
            "rolled-back" => lbl(&format!("failed: {} (rolled back)", self.cur_step)),
            _ => lbl(&format!("failed: {}", self.cur_step)),
        }
        let _ = std::io::stdout().flush();
        std::process::exit(code);
    }

    fn fail(&mut self, code: i32, status: &str, msg: &str) -> ! {
        eprint_line(&format!("{PROG}: error: {msg}"));
        self.finish(code, status, msg)
    }

    fn die(&mut self, msg: &str) -> ! {
        if self.phase == Phase::Armed {
            self.abort(msg);
        }
        self.fail(E_ERR, "refused", msg)
    }

    /// React to a failed or interrupted step.
    fn stop(&mut self, s: Stop, what: &str) -> ! {
        match s {
            Stop::Signal(sig) => self.on_signal(sig),
            Stop::Fail(e) => {
                warn(&e);
                self.die(what)
            }
        }
    }

    fn on_signal(&mut self, sig: i32) -> ! {
        let name = signals::name(sig);
        if self.phase == Phase::Armed {
            self.abort(&format!("interrupted by {name}"));
        }
        self.phase = Phase::Done;
        eprint_line("Interrupted. Nothing was changed.");
        self.finish(
            E_CANCEL,
            "cancelled",
            &format!("interrupted by {name} before any change"),
        )
    }

    /// Test hook + pending signal.
    fn point(&mut self, name: &str, what: &str) {
        if let Err(s) = checkpoint(name) {
            self.stop(s, what);
        }
    }

    fn check_signal(&mut self) {
        if self.phase != Phase::Done {
            if let Some(s) = signals::pending() {
                self.on_signal(s);
            }
        }
    }

    /// Roll back everything recorded in the journal. Signals are ignored now.
    fn abort(&mut self, msg: &str) -> ! {
        self.phase = Phase::Done;
        eprint_line(&format!("{PROG}: error: {msg}"));
        hdr("ROLLING BACK");
        let rbdir = self.rbdir.clone().unwrap_or_default();
        let res = if hooks::fail_rollback() {
            say("  injected rollback failure");
            journal::RollbackResult {
                actions: Vec::new(),
                failed: vec!["injected rollback failure".into()],
            }
        } else {
            let res = journal::rollback(&rbdir);
            for a in &res.actions {
                say(&format!("  {a}"));
            }
            for a in &res.failed {
                say(&format!("  FAILED: {a}"));
            }
            res
        };
        let ok = res.ok();
        self.rollback = Some(res);
        if ok {
            let _ = fs::remove_dir_all(&rbdir);
            let b = self
                .backup
                .as_ref()
                .map(|b| lossy(b))
                .unwrap_or_else(|| "none".into());
            say(&format!(
                "  Rolled back. Everything is as it was before. Backup kept: {b}"
            ));
            self.finish(E_ROLLEDBACK, "rolled-back", &format!("{msg}; rolled back"));
        }
        say(&format!(
            "  ROLLBACK FAILED. Journal and snapshots kept in: {}",
            lossy(&rbdir)
        ));
        self.print_undo();
        self.finish(
            E_RBFAIL,
            "rollback-failed",
            &format!("{msg}; rollback failed"),
        )
    }

    fn print_undo(&self) {
        hdr("Manual UNDO");
        if let Some(p) = &self.plan {
            for d in &p.dirs {
                if d.src != d.dst || self.mode == Mode::Copy {
                    say(&format!("  rm -rf {}", sh_quote(&lossy(&d.dst))));
                }
            }
        }
        match self.mode {
            Mode::Move => {
                if self.symlink {
                    say(&format!("  rm {}", sh_quote(&self.old)));
                }
                say(&format!(
                    "  mv {} {}",
                    sh_quote(&self.new),
                    sh_quote(&self.old)
                ));
            }
            Mode::Copy => say(&format!("  rm -rf {}", sh_quote(&self.new))),
            Mode::Already => {}
        }
        if let Some(b) = &self.backup {
            say(&format!("  tar -C / -xzf {}", sh_quote(&lossy(b))));
        }
        if self.mode == Mode::Move && !self.wt.is_empty() {
            let mut line = format!("  git -C {} worktree repair", sh_quote(&self.old));
            for p in &self.wt {
                let q = if p.starts_with(&format!("{}/", self.new)) {
                    encode::rw(p, &self.new, &self.old)
                } else {
                    p.clone()
                };
                line.push(' ');
                line.push_str(&sh_quote(&q));
            }
            say(&line);
        }
        if self.mode == Mode::Already {
            say(&format!(
                "  # the folder itself stays where you moved it: {}",
                sh_quote(&self.new)
            ));
        }
        if !self.derived.is_empty() {
            say("  # DerivedData was deleted; Xcode rebuilds it");
        }
    }

    fn cx(&self) -> &Ctx {
        self.cx.as_ref().expect("ctx")
    }

    fn busy_roots(&self) -> Vec<String> {
        let mut v = vec![self.old.clone()];
        if self.mode == Mode::Already {
            v.push(self.new.clone());
        }
        v
    }

    fn scan_busy(&self) -> Vec<procs::Busy> {
        let roots = self.busy_roots();
        let refs: Vec<&str> = roots.iter().map(|s| s.as_str()).collect();
        let (busy, warns) = procs::scan_busy(&refs, &self.env.claude_home);
        for w in &warns {
            warn(w);
        }
        busy
    }

    /// Everything --apply may change, for the backup.
    fn backup_list(&self) -> Vec<PathBuf> {
        let cx = self.cx();
        let p = self.plan.as_ref().expect("plan");
        let mut out = Vec::new();
        if self.mode != Mode::Copy {
            out.extend(p.dirs.iter().map(|d| d.src.clone()));
            out.extend(
                p.sessions
                    .iter()
                    .filter(|s| s.rewrite)
                    .map(|s| s.path.clone()),
            );
            out.extend(
                p.pfiles
                    .iter()
                    .filter(|c| c.hits > 0)
                    .map(|c| PathBuf::from(join(&cx.root, &c.rel))),
            );
            if p.herdr_action == "rewrite" && !p.herdr_entries.is_empty() {
                out.push(cx.herdr.clone());
            }
        }
        for f in [&cx.cj, &cx.hist] {
            if f.is_file() {
                out.push(f.clone());
            }
        }
        out
    }
}

fn bad_chars(s: &str) -> bool {
    s.contains('\n') || s.contains('"') || s.contains('\\')
}

fn arg_str(a: &OsString) -> String {
    match a.to_str() {
        Some(s) => s.to_string(),
        None => {
            eprint_line(&format!(
                "{PROG}: error: paths that are not valid UTF-8 are not supported: {}",
                a.to_string_lossy()
            ));
            std::process::exit(E_ERR);
        }
    }
}

fn parse_args(env: &Env) -> Args {
    let mut a = Args {
        apply: false,
        symlink: false,
        yes: false,
        json: false,
        mode: Mode::Move,
        paths: Vec::new(),
    };
    let mut encode: Option<String> = None;
    if std::env::args_os().len() <= 1 {
        eprint!(
            "{PROG}: {ABOUT}\n\n{}\nRun '{PROG} --help' for details.\n",
            synopsis()
        );
        std::process::exit(E_ERR);
    }
    let mut it = std::env::args_os().skip(1);
    while let Some(arg) = it.next() {
        let s = arg.to_string_lossy().into_owned();
        match s.as_str() {
            "--apply" => a.apply = true,
            "--symlink" => a.symlink = true,
            "-y" | "--yes" => a.yes = true,
            "--json" => a.json = true,
            "--copy" | "--already-moved" => {
                if a.mode != Mode::Move {
                    usage_err("--copy and --already-moved exclude each other");
                }
                a.mode = if s == "--copy" {
                    Mode::Copy
                } else {
                    Mode::Already
                };
            }
            "--version" => {
                println!("{PROG} {}", version());
                std::process::exit(0);
            }
            "--encode" => match it.next() {
                Some(p) => encode = Some(p.to_string_lossy().into_owned()),
                None => usage_err("--encode needs a path"),
            },
            "-h" | "--help" => {
                print!("{}", usage(env));
                std::process::exit(0);
            }
            "--" => {
                for r in it.by_ref() {
                    a.paths.push(arg_str(&r));
                }
                break;
            }
            x if x.starts_with('-') => usage_err(&format!("unknown option: {x}")),
            _ => a.paths.push(arg_str(&arg)),
        }
    }
    if let Some(p) = encode {
        println!("{}", encode::projname(&p));
        std::process::exit(0);
    }
    if a.mode == Mode::Already {
        if !(a.paths.len() == 1 || a.paths.len() == 2) {
            usage_err("--already-moved takes [<old>] <new>");
        }
    } else if a.paths.len() != 2 {
        usage_err("expected <old-folder> <new-folder>");
    }
    if a.mode == Mode::Copy && a.symlink {
        usage_err("--symlink makes no sense with --copy");
    }
    if a.mode == Mode::Already && a.symlink {
        usage_err("--symlink is not supported with --already-moved");
    }
    a
}

/// Read one answer line from the terminal; Ok(true) for y/Y/yes.
fn ask_tty(r: &mut Run, mut tty: fs::File) -> bool {
    let fd = std::os::unix::io::AsRawFd::as_raw_fd(&tty);
    let mut line = Vec::new();
    loop {
        r.check_signal();
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let n = unsafe { libc::poll(&mut pfd, 1, 100) };
        if n <= 0 {
            continue;
        }
        let mut b = [0u8; 256];
        match tty.read(&mut b) {
            Ok(0) => break,
            Ok(k) => {
                line.extend_from_slice(&b[..k]);
                if line.contains(&b'\n') {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    r.check_signal();
    let s = String::from_utf8_lossy(&line);
    let ans = s.lines().next().unwrap_or("").trim().to_string();
    matches!(ans.as_str(), "y" | "Y" | "yes")
}

fn git_out(args: &[&std::ffi::OsStr]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Top-level entries of which at least one is in every Xcode DerivedData dir.
const XCODE_DERIVED_MARKERS: &[&str] = &[
    "ModuleCache.noindex",
    "Build",
    "Index.noindex",
    "Index",
    "Logs",
    "info.plist",
];

/// Does this `DerivedData*` dir look like Xcode's (so it is safe to delete)?
fn is_xcode_derived(p: &Path) -> bool {
    XCODE_DERIVED_MARKERS
        .iter()
        .any(|m| fs::symlink_metadata(p.join(m)).is_ok())
}

/// Xcode bundles and `DerivedData*` dirs under root (skipping node_modules and
/// .git). `DerivedData*` dirs go to `derived` if they look like Xcode's, else
/// to `other`; neither is descended into.
fn find_xcode(
    root: &Path,
    apps: &mut Vec<PathBuf>,
    derived: &mut Vec<PathBuf>,
    other: &mut Vec<PathBuf>,
) {
    let Ok(rd) = fs::read_dir(root) else { return };
    let mut names: Vec<OsString> = rd.flatten().map(|e| e.file_name()).collect();
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    for n in names {
        let p = root.join(&n);
        let Ok(m) = fs::symlink_metadata(&p) else {
            continue;
        };
        if !m.file_type().is_dir() {
            continue;
        }
        let s = n.to_string_lossy();
        if s == "node_modules" || s == ".git" {
            continue;
        }
        if s.starts_with("DerivedData") {
            if is_xcode_derived(&p) {
                derived.push(p);
            } else {
                other.push(p);
            }
        } else if s.ends_with(".app") {
            apps.push(p);
        } else {
            find_xcode(&p, apps, derived, other);
        }
    }
}

/// Point the repo's worktree links at the new location before `git worktree
/// repair` runs. Left to itself, repair guesses differently across git versions:
/// git 2.39 re-points the ORIGINAL's worktree at a copy (copy / cross-filesystem
/// move), and every version claims worktrees outside the folder for a copy.
/// Only absolute links that name the old location are changed; anything else
/// (e.g. relative links from worktree.useRelativePaths) is left to git.
fn fix_worktree_links(r: &Run, new_p: &Path) -> std::io::Result<()> {
    let Ok(rd) = fs::read_dir(new_p.join(".git/worktrees")) else {
        return Ok(());
    };
    let mut admins: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    admins.sort();
    for admin in admins {
        let gd = admin.join("gitdir");
        if !is_plain_file(&gd) {
            continue;
        }
        let raw = fs::read_to_string(&gd)?;
        let wt_git = raw.trim_end_matches('\n');
        if !wt_git.starts_with('/') {
            continue;
        }
        let moved = encode::rw(wt_git, &r.old, &r.new);
        if r.mode == Mode::Copy && moved == wt_git {
            // a worktree outside the folder stays with the original repo only;
            // the copy must not register (and so take over) it
            fs::remove_dir_all(&admin)?;
            say(&format!(
                "  copy: dropped the registration of {} (outside the folder; stays with the original)",
                dirname(wt_git)
            ));
            continue;
        }
        if moved != wt_git {
            atomic_write(&gd, format!("{moved}\n").as_bytes())?;
        }
        // the worktree's .git file must point back at this admin dir
        let wt_file = Path::new(&moved);
        if !is_plain_file(wt_file) {
            continue;
        }
        let content = fs::read_to_string(wt_file)?;
        let Some(target) = content
            .trim_end_matches('\n')
            .strip_prefix("gitdir: ")
            .filter(|t| t.starts_with('/'))
        else {
            continue;
        };
        let want = lossy(&admin);
        if target != want && encode::rw(target, &r.old, &r.new) == want {
            atomic_write(wt_file, format!("gitdir: {want}\n").as_bytes())?;
        }
    }
    Ok(())
}

fn herdr_running() -> bool {
    match std::env::var("CLAUDE_MV_HERDR_RUNNING").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => procs::herdr_running(&procs::all()),
    }
}

fn main() {
    let env = Env::load();
    let args = parse_args(&env);
    signals::install();
    set_json_mode(args.json);
    let mut r = Run {
        env,
        apply: args.apply,
        symlink: args.symlink,
        mode: args.mode,
        json: args.json,
        cur_step: "checks".into(),
        phase: Phase::Checks,
        old: String::new(),
        new: String::new(),
        into: String::new(),
        crossfs: false,
        backup: None,
        rbdir: None,
        cx: None,
        plan: None,
        busy: Vec::new(),
        wt: Vec::new(),
        is_git: false,
        apps: Vec::new(),
        derived: Vec::new(),
        derived_other: Vec::new(),
        recs: Vec::new(),
        rollback: None,
    };
    run(&mut r, args.paths, args.yes);
}

/// Resolve and check old/new (stage 1, before anything is scanned).
fn resolve_paths(r: &mut Run, paths: &[String], yes: bool) {
    if r.mode == Mode::Already {
        let new_in = strip_slashes(paths.last().expect("new"));
        if is_symlink(Path::new(&new_in)) {
            r.die(&format!("new is a symlink; pass the real folder: {new_in}"));
        }
        if !Path::new(&new_in).is_dir() {
            r.die(&format!("--already-moved: new folder must exist: {new_in}"));
        }
        r.new = realpath(&new_in).unwrap_or_else(|| r.die(&format!("realpath failed: {new_in}")));
        if paths.len() == 2 {
            let old_in = strip_slashes(&paths[0]);
            if lexists(Path::new(&old_in)) {
                r.die(&format!("--already-moved: old path still exists: {old_in}"));
            }
            let op = dirname(&old_in);
            if Path::new(&op).is_dir() {
                let rp = realpath(&op).unwrap_or_else(|| r.die(&format!("realpath failed: {op}")));
                r.old = format!("{}/{}", rp, basename(&old_in)).replace("//", "/");
            } else {
                r.old = abspath(&old_in);
            }
        } else {
            let ch = r.env.claude_home.clone();
            let cands =
                plan::detect_old(&ch, &r.env.claude_json, &ch.join("history.jsonl"), &r.new);
            match cands.len() {
                1 => {
                    r.old = cands[0].clone();
                    say(&format!(
                        "Detected old location from Claude's records: {}",
                        r.old
                    ));
                }
                0 => {
                    let b = basename(&r.new);
                    eprint_line(&format!(
                        "No recorded Claude state for a missing folder named '{b}'."
                    ));
                    let m = format!("no recorded state found for a missing folder named {b}");
                    r.finish(E_NOOP, "nothing-to-do", &m);
                }
                _ => {
                    let mut s = String::from("Several recorded locations could be the old folder:");
                    for c in &cands {
                        s.push_str(&format!("\n  {c}"));
                    }
                    eprint_line(&s);
                    let m =
                        format!("ambiguous old location; pass it explicitly: {PROG} --already-moved <old> {}", r.new);
                    r.fail(E_ERR, "refused", &m);
                }
            }
        }
        if r.old == r.new {
            r.die("old and new are the same");
        }
        if encode::under(&r.new, &r.old) || encode::under(&r.old, &r.new) {
            r.die("old and new are inside each other");
        }
        return;
    }

    let old_in = strip_slashes(&paths[0]);
    let new_typed = paths[1].clone();
    let mut new_in = strip_slashes(&new_typed);
    if old_in.is_empty() || new_in.is_empty() || old_in == "/" {
        r.die("paths must not be empty or /");
    }
    let op = Path::new(&old_in);
    if !lexists(op) {
        r.die(&format!("old folder does not exist: {old_in}"));
    }
    if is_symlink(op) {
        r.die(&format!(
            "old folder is a symlink; pass the real folder: {old_in}"
        ));
    }
    if !op.is_dir() {
        r.die(&format!("old is not a directory: {old_in}"));
    }
    r.old = realpath(&old_in).unwrap_or_else(|| r.die(&format!("realpath failed: {old_in}")));

    // Destination, GNU mv style: existing dir => move INTO it.
    let mut ask = false;
    let np = PathBuf::from(&new_in);
    if is_symlink(&np) {
        let t = fs::read_link(&np).map(|t| lossy(&t)).unwrap_or_default();
        r.die(&format!(
            "new is a symlink ({new_in} -> {t}); refusing to keep it simple. Pass the real path."
        ));
    } else if np.is_dir() {
        r.into = realpath(&new_in).unwrap_or_else(|| r.die(&format!("realpath failed: {new_in}")));
        if !new_typed.ends_with('/') && !yes {
            ask = true;
        }
        new_in = format!("{}/{}", r.into.trim_end_matches('/'), basename(&r.old));
    } else if lexists(&np) {
        r.die(&format!(
            "new already exists and is not a directory: {new_in}"
        ));
    }

    // All checks below apply to the FINAL path.
    if lexists(Path::new(&new_in)) {
        r.die(&format!("final path already exists: {new_in}"));
    }
    let npi = dirname(&new_in);
    if !Path::new(&npi).is_dir() {
        r.die(&format!("parent of new does not exist: {npi}"));
    }
    let new_parent = realpath(&npi).unwrap_or_else(|| r.die(&format!("realpath failed: {npi}")));
    let nb = basename(&new_in);
    if nb == "." || nb == ".." {
        r.die(&format!("bad new name: {new_in}"));
    }
    r.new = format!("{}/{}", new_parent.trim_end_matches('/'), nb);
    if r.old == "/" {
        r.die("refusing to move /");
    }
    if r.new == r.old {
        r.die("old and new are the same");
    }
    if encode::under(&r.new, &r.old) {
        r.die("new is inside old");
    }

    if ask {
        let bo = basename(&r.old);
        let no_tty = format!(
            "{} already exists, so {} would be moved INTO it, and there is no terminal to confirm. \
             Use a trailing slash ({}/) or -y.",
            r.into, bo, new_typed
        );
        let Ok(tty) = fs::File::open("/dev/tty") else {
            r.die(&no_tty)
        };
        let _ = std::io::stdout().flush();
        {
            let mut e = std::io::stderr().lock();
            let _ = write!(
                e,
                "WARNING: {} already exists, so {} will be moved INTO it:\n  {}  ->  {}\n\
                 If you meant to move into it, add a trailing slash ({}/) to skip this question.\n\
                 Did you really mean it? [y/N] ",
                r.into, bo, r.old, r.new, new_typed
            );
            let _ = e.flush();
        }
        if !ask_tty(r, tty) {
            eprint_line("Cancelled. Nothing was changed.");
            r.finish(E_CANCEL, "cancelled", "cancelled by user");
        }
    }
    if r.mode == Mode::Move {
        let force = std::env::var("CLAUDE_MV_FORCE_CROSSFS").as_deref() == Ok("1");
        use std::os::unix::fs::MetadataExt;
        let same = match (fs::metadata(&r.old), fs::metadata(&new_parent)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev(),
            _ => false,
        };
        r.crossfs = force || !same;
    }
}

fn run(r: &mut Run, paths: Vec<String>, yes: bool) -> ! {
    // ============================================================ 1. checks
    if r.apply {
        r.stage("1/8", "checks");
    } else {
        r.stage("dry run:", "checks");
    }
    resolve_paths(r, &paths, yes);
    let (o, n) = (r.old.clone(), r.new.clone());
    if bad_chars(&o) {
        r.die(&format!(
            "paths containing newline, '\"' or '\\' are not supported: {o}"
        ));
    }
    if bad_chars(&n) {
        r.die(&format!(
            "paths containing newline, '\"' or '\\' are not supported: {n}"
        ));
    }

    let (root, mlabel) = match r.mode {
        Mode::Move => (r.old.clone(), "MOVE"),
        Mode::Copy => (r.old.clone(), "COPY"),
        Mode::Already => (r.new.clone(), "ALREADY MOVED (Claude state only)"),
    };
    let (b, rs) = if human_is_tty() {
        ("\x1b[1m", "\x1b[0m")
    } else {
        ("", "")
    };
    let run_s = if r.apply {
        "APPLY"
    } else {
        "DRY RUN (nothing will be changed; use --apply)"
    };
    say(&format!(
        "{PROG} {} — {} — {}\n  old:   {}\n  final: {}{}{}",
        version(),
        mlabel,
        run_s,
        r.old,
        b,
        r.new,
        rs
    ));
    if !r.into.is_empty() {
        say(&format!("         (moved INTO existing {})", r.into));
    }
    if r.crossfs {
        say("         (different filesystem: copy, verify, then delete the original)");
    }
    say(&format!(
        "  CLAUDE_HOME={}\n  CLAUDE_JSON={}\n  HERDR_HOME={}",
        lossy(&r.env.claude_home),
        lossy(&r.env.claude_json),
        lossy(&r.env.herdr_home)
    ));

    // ---- running Claude sessions inside the folder
    hdr("Running Claude processes");
    r.busy = r.scan_busy();
    for bz in &r.busy {
        say(&bz.line);
    }
    let is_busy = !r.busy.is_empty();
    if is_busy {
        if r.apply {
            r.fail(E_BUSY, "busy", "quit the Claude session(s) above first");
        }
        say("  WARNING: --apply will refuse until the Claude session(s) above are closed.");
        say("  Showing the full plan anyway.");
    } else {
        say("  none inside the folder");
    }
    r.check_signal();

    // ---- git worktrees
    let mut wt_rels = Vec::new();
    let top = git_out(&[os("-C"), os(&root), os("rev-parse"), os("--show-toplevel")]);
    if top.as_deref().map(|t| t.trim_end_matches('\n')) == Some(root.as_str()) {
        r.is_git = true;
        let list = git_out(&[
            os("-C"),
            os(&root),
            os("worktree"),
            os("list"),
            os("--porcelain"),
        ])
        .unwrap_or_default();
        let new_slash = format!("{}/", r.new);
        for line in list.lines() {
            let Some(p) = line.strip_prefix("worktree ") else {
                continue;
            };
            if p == root {
                continue;
            }
            let mut p = p.to_string();
            if p.starts_with(&format!("{}/", r.old)) {
                p = encode::rw(&p, &r.old, &r.new);
            }
            // in copy mode only worktrees inside the folder belong to the copy
            let inside_new = p.starts_with(&new_slash);
            if r.mode == Mode::Copy && !inside_new {
                continue;
            }
            if inside_new {
                wt_rels.push(p[new_slash.len()..].to_string());
            }
            r.wt.push(p);
        }
    }

    // ---- Herdr
    let herdr_session = r.env.herdr_home.join("session.json");
    let mut herdr_action = "none".to_string();
    if r.mode != Mode::Copy && herdr_session.is_file() {
        let raw = fs::read(&herdr_session).unwrap_or_default();
        if memchr::memmem::find(&raw, r.old.as_bytes()).is_some() {
            herdr_action = if herdr_running() { "report" } else { "rewrite" }.into();
        }
    }

    // ---- Xcode
    let mut derived_p = Vec::new();
    let mut derived_other = Vec::new();
    find_xcode(
        Path::new(&root),
        &mut r.apps,
        &mut derived_p,
        &mut derived_other,
    );
    if !cfg!(target_os = "macos") {
        // DerivedData is an Xcode (macOS) thing: never delete or report it elsewhere
        derived_p.clear();
        derived_other.clear();
    }
    let old_slash = format!("{}/", r.old);
    let at_new = |p: &PathBuf| {
        let q = lossy(p);
        if q.starts_with(&old_slash) {
            encode::rw(&q, &r.old, &r.new)
        } else {
            q
        }
    };
    r.derived = derived_p.iter().map(at_new).collect();
    r.derived_other = derived_other.iter().map(at_new).collect();

    // ---- the plan (Claude state + preflight)
    hdr("Claude state");
    let ch = r.env.claude_home.clone();
    r.cx = Some(Ctx {
        mode: r.mode,
        old: r.old.clone(),
        new: r.new.clone(),
        root: root.clone(),
        hist: ch.join("history.jsonl"),
        ch,
        cj: r.env.claude_json.clone(),
        herdr: herdr_session.clone(),
        backups: r.env.backups.clone(),
        wt_count: r.wt.len(),
        wt_rels,
        herdr_action: herdr_action.clone(),
    });
    let p = plan::make_plan(r.cx());
    plan::print_plan(r.cx(), &p);
    let has_errors = !p.errors.is_empty();
    let nothing = p.nothing_to_do;
    let preflight_bad = !p.preflight.is_empty();
    r.plan = Some(p);
    r.check_signal();
    if has_errors {
        r.fail(E_ERR, "refused", "plan failed; nothing changed");
    }
    if r.mode == Mode::Already && nothing {
        say("");
        say(&format!(
            "Nothing to do: no Claude state, worktree or Herdr entry refers to {}.",
            r.old
        ));
        r.finish(E_NOOP, "nothing-to-do", "no state refers to old path");
    }

    if herdr_action == "report" {
        hdr(&format!("Herdr ({})", lossy(&herdr_session)));
        say("  The Herdr server is running, so session.json will NOT be changed (it would");
        say("  overwrite it). Panes listed above keep pointing at the old folder.");
    }

    let show_apps = r.mode == Mode::Move && cfg!(target_os = "macos");
    if show_apps {
        hdr("Xcode");
        say(&format!(
            "  .app bundles to unregister from LaunchServices: {}",
            r.apps.len()
        ));
        for a in &r.apps {
            say(&format!("    {}", lossy(a)));
        }
    }
    if !show_apps && !(r.derived.is_empty() && r.derived_other.is_empty()) {
        hdr("Xcode");
    }
    if !r.derived.is_empty() {
        say(&format!(
            "  DerivedData dirs to delete after success: {}",
            r.derived.len()
        ));
        for d in &r.derived {
            say(&format!("    {d}"));
        }
    }
    if !r.derived_other.is_empty() {
        say(&format!(
            "  DerivedData* dirs that are not Xcode DerivedData, left alone: {}",
            r.derived_other.len()
        ));
        for d in &r.derived_other {
            say(&format!("    {d}"));
        }
    }

    hdr("Git");
    if r.is_git {
        say(&format!(
            "  git repo; linked worktrees to repair: {}",
            r.wt.len()
        ));
        for p in &r.wt {
            say(&format!("    {p}"));
        }
    } else {
        say("  not a git repo root");
    }

    hdr("Folder");
    match r.mode {
        Mode::Move => {
            if r.crossfs {
                say(&format!(
                    "  copy {} -> {}, then delete {} after verification",
                    r.old, r.new, r.old
                ));
            } else {
                say(&format!("  mv {} {}", r.old, r.new));
            }
            if r.symlink {
                say(&format!("  ln -s {} {}", r.new, r.old));
            }
        }
        Mode::Copy => say(&format!(
            "  copy {} -> {} (original untouched)",
            r.old, r.new
        )),
        Mode::Already => say("  (already moved by hand; not touched)"),
    }

    if preflight_bad {
        if r.apply {
            r.fail(
                E_ERR,
                "refused",
                "preflight failed: fix the permissions listed above",
            );
        }
        say("\nWARNING: --apply will refuse until the permission problems above are fixed.");
    }

    if !r.apply {
        if is_busy {
            say(
                "\nWARNING: Claude session(s) are open inside the folder (listed at the top); \
                 --apply will refuse until they are closed.",
            );
        }
        say("\nDry run complete. Nothing was changed. Re-run with --apply to do it.");
        r.finish(E_OK, "dry-run", "");
    }

    r.point("before_backup", "failed before backup");

    // ============================================================ 2. backup
    r.stage("2/8", "backup");
    hdr("Backup");
    let backups = r.env.backups.clone();
    if let Err(e) = fs::create_dir_all(&backups) {
        r.die(&format!("cannot create {}: {}", lossy(&backups), e));
    }
    let backup = backup::backup_name(&backups, &stamp(), &basename(&r.old), &|p: &Path| {
        lexists(p)
    });
    let rbdir = backup::rollback_dir(&backup);
    let list = r.backup_list();
    if list.is_empty() {
        say("  nothing to back up");
    } else {
        if let Err(e) = backup::write(&backup, &list) {
            r.die(&format!("backup failed; nothing changed ({e})"));
        }
        if let Err(e) = backup::check(&backup) {
            r.die(&format!("backup unreadable; nothing changed ({e})"));
        }
        say(&format!("  {}", lossy(&backup)));
        r.backup = Some(backup.clone());
    }
    let mut jr = match Journal::open(&rbdir) {
        Ok(j) => j,
        Err(e) => r.die(&format!(
            "cannot create rollback dir {}: {}",
            lossy(&rbdir),
            e
        )),
    };
    r.rbdir = Some(rbdir.clone());
    r.phase = Phase::Armed;
    r.point("after_backup", "failed after backup");

    // ============================================================ 3. xcode
    r.stage("3/8", "xcode");
    #[cfg(target_os = "macos")]
    if r.mode == Mode::Move && !r.apps.is_empty() {
        hdr("Xcode");
        let ls = std::env::var_os("CLAUDE_MV_LSREGISTER")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_LSREGISTER));
        if ls.is_file() && access(&ls, libc::X_OK) {
            for a in &r.apps {
                let st = Command::new(&ls)
                    .arg("-u")
                    .arg(a)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                if st.map(|s| s.success()).unwrap_or(false) {
                    say(&format!("  unregistered {}", lossy(a)));
                } else {
                    say(&format!(
                        "  {} was not registered (nothing to do)",
                        lossy(a)
                    ));
                }
            }
        }
    }

    // ============================================================ 4. folder
    r.stage("4/8", "moving folder");
    r.point("before_move", "failed before moving the folder");
    // A session may have started since the first check: look again right
    // before the folder moves. Nothing but the backup exists so far.
    let busy2 = r.scan_busy();
    if !busy2.is_empty() {
        hdr("Running Claude processes");
        for bz in &busy2 {
            say(&bz.line);
        }
        r.busy = busy2;
        r.phase = Phase::Done;
        drop(jr);
        if journal::rollback(&rbdir).ok() {
            let _ = fs::remove_dir_all(&rbdir);
        }
        r.fail(
            E_BUSY,
            "busy",
            "a Claude session started inside the folder meanwhile; quit it first (nothing was changed)",
        );
    }
    hdr("Folder");
    let (old_p, new_p) = (PathBuf::from(&r.old), PathBuf::from(&r.new));
    let res: Result<(), Stop> = (|| {
        match r.mode {
            Mode::Move => {
                if r.crossfs {
                    jr.created(&new_p)?;
                    apply::copy_tree(&old_p, &new_p)?;
                    say(&format!(
                        "  copied {} -> {} (original is deleted after verification)",
                        r.old, r.new
                    ));
                } else {
                    jr.rename(&old_p, &new_p)?;
                    fs::rename(&old_p, &new_p)
                        .map_err(|e| Stop::Fail(format!("mv failed: {e}")))?;
                    say(&format!("  moved {} -> {}", r.old, r.new));
                    if r.symlink {
                        jr.created(&old_p)?;
                        std::os::unix::fs::symlink(&new_p, &old_p)
                            .map_err(|e| Stop::Fail(format!("symlink failed: {e}")))?;
                        say(&format!("  symlink {} -> {}", r.old, r.new));
                    }
                }
            }
            Mode::Copy => {
                jr.created(&new_p)?;
                apply::copy_tree(&old_p, &new_p)?;
                say(&format!("  copied {} -> {}", r.old, r.new));
            }
            Mode::Already => say(&format!("  (already at {})", r.new)),
        }
        Ok(())
    })();
    if let Err(s) = res {
        r.stop(s, "moving the folder failed");
    }
    r.point("after_move", "failed after moving the folder");

    // ============================================================ 5. claude state
    r.stage("5/8", "claude state");
    hdr("Claude state");
    let res = {
        let (cx, p) = (r.cx.as_ref().expect("ctx"), r.plan.as_ref().expect("plan"));
        apply::apply_state(cx, p, &mut jr, &mut r.recs)
    };
    if let Err(s) = res {
        r.stop(s, "updating Claude state failed");
    }

    // ============================================================ 6. git
    r.stage("6/8", "git");
    if !r.wt.is_empty() {
        hdr("git worktree repair");
        let mut snaps = vec![new_p.join(".git/config")];
        if let Ok(rd) = fs::read_dir(new_p.join(".git/worktrees")) {
            let mut v: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path().join("gitdir"))
                .filter(|g| g.is_file())
                .collect();
            v.sort();
            snaps.extend(v);
        }
        snaps.extend(r.wt.iter().map(|p| PathBuf::from(p).join(".git")));
        for s in &snaps {
            if is_plain_file(s) {
                if let Err(e) = jr.snap(s, false) {
                    r.stop(Stop::Fail(e.to_string()), "snapshot of git files failed");
                }
            }
        }
        if let Err(e) = fix_worktree_links(r, &new_p) {
            r.stop(
                Stop::Fail(e.to_string()),
                "updating git worktree links failed",
            );
        }
        let ok = Command::new("git")
            .arg("-C")
            .arg(&new_p)
            .args(["worktree", "repair"])
            .args(&r.wt)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            r.die("git worktree repair failed");
        }
    } else if r.is_git && r.mode == Mode::Copy {
        // only worktrees outside the folder: drop their registration in the copy
        if let Err(e) = fix_worktree_links(r, &new_p) {
            r.stop(
                Stop::Fail(e.to_string()),
                "updating git worktree links failed",
            );
        }
    }
    r.point("after_git", "failed after git");

    // ============================================================ 7. herdr
    r.stage("7/8", "herdr");
    let hres: Result<(), Stop> = match herdr_action.as_str() {
        "rewrite" => {
            hdr("Herdr");
            let running = herdr_running();
            if running {
                say("  Herdr started meanwhile; NOT rewritten:");
            }
            apply::herdr_step(r.cx.as_ref().expect("ctx"), !running, &mut jr, &mut r.recs)
        }
        "report" => {
            hdr("Herdr");
            say("  Herdr is running; session.json NOT changed. These entries still point at the old folder:");
            apply::herdr_step(r.cx.as_ref().expect("ctx"), false, &mut jr, &mut r.recs)
        }
        _ => Ok(()),
    };
    if let Err(s) = hres {
        r.stop(s, "Herdr session.json update failed");
    }
    r.point("after_herdr", "failed after Herdr");

    // ============================================================ 8. verify
    r.stage("8/8", "verify");
    hdr("Verify");
    let bad = verify::verify(r.cx(), r.plan.as_ref().expect("plan"), &r.recs);
    let hook = checkpoint("verify");
    for b in &bad {
        say(&format!("  FAIL: {b}"));
    }
    if bad.is_empty() {
        say("  OK");
    } else {
        say(&format!("  {} problem(s)", bad.len()));
    }
    if !r.recs.is_empty() {
        if bad.is_empty() {
            let nb = r.recs.iter().filter(|x| x.check_lines).count();
            say(&format!(
                "  integrity: {nb} rewritten file(s), line counts unchanged"
            ));
        } else {
            say("  integrity: see above");
        }
    }
    if let Err(s) = hook {
        r.stop(s, "verification failed");
    }
    if !bad.is_empty() {
        r.die("verification failed");
    }
    r.check_signal();

    // ---- commit point: from here on nothing is rolled back
    r.phase = Phase::Done;
    drop(jr);
    let _ = fs::remove_dir_all(&rbdir);

    if r.mode == Mode::Move && r.crossfs {
        hdr("Removing original (different filesystem)");
        match fs::remove_dir_all(&old_p) {
            Ok(()) => say(&format!("  deleted {}", r.old)),
            Err(e) => warn(&format!(
                "could not fully delete {}; remove it by hand ({e})",
                r.old
            )),
        }
        if r.symlink {
            match std::os::unix::fs::symlink(&new_p, &old_p) {
                Ok(()) => say(&format!("  symlink {} -> {}", r.old, r.new)),
                Err(e) => warn(&format!("symlink failed: {e}")),
            }
        }
    }
    if !r.derived.is_empty() {
        hdr("Xcode DerivedData");
        for d in &r.derived {
            if !cfg!(target_os = "macos") || !Path::new(d).is_dir() {
                continue;
            }
            if !is_xcode_derived(Path::new(d)) {
                say(&format!(
                    "  {d}: no longer looks like Xcode DerivedData; left alone"
                ));
                continue;
            }
            match fs::remove_dir_all(d) {
                Ok(()) => say(&format!("  deleted {d}")),
                Err(e) => warn(&format!("could not delete {d}: {e}")),
            }
        }
    }
    if r.is_git {
        hdr("git status --short");
        let st = Command::new("git")
            .arg("-C")
            .arg(&new_p)
            .args(["status", "--short"])
            .output()
            .map(|o| {
                let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
                s.push_str(&String::from_utf8_lossy(&o.stderr));
                s
            })
            .unwrap_or_default();
        let lines: Vec<&str> = st.lines().filter(|l| !l.is_empty()).collect();
        if lines.is_empty() {
            say("  (clean)");
        } else {
            for l in lines.iter().take(20) {
                say(l);
            }
            if lines.len() > 20 {
                say(&format!("  ... {} entries total", lines.len()));
            }
        }
    }

    hdr("Next steps");
    say(&format!(
        "  cd {} && claude\n  /resume   (your sessions should be listed)\n  check memory: /memory",
        sh_quote(&r.new)
    ));
    r.print_undo();

    say("\nDone.");
    r.finish(E_OK, "ok", "")
}
