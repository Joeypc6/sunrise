//! Recordings as tests (docs/agent-control.md): `record-start --test NAME` keeps the agent
//! lines the session sends, and the waits that ended its actions, tick-stamped; `record-stop
//! [--expect PATH...]` adds expectations from the final `state` and writes them, one JSON
//! object a line, to `tests/NAME.sunrise-test` in the game home, beside `tests/NAME.world/`, the
//! world as it was when the recording started (`save-all`, then a copy, as `record.rs` does).
//! `sunrise-ctl test` runs the file against a copy of that world.
//!
//! ```text
//! {"format":"sunrise-test/1","name":"smoke","world":"smoke.world","ticks":120}
//! {"do":"give stone 2","tick":3}
//! {"wait":"ticks 10","tick":4}
//! {"expect":{"cmd":"state","path":"/player/health","eq":20.0}}
//! ```
use crate::protocol::Handled;
use crate::server::{self, Pending, Where};
use mod_api::ClientHost;
use mod_api::control::ControlReply;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Mutex, MutexGuard};
use std::thread;

/// The test file format the header names.
pub const FORMAT: &str = "sunrise-test/1";

/// Lines that are no step: the session's own bookkeeping and reads that change nothing.
const NOT_STEPS: &[&str] = &[
    "hello",
    "help",
    "status",
    "record-start",
    "record-stop",
    "record-status",
    "record-list",
    "record-replay",
    "repro-export",
    "events",
    "input-log",
    "capture",
    "screenshot",
    "screenshot-sequence",
];

struct TestRec {
    name: String,
    file: PathBuf,
    start_tick: u64,
    steps: Vec<Value>,
    /// The world copy under way: its outcome, the reply waiting on it and the reply's value.
    copy: Option<(Receiver<Result<(), String>>, ControlReply, Value)>,
}

static TEST: Mutex<Option<TestRec>> = Mutex::new(None);
/// Whether a test recording runs: the per-line and per-tick paths read only this.
static ON: AtomicBool = AtomicBool::new(false);

fn test() -> MutexGuard<'static, Option<TestRec>> {
    TEST.lock().unwrap_or_else(|p| p.into_inner())
}

/// Whether a test recording runs.
pub fn running() -> bool {
    ON.load(Ordering::Acquire)
}

/// The step a line the agent sent makes, if any: a `wait-for` is a wait (its `--since` left
/// out: a replay's events count anew), any other action a `do`.
pub fn step_for(line: &str, words: &[&str], tick: u64) -> Option<Value> {
    let first = *words.first()?;
    if NOT_STEPS.contains(&first) {
        return None;
    }
    if first == "wait-for" {
        let mut rest = Vec::new();
        let mut it = words[1..].iter();
        while let Some(w) = it.next() {
            if *w == "--since" {
                it.next();
            } else {
                rest.push(*w);
            }
        }
        return Some(json!({ "wait": rest.join(" "), "tick": tick }));
    }
    Some(json!({ "do": line.trim(), "tick": tick }))
}

/// A line the agent sent and the game took (`lib.rs` `answer`).
pub fn note_line(line: &str, words: &[&str]) {
    if !running() {
        return;
    }
    if let Some(rec) = test().as_mut()
        && let Some(step) = step_for(
            line,
            words,
            crate::events::ticks().saturating_sub(rec.start_tick),
        )
    {
        rec.steps.push(step);
    }
}

/// `record-start --test NAME`.
pub fn start(host: &mut dyn ClientHost, name: &str) -> Result<Handled, String> {
    if running() {
        return Err("a test recording is already running; record-stop first".into());
    }
    if crate::record::active() {
        return Err("a repro recording or replay is running; stop it first".into());
    }
    if server::place(host) != Where::Local {
        return Err("a test records a single-player world: open one first".into());
    }
    let world = host
        .client_session()
        .client_server()
        .and_then(|s| s.save_folder.map(str::to_owned));
    let root = world
        .as_deref()
        .and_then(|w| host.world_folder(w))
        .filter(|root| root.join("level.dat").is_file())
        .ok_or("the world's save folder is not on disk yet")?;
    let reply = crate::events::current_reply()?;
    let name = crate::record::slug(name);
    let dir = crate::record::game_home(host).join("tests");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join(format!("{name}.sunrise-test"));
    let world_copy = dir.join(format!("{name}.world"));
    if world_copy.exists() {
        fs::remove_dir_all(&world_copy).map_err(|e| format!("{}: {e}", world_copy.display()))?;
    }
    let start_tick = crate::events::ticks();
    let value = json!({
        "ok": true,
        "test": name,
        "file": file.display().to_string(),
        "world": world_copy.display().to_string(),
        "tick": start_tick,
    });
    let (done_tx, done) = mpsc::channel();
    // Save, then copy the folder off the game thread; the reply waits for the copy.
    server::ask(
        host,
        "world-root",
        Pending::Then(Box::new(move |_, saved| match saved {
            Ok(_) => {
                thread::spawn(move || {
                    let result = crate::record::copy_tree(&root, &world_copy)
                        .map_err(|e| format!("copying the world: {e}"));
                    let _ = done_tx.send(result);
                });
            }
            Err(e) => {
                let _ = done_tx.send(Err(e));
            }
        })),
    )?;
    *test() = Some(TestRec {
        name,
        file,
        start_tick,
        steps: Vec::new(),
        copy: Some((done, reply, value)),
    });
    ON.store(true, Ordering::Release);
    Ok(Handled::Deferred)
}

