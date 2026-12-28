//! Files with events.

mod support;

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use support::scratch::Scratch;
use tetra::store::log::{Level, Log};

#[test]
fn a_log_begins_with_what_it_is_and_only_the_user_can_read_it() {
    let scratch = Scratch::new("log");
    let path = scratch.path().join("events.jsonl");
    let started = SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_000_123);
    let mut log = Log::create(&path, Level::default(), Some(started)).expect("create");
    log.write(&json!({ "text": "two\nlines" })).expect("write");
    log.flush().expect("flush");
    drop(log);
    let mode = std::fs::metadata(&path).expect("file").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let text = std::fs::read_to_string(&path).expect("text");
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("JSON"))
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["schema"], 1);
    assert_eq!(lines[0]["level"], "activity");
    assert_eq!(lines[0]["started_unix_ms"], 1_700_000_000_123_u64);
    assert_eq!(lines[1]["text"], "two\nlines");
    // What is there stays there.
    assert!(Log::create(&path, Level::Activity, None).is_err());
    assert_eq!(std::fs::read_to_string(&path).expect("text"), text);
}
