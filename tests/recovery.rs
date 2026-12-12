// The binary crate has no public library. Include its modules so we can
// exercise rollback retries directly and create an archive collision on demand.
#![allow(dead_code)]

#[path = "../src/backup.rs"]
mod backup;
#[path = "../src/journal.rs"]
mod journal;
#[path = "../src/util.rs"]
mod util;

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "claude-mv-recovery-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory: {error}"),
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn failed_snapshot_can_be_restored_on_retry_after_move() {
    let fixture = Fixture::new();
    let original = fixture.0.join("original");
    let moved = fixture.0.join("moved");
    let rollback_dir = fixture.0.join("rollback");
    let mut journal = journal::Journal::open(&rollback_dir).unwrap();
    fs::create_dir(&original).unwrap();
    fs::write(original.join("state"), b"original state").unwrap();
    journal.rename(&original, &moved).unwrap();
    fs::rename(&original, &moved).unwrap();

    let state = moved.join("state");
    journal.snap(&state, false).unwrap();
    fs::remove_file(&state).unwrap();
    // A directory in the way fails restoration even when running as root.
    fs::create_dir(&state).unwrap();
    drop(journal);

    let result = journal::rollback(&rollback_dir);
    assert!(!result.ok(), "rollback unexpectedly succeeded");
    assert!(state.is_dir(), "rollback moved the snapshot's parent");
    assert!(!original.exists());
    fs::remove_dir(&state).unwrap();

    let result = journal::rollback(&rollback_dir);
    assert!(result.ok(), "{:?}", result.failed);
    assert_eq!(fs::read(original.join("state")).unwrap(), b"original state");
    assert!(!moved.exists());
}

#[test]
fn corrupt_journal_reports_failure() {
    let fixture = Fixture::new();
    let journal_file = fixture.0.join("journal.jsonl");
    let mut journal = journal::Journal::open(&fixture.0).unwrap();
    let created = fixture.0.join("created");
    journal.created(&created).unwrap();
    fs::create_dir_all(&created).unwrap();
    let contents = created.join("state");
    fs::write(&contents, b"created by transaction").unwrap();
    drop(journal);

    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(journal_file)
        .unwrap();
    file.write_all(b"{\"op\":\"snap\"\n").unwrap();
    drop(file);

    let result = journal::rollback(&fixture.0);
    assert!(!result.ok(), "rollback accepted a truncated journal entry");
    assert_eq!(fs::read(contents).unwrap(), b"created by transaction");
}

#[test]
fn unreadable_journal_reports_failure() {
    let fixture = Fixture::new();
    // A directory cannot be read as a file, even by root.
    fs::create_dir(fixture.0.join("journal.jsonl")).unwrap();
    let result = journal::rollback(&fixture.0);
    assert!(!result.ok(), "rollback accepted an unreadable journal");
}

#[test]
fn rollback_preserves_unrelated_atomic_write_temporary_file() {
    let fixture = Fixture::new();
    let target = fixture.0.join("state");
    let unrelated = fixture.0.join(".claude-mv.12345.1.tmp");
    let mut journal = journal::Journal::open(&fixture.0.join("rollback")).unwrap();
    fs::write(&target, b"original").unwrap();
    journal.snap(&target, false).unwrap();
    fs::write(&target, b"modified").unwrap();
    fs::write(&unrelated, b"another writer's data").unwrap();
    drop(journal);

    let result = journal::rollback(&fixture.0.join("rollback"));
    assert!(result.ok(), "{:?}", result.failed);
    assert_eq!(fs::read(target).unwrap(), b"original");
    assert_eq!(fs::read(unrelated).unwrap(), b"another writer's data");
}

#[test]
fn archive_creation_preserves_file_claimed_after_name_selection() {
    let fixture = Fixture::new();
    let input = fixture.0.join("state");
    fs::write(&input, b"state to back up").unwrap();
    let archive = backup::backup_name(&fixture.0, "stamp", "project", &util::lexists);
    fs::write(&archive, b"another writer's archive").unwrap();

    let result = backup::write(&archive, &[input]);
    assert_eq!(fs::read(&archive).unwrap(), b"another writer's archive");
    assert_eq!(result.unwrap_err().kind(), ErrorKind::AlreadyExists);
}