/// `client_tick_post`: answer `record-start --test` once its world copy is done.
pub fn client_tick_post() {
    if !running() {
        return;
    }
    let mut guard = test();
    let Some(rec) = guard.as_mut() else {
        return;
    };
    let Some((done, ..)) = &rec.copy else {
        return;
    };
    let outcome = match done.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err("the world copy stopped without a result".into()),
    };
    let Some((_, reply, value)) = rec.copy.take() else {
        return;
    };
    match outcome {
        Ok(()) => {
            reply.send(value.to_string());
        }
        Err(e) => {
            *guard = None;
            ON.store(false, Ordering::Release);
            reply.send(crate::protocol::error_line(&e));
        }
    }
}

/// The expect steps for `paths` in a `state` reply: the value there, or `absent`.
pub fn expects(state: &Value, paths: &[&str]) -> Vec<Value> {
    paths
        .iter()
        .map(|path| match state.pointer(path) {
            Some(value) => json!({ "expect": { "cmd": "state", "path": path, "eq": value } }),
            None => json!({ "expect": { "cmd": "state", "path": path, "absent": true } }),
        })
        .collect()
}

/// `record-stop [--expect PATH...]` while a test records.
pub fn stop(host: &mut dyn ClientHost, paths: &[&str]) -> Result<Handled, String> {
    if let Some(bad) = paths.iter().find(|p| !p.starts_with('/')) {
        return Err(format!(
            "--expect {bad}: a JSON pointer into state, such as /player/health"
        ));
    }
    let Some(rec) = test().take() else {
        return Err("no test recording is running".into());
    };
    ON.store(false, Ordering::Release);
    if rec.copy.is_some() {
        return Err("the world copy had not finished; the test was dropped".into());
    }
    let ticks = crate::events::ticks().saturating_sub(rec.start_tick);
    let state = crate::record::read(host, &["state"]);
    let expect = expects(&state, paths);
    let mut text = json!({
        "format": FORMAT,
        "name": rec.name,
        "world": format!("{}.world", rec.name),
        "ticks": ticks,
    })
    .to_string();
    for step in rec.steps.iter().chain(&expect) {
        text.push('\n');
        text.push_str(&step.to_string());
    }
    text.push('\n');
    fs::write(&rec.file, text).map_err(|e| format!("{}: {e}", rec.file.display()))?;
    Ok(Handled::Reply(json!({
        "ok": true,
        "test": rec.name,
        "file": rec.file.display().to_string(),
        "steps": rec.steps.len(),
        "expects": expect.len(),
        "ticks": ticks,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(line: &str) -> Option<Value> {
        step_for(line, &crate::protocol::words(line), 7)
    }

    #[test]
    fn actions_and_waits_are_steps_and_bookkeeping_is_not() {
        assert_eq!(
            step(" give stone 2 ").unwrap(),
            json!({ "do": "give stone 2", "tick": 7 })
        );
        assert_eq!(
            step("wait-for event item --since 42 --timeout 5").unwrap(),
            json!({ "wait": "event item --timeout 5", "tick": 7 })
        );
        for line in [
            "record-stop --expect /a",
            "events --since 3",
            "status",
            "capture read",
        ] {
            assert!(step(line).is_none(), "{line}");
        }
    }

    #[test]
    fn expects_hold_the_value_or_its_absence() {
        let state = json!({ "player": { "health": 20.0, "food": 18 } });
        assert_eq!(
            expects(&state, &["/player/health", "/player/xp"]),
            [
                json!({ "expect": { "cmd": "state", "path": "/player/health", "eq": 20.0 } }),
                json!({ "expect": { "cmd": "state", "path": "/player/xp", "absent": true } }),
            ]
        );
    }
}
