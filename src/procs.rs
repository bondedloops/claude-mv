//! Process inspection without lsof: Linux reads /proc, macOS uses libproc
//! (proc_listallpids / proc_pidinfo / proc_pidpath) and sysctl KERN_PROCARGS2.

use crate::encode::under;
use crate::util::lossy;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Proc {
    pub pid: i32,
    /// Process names: comm and the executable's basename (when readable).
    pub names: Vec<String>,
    /// Command line, if readable.
    pub argv: Option<Vec<String>>,
}

#[cfg(target_os = "linux")]
mod os {
    use super::*;

    pub fn pids() -> Vec<i32> {
        let Ok(rd) = fs::read_dir("/proc") else {
            return Vec::new();
        };
        let mut v: Vec<i32> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().to_str().and_then(|s| s.parse().ok()))
            .collect();
        v.sort_unstable();
        v
    }

    pub fn names(pid: i32) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(c) = fs::read_to_string(format!("/proc/{pid}/comm")) {
            let c = c.trim_end_matches('\n').to_string();
            if !c.is_empty() {
                out.push(c);
            }
        }
        if let Ok(e) = fs::read_link(format!("/proc/{pid}/exe")) {
            let s = lossy(&e);
            let s = s.trim_end_matches(" (deleted)");
            if let Some(b) = Path::new(s).file_name() {
                out.push(b.to_string_lossy().into_owned());
            }
        }
        out
    }

    pub fn argv(pid: i32) -> Option<Vec<String>> {
        let b = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        if b.is_empty() {
            return None;
        }
        Some(
            b.split(|&c| c == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect(),
        )
    }

    pub fn cwd(pid: i32) -> Result<PathBuf, String> {
        fs::read_link(format!("/proc/{pid}/cwd")).map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;
    use std::ffi::c_void;

    pub fn pids() -> Vec<i32> {
        unsafe {
            let n = libc::proc_listallpids(std::ptr::null_mut(), 0);
            if n <= 0 {
                return Vec::new();
            }
            let cap = n as usize + 256;
            let mut buf = vec![0i32; cap];
            let got = libc::proc_listallpids(
                buf.as_mut_ptr() as *mut c_void,
                (cap * std::mem::size_of::<i32>()) as libc::c_int,
            );
            if got <= 0 {
                return Vec::new();
            }
            buf.truncate(got as usize);
            buf.retain(|&p| p > 0);
            buf.sort_unstable();
            buf
        }
    }

    pub fn names(pid: i32) -> Vec<String> {
        let mut out = Vec::new();
        let mut buf = vec![0u8; 4 * libc::MAXPATHLEN as usize];
        let n =
            unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) };
        if n > 0 {
            let p = String::from_utf8_lossy(&buf[..n as usize]).into_owned();
            if let Some(b) = Path::new(&p).file_name() {
                out.push(b.to_string_lossy().into_owned());
            }
        }
        let mut nb = vec![0u8; 256];
        let n = unsafe { libc::proc_name(pid, nb.as_mut_ptr() as *mut c_void, nb.len() as u32) };
        if n > 0 {
            out.push(String::from_utf8_lossy(&nb[..n as usize]).into_owned());
        }
        out
    }

    pub fn argv(pid: i32) -> Option<Vec<String>> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut size: libc::size_t = 0;
        unsafe {
            if libc::sysctl(
                mib.as_mut_ptr(),
                3,
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            ) != 0
                || size == 0
            {
                return None;
            }
            let mut buf = vec![0u8; size];
            if libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buf.as_mut_ptr() as *mut c_void,
                &mut size,
                std::ptr::null_mut(),
                0,
            ) != 0
            {
                return None;
            }
            buf.truncate(size);
            if buf.len() < 4 {
                return None;
            }
            let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]).max(0) as usize;
            let mut i = 4;
            // exec path
            while i < buf.len() && buf[i] != 0 {
                i += 1;
            }
            while i < buf.len() && buf[i] == 0 {
                i += 1;
            }
            let mut out = Vec::new();
            while out.len() < argc && i < buf.len() {
                let s = i;
                while i < buf.len() && buf[i] != 0 {
                    i += 1;
                }
                out.push(String::from_utf8_lossy(&buf[s..i]).into_owned());
                i += 1;
            }
            Some(out)
        }
    }

    pub fn cwd(pid: i32) -> Result<PathBuf, String> {
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        let n = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                &mut info as *mut _ as *mut c_void,
                size,
            )
        };
        if n != size {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let raw = &info.pvi_cdir.vip_path;
        // vip_path is char[MAXPATHLEN], declared by libc as [[c_char; 32]; 32]
        let bytes: Vec<u8> = raw
            .iter()
            .flatten()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        if bytes.is_empty() {
            return Err("empty cwd".into());
        }
        Ok(PathBuf::from(String::from_utf8_lossy(&bytes).into_owned()))
    }
}

