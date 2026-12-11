//! Test hooks: injected failure or pause at a named point. Compiled only with
//! the `test-hooks` cargo feature; release builds contain none of this.

#[cfg(feature = "test-hooks")]
mod imp {
    use std::path::Path;
    use std::time::Duration;

    /// Err if CLAUDE_MV_FAIL_AT names this point. Pauses if CLAUDE_MV_PAUSE_AT
    /// does: creates CLAUDE_MV_PAUSE_FILE, then waits up to 30 s, until a signal
    /// arrives or the pause file is deleted.
    pub fn point(name: &str) -> Result<(), String> {
        if std::env::var("CLAUDE_MV_FAIL_AT").as_deref() == Ok(name) {
            return Err(format!("injected failure at {name}"));
        }
        if std::env::var("CLAUDE_MV_PAUSE_AT").as_deref() == Ok(name) {
            let pf = std::env::var("CLAUDE_MV_PAUSE_FILE")
                .ok()
                .filter(|s| !s.is_empty());
            if let Some(f) = &pf {
                let _ = std::fs::write(f, b"");
            }
            for _ in 0..600 {
                if crate::signals::pending().is_some() {
                    break;
                }
                if let Some(f) = &pf {
                    if !Path::new(f).exists() {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Ok(())
    }

    pub fn fail_rollback() -> bool {
        std::env::var("CLAUDE_MV_FAIL_ROLLBACK").as_deref() == Ok("1")
    }
}

#[cfg(not(feature = "test-hooks"))]
mod imp {
    #[inline(always)]
    pub fn point(_name: &str) -> Result<(), String> {
        Ok(())
    }

    #[inline(always)]
    pub fn fail_rollback() -> bool {
        false
    }
}

pub use imp::{fail_rollback, point};
