//! Log capture (docs/agent-control.md): `capture start|read|stop` serves the game's log lines
//! with sequence numbers, and `wait-for log` waits for one. The game writes `logs/latest.log`
//! (`sunrise_level::logging`, `[HH:MM:SS] [thread/LEVEL]: message`, another crate's message
//! prefixed `[target] `); the mod reads it from the offset where the capture started, on its own
//! thread, only while a capture or a `wait-for log` runs. Nothing runs when both are off.
use crate::protocol::Handled;
use mod_api::ClientHost;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

/// The `help` lines of this family.
pub const HELP: &[&str] = &[
    "capture start [--logs] [--mod ID] [--level L]  capture the game's log lines from now (ERROR..TRACE)",
    "capture read [--since SEQ]                     the captured lines after SEQ, oldest first",
    "capture stop                                   stop capturing",
];

/// Lines kept for `capture read` and `wait-for log`.
pub const KEPT: usize = 2048;

/// One captured log line.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub seq: u64,
    pub level: String,
    /// The log target: a mod's is its id; the game's own lines are `sunrise`.
    pub target: String,
    pub text: String,
}

/// Which lines a capture or a `wait-for log` takes: from a target (or its submodules) and at
/// least this severe.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub module: Option<String>,
    pub level: Option<log::Level>,
}

impl Filter {
    pub fn matches(&self, line: &Line) -> bool {
        let target_ok = self.module.as_deref().is_none_or(|m| {
            line.target == m
                || line
                    .target
                    .strip_prefix(m)
                    .is_some_and(|rest| rest.starts_with("::"))
        });
        let level_ok = self.level.is_none_or(|max| {
            line.level
                .parse::<log::Level>()
                .is_ok_and(|level| level <= max)
        });
        target_ok && level_ok
    }

    /// `--mod ID` and `--level L` out of `words`; the other words are returned.
    pub fn parse<'a>(words: &[&'a str]) -> Result<(Self, Vec<&'a str>), String> {
        let mut filter = Self::default();
        let mut rest = Vec::new();
        let mut it = words.iter();
        while let Some(word) = it.next() {
            match *word {
                "--mod" => {
                    filter.module = Some(it.next().ok_or("--mod takes a mod id")?.to_string())
                }
                "--level" => {
                    let level = it
                        .next()
                        .ok_or("--level takes ERROR, WARN, INFO, DEBUG or TRACE")?;
                    filter.level = Some(level.parse().map_err(|_| {
                        format!("--level {level}: ERROR, WARN, INFO, DEBUG or TRACE")
                    })?);
                }
                other => rest.push(other),
            }
        }
        Ok((filter, rest))
    }
}

/// The level and target of a log line; a line without the header (a message's second line)
/// keeps those of the line before.
pub fn parse_line(text: &str, before: Option<(&str, &str)>) -> (String, String) {
    let header = text
        .strip_prefix('[')
        .and_then(|t| t.split_once("] ["))
        .and_then(|(_, t)| t.split_once("]: "));
    let Some((thread_level, message)) = header else {
        let (level, target) = before.unwrap_or(("INFO", "sunrise"));
        return (level.to_owned(), target.to_owned());
    };
    let level = thread_level.rsplit('/').next().unwrap_or("INFO").to_owned();
    let target = message
        .strip_prefix('[')
        .and_then(|m| m.split_once("] "))
        .map(|(t, _)| t)
        .filter(|t| !t.is_empty() && !t.contains(' '))
        .unwrap_or("sunrise")
        .to_owned();
    (level, target)
}

/// Whether `text` matches `pattern`: a glob (`*` any run, `?` one character) anywhere in the
/// line, so a pattern without wildcards is a substring.
pub fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = format!("*{pattern}*").chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

#[derive(Default)]
struct Capture {
    seq: u64,
    lines: VecDeque<Line>,
    /// `capture start`'s filter while it runs.
    explicit: Option<Filter>,
    /// `wait-for log` waits pending.
    waiters: usize,
    /// The reader thread's stop flag.
    stop: Option<Arc<AtomicBool>>,
}

impl Capture {
    fn push(&mut self, text: String) {
        let before = self
            .lines
            .back()
            .map(|l| (l.level.clone(), l.target.clone()));
        let (level, target) = parse_line(
            &text,
            before.as_ref().map(|(l, t)| (l.as_str(), t.as_str())),
        );
        self.seq += 1;
        if self.lines.len() == KEPT {
            self.lines.pop_front();
        }
        self.lines.push_back(Line {
            seq: self.seq,
            level,
            target,
            text,
        });
    }
}

static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Capture) -> R) -> R {
    let mut guard: MutexGuard<'_, Option<Capture>> =
        CAPTURE.lock().unwrap_or_else(|p| p.into_inner());
    f(guard.get_or_insert_with(Capture::default))
}

/// Start the reader at the log's end, if none runs.
fn ensure_reader(host: &dyn ClientHost) {
    let path = host.logs_dir().join("latest.log");
    with(|c| {
        if c.stop.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        c.stop = Some(stop.clone());
        let offset = std::fs::metadata(&path).map_or(0, |m| m.len());
        thread::spawn(move || read_loop(path, offset, &stop));
    });
}

/// Stop the reader once neither a capture nor a wait needs it.
fn maybe_stop(c: &mut Capture) {
    if c.explicit.is_none()
        && c.waiters == 0
        && let Some(stop) = c.stop.take()
    {
        stop.store(true, Ordering::Release);
    }
}

