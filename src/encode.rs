//! Claude Code's project-dir naming (verified on Claude Code 2.1.341):
//! every non-alphanumeric char -> '-'; if longer than 200 chars, keep the first
//! 200 and append '-' + base36(abs(java-style 32-bit string hash of the path)).
//!
//! Claude Code is JavaScript, so "char" means a UTF-16 code unit: a character
//! outside the Basic Multilingual Plane (e.g. an emoji) becomes "--".

pub const MAXLEN: usize = 200;

/// Every UTF-16 code unit that is not [A-Za-z0-9] becomes '-'.
pub fn enc(p: &str) -> String {
    let mut s = String::with_capacity(p.len());
    for u in p.encode_utf16() {
        if u < 128 && (u as u8).is_ascii_alphanumeric() {
            s.push(u as u8 as char);
        } else {
            s.push('-');
        }
    }
    s
}

/// Java `String.hashCode()` over UTF-16 code units.
pub fn jhash(p: &str) -> i32 {
    let mut h: i32 = 0;
    for u in p.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(u as i32);
    }
    h
}

pub fn b36(mut x: u64) -> String {
    const D: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(D[(x % 36) as usize]);
        x /= 36;
        if x == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).expect("ascii")
}

/// The folder name under ~/.claude/projects for a recorded cwd.
pub fn projname(p: &str) -> String {
    let e = enc(p);
    if e.len() <= MAXLEN {
        e
    } else {
        // `enc` output is pure ASCII, so byte slicing is char slicing.
        format!("{}-{}", &e[..MAXLEN], b36((jhash(p) as i64).unsigned_abs()))
    }
}

/// `p == old || p.starts_with(old + "/")`
pub fn under(p: &str, old: &str) -> bool {
    p == old || (p.len() > old.len() && p.starts_with(old) && p.as_bytes()[old.len()] == b'/')
}

/// Rewrite a path under `old` to the same place under `new`.
pub fn rw(p: &str, old: &str, new: &str) -> String {
    if under(p, old) {
        format!("{}{}", new, &p[old.len()..])
    } else {
        p.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_paths() {
        assert_eq!(
            projname("/Users/irakli/code/_quick"),
            "-Users-irakli-code--quick"
        );
        assert_eq!(projname("/tmp/a b@c+d.e"), "-tmp-a-b-c-d-e");
        assert_eq!(enc("/x/é"), "-x--");
        assert_eq!(enc("/x/😀"), "-x---"); // surrogate pair = two code units
    }

    #[test]
    fn long_path_vector_from_claude_code() {
        // Same vector as tests/run.sh t_encoding_rule (observed on Claude Code 2.1.341).
        let p = format!(
            "/private/tmp/claude-501/s/081536728274/scratchpad/probe/a b@c+d/{}/{}/{}",
            "x".repeat(60),
            "y".repeat(60),
            "z".repeat(40)
        );
        let got = projname(&p);
        assert_eq!(got.len(), 207);
        assert!(got.ends_with("-zzzzzzzzzzzzzz-2xd9iw"), "{got}");
    }

    #[test]
    fn exactly_200_is_not_hashed() {
        let p = format!("/{}", "a".repeat(199));
        assert_eq!(projname(&p).len(), 200);
        let p = format!("/{}", "a".repeat(200));
        assert!(projname(&p).len() > 201);
    }

    #[test]
    fn hash_and_base36() {
        assert_eq!(jhash(""), 0);
        assert_eq!(jhash("a"), 97);
        assert_eq!(jhash("hello"), 99162322);
        assert_eq!(b36(0), "0");
        assert_eq!(b36(35), "z");
        assert_eq!(b36(36), "10");
        // abs(i32::MIN) must not overflow
        assert_eq!(b36((i32::MIN as i64).unsigned_abs()), "zik0zk");
    }

    #[test]
    fn under_and_rw() {
        assert!(under("/a/b", "/a/b"));
        assert!(under("/a/b/c", "/a/b"));
        assert!(!under("/a/bc", "/a/b"));
        assert!(!under("/a", "/a/b"));
        assert_eq!(rw("/a/b/c", "/a/b", "/x"), "/x/c");
        assert_eq!(rw("/a/bc", "/a/b", "/x"), "/a/bc");
    }
}