pub fn all() -> Vec<Proc> {
    let me = std::process::id() as i32;
    os::pids()
        .into_iter()
        .filter(|&p| p != me)
        .map(|pid| Proc {
            pid,
            names: os::names(pid),
            argv: None,
        })
        .collect()
}

pub fn argv(pid: i32) -> Option<Vec<String>> {
    os::argv(pid)
}

pub fn cwd(pid: i32) -> Result<PathBuf, String> {
    os::cwd(pid)
}

fn base(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// Is this a Claude Code process? Named `claude`, or `node` running Claude Code.
/// Returns a short kind label.
pub fn claude_kind(p: &mut Proc) -> Option<&'static str> {
    if p.names.iter().any(|n| base(n) == "claude") {
        return Some("claude");
    }
    let nodeish = p.names.iter().any(|n| base(n) == "node");
    if p.argv.is_none() {
        p.argv = argv(p.pid);
    }
    let argv = p.argv.as_deref().unwrap_or(&[]);
    if argv.first().is_some_and(|a| base(a) == "claude") {
        return Some("claude");
    }
    let node_argv0 = argv.first().is_some_and(|a| base(a) == "node");
    if (nodeish || node_argv0) && argv.iter().skip(1).any(|a| is_claude_code_arg(a)) {
        return Some("node");
    }
    None
}

pub fn is_claude_code_arg(a: &str) -> bool {
    a.contains("@anthropic-ai/claude-code") || a.contains("/claude-code/") || base(a) == "claude"
}

/// Is any Herdr server/client running?
pub fn herdr_running(procs: &[Proc]) -> bool {
    procs.iter().any(|p| {
        p.names
            .iter()
            .any(|n| base(n).to_lowercase().starts_with("herdr"))
    })
}

fn valid_pid(pid: &Value) -> Option<libc::pid_t> {
    let pid = pid.as_i64()?;
    (pid > 0 && pid <= i32::MAX as i64).then_some(pid as libc::pid_t)
}

/// State of the process named by a `sessions/*.json` record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecState {
    /// The pid is running and is a Claude process (same rule as the process scan).
    Live,
    /// The pid exists but its name/command line cannot be read (other user,
    /// EPERM, zombie): counted as live to be safe.
    LiveUnverified,
    /// No such process.
    Dead,
    /// The pid is running but is not Claude (the pid was reused): the record is stale.
    NotClaude,
}

impl RecState {
    pub fn live(self) -> bool {
        matches!(self, RecState::Live | RecState::LiveUnverified)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            RecState::Live => "live",
            RecState::LiveUnverified => "live-unverified",
            RecState::Dead => "dead",
            RecState::NotClaude => "not-claude",
        }
    }
}

/// Is the process of a session record a running Claude session?
pub fn session_state(pid: &Value) -> RecState {
    let Some(pid) = valid_pid(pid) else {
        return RecState::Dead;
    };
    if unsafe { libc::kill(pid, 0) } != 0 {
        return if std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) {
            RecState::LiveUnverified
        } else {
            RecState::Dead
        };
    }
    let mut p = Proc {
        pid,
        names: os::names(pid),
        argv: None,
    };
    if claude_kind(&mut p).is_some() {
        return RecState::Live;
    }
    // The name alone cannot rule Claude out (a versioned install runs as e.g.
    // `2.1.341`, only argv[0] says `claude`), so without argv we cannot tell.
    if p.argv.as_ref().is_none_or(|a| a.is_empty()) {
        return RecState::LiveUnverified;
    }
    RecState::NotClaude
}

/// Shorthand: the record's session counts as running.
pub fn session_live(pid: &Value) -> bool {
    session_state(pid).live()
}

pub struct Busy {
    pub pid: String,
    pub cwd: String,
    pub source: String,
    pub line: String,
}