fn read_loop(path: PathBuf, mut offset: u64, stop: &AtomicBool) {
    let mut partial = Vec::new();
    while !stop.load(Ordering::Acquire) {
        if let Ok(mut file) = File::open(&path) {
            let len = file.metadata().map_or(0, |m| m.len());
            if len < offset {
                // Rolled over at midnight: the file starts again.
                offset = 0;
                partial.clear();
            }
            if len > offset && file.seek(SeekFrom::Start(offset)).is_ok() {
                let mut bytes = Vec::new();
                if let Ok(n) = file.take(len - offset).read_to_end(&mut bytes) {
                    offset += n as u64;
                    partial.extend_from_slice(&bytes);
                    let mut lines = Vec::new();
                    while let Some(at) = partial.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = partial.drain(..=at).collect();
                        let text = String::from_utf8_lossy(&line);
                        lines.push(text.trim_end_matches(['\r', '\n']).to_owned());
                    }
                    if !lines.is_empty() {
                        with(|c| lines.into_iter().for_each(|l| c.push(l)));
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// A `wait-for log` starts: the reader runs; the wait counts lines after the returned seq.
pub fn acquire(host: &dyn ClientHost) -> u64 {
    ensure_reader(host);
    with(|c| {
        c.waiters += 1;
        c.seq
    })
}

/// A `wait-for log` ended.
pub fn release() {
    with(|c| {
        c.waiters = c.waiters.saturating_sub(1);
        maybe_stop(c);
    });
}

/// Whether a line after `since` matches `pattern` and `filter`.
pub fn seen(since: u64, pattern: &str, filter: &Filter) -> bool {
    with(|c| {
        c.lines
            .iter()
            .any(|l| l.seq > since && filter.matches(l) && glob(pattern, &l.text))
    })
}

fn line_json(l: &Line) -> Value {
    json!({ "seq": l.seq, "level": l.level, "target": l.target, "text": l.text })
}

/// `capture start|read|stop`; `Handled::No` for any other command.
pub fn command(host: &mut dyn ClientHost, words: &[&str]) -> Result<Handled, String> {
    if words[0] != "capture" {
        return Ok(Handled::No);
    }
    let usage = "capture start [--logs] [--mod ID] [--level L] | read [--since SEQ] | stop";
    let (filter, rest) = Filter::parse(&words[1..])?;
    match rest.as_slice() {
        ["start", flags @ ..] if flags.iter().all(|f| *f == "--logs") => {
            ensure_reader(host);
            let seq = with(|c| {
                c.explicit = Some(filter);
                c.seq
            });
            Ok(Handled::Reply(
                json!({ "ok": true, "since": seq, "log": host.logs_dir().join("latest.log") }),
            ))
        }
        ["read", more @ ..] => {
            let since = match more {
                [] => 0,
                ["--since", n] => n.parse().map_err(|_| "--since takes a number")?,
                _ => return Err(usage.into()),
            };
            Ok(Handled::Reply(with(|c| {
                let take = c.explicit.clone().unwrap_or_default();
                let lines: Vec<Value> = c
                    .lines
                    .iter()
                    .filter(|l| l.seq > since && take.matches(l))
                    .map(line_json)
                    .collect();
                json!({ "lines": lines, "last": c.seq, "running": c.explicit.is_some() })
            })))
        }
        ["stop"] => Ok(Handled::Reply(with(|c| {
            let was = c.explicit.take().is_some();
            maybe_stop(c);
            json!({ "ok": true, "was_running": was, "last": c.seq })
        }))),
        _ => Err(usage.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: &str, target: &str) -> Line {
        Line {
            seq: 1,
            level: level.into(),
            target: target.into(),
            text: String::new(),
        }
    }

    #[test]
    fn filters_by_target_and_level() {
        let (f, rest) = Filter::parse(&["start", "--mod", "ae2", "--level", "warn"]).unwrap();
        assert_eq!(rest, ["start"]);
        assert!(f.matches(&line("WARN", "ae2")));
        assert!(f.matches(&line("ERROR", "ae2::grid")));
        assert!(!f.matches(&line("INFO", "ae2")));
        assert!(!f.matches(&line("ERROR", "ae2x")));
        assert!(!f.matches(&line("ERROR", "sunrise")));
        assert!(Filter::default().matches(&line("TRACE", "x")));
        assert!(Filter::parse(&["--level", "loud"]).is_err());
        assert!(Filter::parse(&["--mod"]).is_err());
    }

    #[test]
    fn reads_level_and_target_from_the_log_pattern() {
        assert_eq!(
            parse_line("[12:04:31] [Render thread/WARN]: [ae2] grid lost", None),
            ("WARN".into(), "ae2".into())
        );
        assert_eq!(
            parse_line("[12:04:31] [Server thread/INFO]: Saving chunks", None),
            ("INFO".into(), "sunrise".into())
        );
        // A message's next line keeps the line before's.
        assert_eq!(
            parse_line("  at frame 3", Some(("ERROR", "ae2"))),
            ("ERROR".into(), "ae2".into())
        );
    }

    #[test]
    fn globs_match_anywhere() {
        assert!(glob("grid lost", "[x] [y/WARN]: [ae2] grid lost now"));
        assert!(glob("grid*now", "grid lost now"));
        assert!(glob("g?id", "a grid"));
        assert!(!glob("grid*then", "grid lost now"));
        assert!(glob("", "anything"));
    }

    #[test]
    fn keeps_the_newest_lines_numbered() {
        let mut c = Capture::default();
        for i in 0..(KEPT + 5) {
            c.push(format!("[t] [main/INFO]: line {i}"));
        }
        assert_eq!(c.lines.len(), KEPT);
        assert_eq!(c.lines.front().unwrap().seq, 6);
    }
}
