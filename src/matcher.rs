//! Find the old path at a clean boundary: not preceded by a path-name char
//! [A-Za-z0-9_.-]; followed by / " ' \ whitespace ) ] } , ; : ` < > | & ? # or
//! the end of data. Never followed by a char that continues a name (letters,
//! digits, . - _ + @ ~ ...), so /x/old2, /x/old-x and /x/old.bak are never
//! touched. Works on raw bytes.

use memchr::memmem;

pub struct Matcher {
    needle: Vec<u8>,
    finder: memmem::Finder<'static>,
}

fn name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-'
}

fn after_ok(b: u8) -> bool {
    matches!(
        b,
        b'/' | b'"'
            | b'\''
            | b'\\'
            | b' '
            | b'\t'
            | b'\n'
            | b'\r'
            | 0x0b
            | 0x0c
            | b')'
            | b']'
            | b'}'
            | b','
            | b';'
            | b':'
            | b'`'
            | b'<'
            | b'>'
            | b'|'
            | b'&'
            | b'?'
            | b'#'
    )
}

impl Matcher {
    pub fn new(needle: &[u8]) -> Self {
        assert!(!needle.is_empty(), "empty needle");
        Matcher {
            needle: needle.to_vec(),
            finder: memmem::Finder::new(needle).into_owned(),
        }
    }

    /// Start offsets of all non-overlapping clean-boundary matches.
    pub fn find_all(&self, hay: &[u8]) -> Vec<usize> {
        let n = self.needle.len();
        let mut out = Vec::new();
        let mut pos = 0;
        while pos + n <= hay.len() {
            let Some(i) = self.finder.find(&hay[pos..]) else {
                break;
            };
            let at = pos + i;
            let before_ok = at == 0 || !name_char(hay[at - 1]);
            let end = at + n;
            let ok_after = end == hay.len() || after_ok(hay[end]);
            if before_ok && ok_after {
                out.push(at);
                pos = end;
            } else {
                pos = at + 1;
            }
        }
        out
    }

    pub fn count(&self, hay: &[u8]) -> usize {
        self.find_all(hay).len()
    }

    pub fn is_match(&self, hay: &[u8]) -> bool {
        // cheap enough: stop at the first hit
        let n = self.needle.len();
        let mut pos = 0;
        while pos + n <= hay.len() {
            let Some(i) = self.finder.find(&hay[pos..]) else {
                return false;
            };
            let at = pos + i;
            let end = at + n;
            if (at == 0 || !name_char(hay[at - 1])) && (end == hay.len() || after_ok(hay[end])) {
                return true;
            }
            pos = at + 1;
        }
        false
    }

    /// Replace every match with `rep`; returns (new data, count).
    pub fn replace(&self, hay: &[u8], rep: &[u8]) -> (Vec<u8>, usize) {
        let hits = self.find_all(hay);
        if hits.is_empty() {
            return (hay.to_vec(), 0);
        }
        let n = self.needle.len();
        let mut out = Vec::with_capacity(hay.len() + hits.len() * rep.len());
        let mut last = 0;
        for &h in &hits {
            out.extend_from_slice(&hay[last..h]);
            out.extend_from_slice(rep);
            last = h + n;
        }
        out.extend_from_slice(&hay[last..]);
        (out, hits.len())
    }

    pub fn replace_str(&self, s: &str, rep: &str) -> (String, usize) {
        let (b, n) = self.replace(s.as_bytes(), rep.as_bytes());
        // Needle and replacement are whole UTF-8 strings and boundaries are
        // ASCII, so the result is valid UTF-8.
        (
            String::from_utf8(b)
                .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
            n,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "/r/code/my proj.v1";

    fn m() -> Matcher {
        Matcher::new(OLD.as_bytes())
    }

    #[test]
    fn rewritten_slots() {
        for (pre, post) in [
            ("A:", " "),
            ("B:", "/x"),
            ("C:\\\"", "\\\""),
            ("D:'", "'"),
            ("E:", "\\\\n"),
            ("K:`", "`"),
            ("L:(", ")"),
            ("M:", ","),
            ("N:", ":12"),
            ("O:[", "]"),
            ("", "\t"),
            ("", "\n"),
            ("", "}"),
            ("", ";"),
            ("", "<"),
            ("", ">"),
            ("", "|"),
            ("", "&"),
            ("", "?"),
            ("", "#"),
            ("J:", ""),
        ] {
            let s = format!("{pre}{OLD}{post}");
            assert_eq!(m().count(s.as_bytes()), 1, "{s:?}");
        }
    }

    #[test]
    fn untouched_slots() {
        for s in [
            format!("G:{OLD}2"),
            format!("H:/pre{OLD}"),
            format!("I:{OLD}-x"),
            format!("R:{OLD}.bak"),
            format!("S:{OLD}_x"),
            format!("T:{OLD}+y"),
            format!("{OLD}@x"),
            format!("{OLD}~"),
            format!("a{OLD}"),
            format!("_{OLD}/"),
            format!(".{OLD}/"),
            format!("-{OLD}/"),
        ] {
            assert_eq!(m().count(s.as_bytes()), 0, "{s:?}");
        }
    }

    #[test]
    fn retries_after_failed_candidate() {
        // first candidate fails (followed by '2'), second one is clean
        let s = format!("{OLD}2 {OLD}/");
        assert_eq!(m().find_all(s.as_bytes()), vec![OLD.len() + 2]);
        // overlapping candidate where the first occurrence is a bad prefix
        let mm = Matcher::new(b"/a/a");
        assert_eq!(mm.find_all(b"x/a/a/a"), Vec::<usize>::new()); // pos1 preceded by x, pos3 by a
        assert_eq!(mm.find_all(b" /a/a/a"), vec![1]);
    }

    #[test]
    fn replace_counts_and_output() {
        let s = format!("[{OLD}] {OLD}2 ({OLD}/x)");
        let (out, n) = m().replace(s.as_bytes(), b"/new");
        assert_eq!(n, 2);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("[/new] {OLD}2 (/new/x)")
        );
        assert!(m().is_match(s.as_bytes()));
        assert!(!m().is_match(format!("{OLD}2").as_bytes()));
    }
}