/// Running Claude sessions whose cwd is under one of `roots`.
/// Returns (busy, warnings).
pub fn scan_busy(roots: &[&str], claude_home: &Path) -> (Vec<Busy>, Vec<String>) {
    let mut busy = Vec::new();
    let mut warns = Vec::new();
    let inside = |c: &str| roots.iter().any(|r| under(c, r));
    let mut seen = std::collections::BTreeSet::new();
    for mut p in all() {
        let Some(kind) = claude_kind(&mut p) else {
            continue;
        };
        match cwd(p.pid) {
            Ok(c) => {
                let c = lossy(&c);
                if inside(&c) {
                    let what = if kind == "node" {
                        "claude (node)"
                    } else {
                        "claude"
                    };
                    busy.push(Busy {
                        pid: p.pid.to_string(),
                        cwd: c.clone(),
                        source: "process".into(),
                        line: format!("  BUSY: {what} pid {} has cwd {}", p.pid, c),
                    });
                    seen.insert(p.pid as i64);
                }
            }
            Err(e) => warns.push(format!(
                "cannot determine the working directory of Claude process pid {} ({}); \
                 make sure it is not running inside the folder",
                p.pid, e
            )),
        }
    }
    // session records whose process is alive
    let sdir = claude_home.join("sessions");
    let mut files: Vec<PathBuf> = fs::read_dir(&sdir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    for f in files {
        let Some(d) = fs::read(&f)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            continue;
        };
        let Some(c) = d.get("cwd").and_then(|c| c.as_str()) else {
            continue;
        };
        let pid = d.get("pid").cloned().unwrap_or(Value::Null);
        if !inside(c) {
            continue;
        }
        let state = session_state(&pid);
        if !state.live() {
            continue;
        }
        let pidn = pid.as_i64().unwrap_or(0);
        if seen.contains(&pidn) {
            continue;
        }
        let fname = f
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        busy.push(Busy {
            pid: pidn.to_string(),
            cwd: c.to_string(),
            source: format!("session-record:{}", lossy(&f)),
            line: if state == RecState::Live {
                format!(
                    "  BUSY: claude pid {pidn} has cwd {c} (live session record sessions/{fname})"
                )
            } else {
                format!(
                    "  BUSY: claude pid {pidn} has cwd {c} (live session record sessions/{fname}; \
                     pid {pidn} is running but cannot be inspected; if it is not Claude, \
                     delete the stale record)"
                )
            },
        });
    }
    (busy, warns)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_node_claude() {
        let mut p = Proc {
            pid: 1,
            names: vec!["node".into()],
            argv: Some(vec![
                "node".into(),
                "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js".into(),
            ]),
        };
        assert_eq!(claude_kind(&mut p), Some("node"));
        let mut p = Proc {
            pid: 1,
            names: vec!["node".into()],
            argv: Some(vec!["node".into(), "/home/u/.local/bin/claude".into()]),
        };
        assert_eq!(claude_kind(&mut p), Some("node"));
        let mut p = Proc {
            pid: 1,
            names: vec!["node".into()],
            argv: Some(vec!["node".into(), "server.js".into()]),
        };
        assert_eq!(claude_kind(&mut p), None);
        let mut p = Proc {
            pid: 1,
            names: vec!["claude".into()],
            argv: Some(vec![]),
        };
        assert_eq!(claude_kind(&mut p), Some("claude"));
        let mut p = Proc {
            pid: 1,
            names: vec!["bash".into()],
            argv: Some(vec!["bash".into(), "claude".into()]),
        };
        assert_eq!(claude_kind(&mut p), None);
    }

    #[test]
    fn own_process_is_visible() {
        let me = std::process::id() as i32;
        assert!(os::pids().contains(&me));
        let c = cwd(me).expect("own cwd");
        assert_eq!(
            fs::canonicalize(c).unwrap(),
            fs::canonicalize(std::env::current_dir().unwrap()).unwrap()
        );
        assert!(argv(me).is_some_and(|a| !a.is_empty()));
        // the test binary is not Claude: a record naming it is stale
        assert_eq!(session_state(&Value::from(me)), RecState::NotClaude);
        assert_eq!(session_state(&Value::Null), RecState::Dead);
        assert_eq!(session_state(&Value::from(-5)), RecState::Dead);
    }
}
