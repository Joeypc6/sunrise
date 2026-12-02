//! `sunrise-ctl test FILE... [--offscreen] [--junit OUT]`: run the tests `record-start --test`
//! wrote (docs/agent-control.md). Each file runs in a fresh game started paced on a copy of the
//! world beside it; the run passes only when every step does.
use crate::{GAME_ERROR, Session, USAGE, launch};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

/// What an expectation checks at its JSON pointer.
#[derive(Clone, Debug, PartialEq)]
pub enum Check {
    Eq(Value),
    Exists,
    Absent,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// A line the agent sent.
    Do(String),
    /// A `wait-for` condition.
    Wait(String),
    /// A command's reply holds `check` at `path`.
    Expect {
        cmd: String,
        path: String,
        check: Check,
    },
}

impl Step {
    pub fn kind(&self) -> &'static str {
        match self {
            Step::Do(_) => "do",
            Step::Wait(_) => "wait",
            Step::Expect { .. } => "expect",
        }
    }
    pub fn text(&self) -> String {
        match self {
            Step::Do(line) => line.clone(),
            Step::Wait(c) => format!("wait-for {c}"),
            Step::Expect { cmd, path, check } => match check {
                Check::Eq(v) => format!("{cmd} {path} == {v}"),
                Check::Exists => format!("{cmd} {path} exists"),
                Check::Absent => format!("{cmd} {path} absent"),
            },
        }
    }
}

/// A test file: the header (`format`, `name`, `world`) and the steps.
#[derive(Debug)]
pub struct TestFile {
    pub name: String,
    pub world: String,
    pub steps: Vec<Step>,
}

/// Parse a `.sunrise-test` file (`fallback`: the name when the header has none).
pub fn parse(text: &str, fallback: &str) -> Result<TestFile, String> {
    let mut file = TestFile {
        name: fallback.to_owned(),
        world: format!("{fallback}.world"),
        steps: Vec::new(),
    };
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let at = |e: String| format!("line {}: {e}", n + 1);
        let value: Value = serde_json::from_str(line).map_err(|e| at(e.to_string()))?;
        if let Some(format) = value.get("format") {
            if format != "sunrise-test/1" {
                return Err(at(format!("format {format} is not sunrise-test/1")));
            }
            if let Some(name) = value["name"].as_str() {
                file.name = name.to_owned();
            }
            if let Some(world) = value["world"].as_str() {
                file.world = world.to_owned();
            }
        } else if let Some(line) = value.get("do") {
            let line = line
                .as_str()
                .ok_or_else(|| at("do takes a command line".into()))?;
            file.steps.push(Step::Do(line.to_owned()));
        } else if let Some(c) = value.get("wait") {
            let c = c
                .as_str()
                .ok_or_else(|| at("wait takes a wait-for condition".into()))?;
            file.steps.push(Step::Wait(c.to_owned()));
        } else if let Some(e) = value.get("expect") {
            let cmd = e["cmd"].as_str().unwrap_or("state").to_owned();
            let path = e["path"]
                .as_str()
                .filter(|p| p.is_empty() || p.starts_with('/'))
                .ok_or_else(
                    || at("expect takes a JSON pointer path such as /player/health".into()),
                )?
                .to_owned();
            let check = if let Some(v) = e.get("eq") {
                Check::Eq(v.clone())
            } else if e["exists"] == true {
                Check::Exists
            } else if e["absent"] == true {
                Check::Absent
            } else {
                return Err(at("expect takes eq, exists: true or absent: true".into()));
            };
            file.steps.push(Step::Expect { cmd, path, check });
        } else {
            return Err(at("a step is do, wait or expect".into()));
        }
    }
    Ok(file)
}

/// Whether `reply` meets the expectation; the mismatch otherwise. Values compare exactly.
pub fn check(reply: &Value, path: &str, check: &Check) -> Result<(), String> {
    let found = reply.pointer(path);
    match (check, found) {
        (Check::Eq(want), Some(got)) if got == want => Ok(()),
        (Check::Eq(want), Some(got)) => Err(format!("{path}: expected {want}, got {got}")),
        (Check::Eq(want), None) => Err(format!("{path}: expected {want}, but it is absent")),
        (Check::Exists, Some(_)) | (Check::Absent, None) => Ok(()),
        (Check::Exists, None) => Err(format!("{path}: expected to exist, but it is absent")),
        (Check::Absent, Some(got)) => Err(format!("{path}: expected absent, got {got}")),
    }
}

/// One step's outcome: `ok` is `None` for a step not run after an earlier failure.
#[derive(Clone, Debug)]
pub struct StepResult {
    pub kind: &'static str,
    pub text: String,
    pub ok: Option<bool>,
    pub error: Option<String>,
    pub seconds: f64,
}

/// One file's outcome.
#[derive(Clone, Debug)]
pub struct FileResult {
    pub file: String,
    pub name: String,
    /// A failure before any step ran (the world or the launch).
    pub error: Option<String>,
    pub steps: Vec<StepResult>,
}

impl FileResult {
    pub fn passed(&self) -> bool {
        self.error.is_none() && self.steps.iter().all(|s| s.ok == Some(true))
    }
    pub fn first_failure(&self) -> Option<String> {
        self.error.clone().or_else(|| {
            self.steps.iter().enumerate().find_map(|(i, s)| {
                (s.ok == Some(false)).then(|| {
                    format!(
                        "step {} ({} {}): {}",
                        i + 1,
                        s.kind,
                        s.text,
                        s.error.as_deref().unwrap_or("failed")
                    )
                })
            })
        })
    }
    pub fn to_json(&self) -> Value {
        json!({
            "file": self.file,
            "name": self.name,
            "ok": self.passed(),
            "first_failure": self.first_failure(),
            "steps": self.steps.iter().map(|s| json!({
                "kind": s.kind,
                "step": s.text,
                "result": match s.ok { Some(true) => "pass", Some(false) => "fail", None => "skipped" },
                "error": s.error,
                "seconds": s.seconds,
            })).collect::<Vec<_>>(),
        })
    }
}

fn xml(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            '\'' => "&apos;".to_owned(),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => String::new(),
            c => c.to_string(),
        })
        .collect()
}

/// The JUnit XML report: a suite per file, a case per step.
pub fn junit(results: &[FileResult]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let total: usize = results.iter().map(|r| r.steps.len().max(1)).sum();
    let failed = |r: &FileResult| {
        r.steps.iter().filter(|s| s.ok == Some(false)).count() + usize::from(r.error.is_some())
    };
    let failures: usize = results.iter().map(failed).sum();
    out.push_str(&format!(
        "<testsuites name=\"sunrise-ctl test\" tests=\"{total}\" failures=\"{failures}\">\n"
    ));
    for r in results {
        let skipped = r.steps.iter().filter(|s| s.ok.is_none()).count();
        let time: f64 = r.steps.iter().map(|s| s.seconds).sum();
        out.push_str(&format!(
            "  <testsuite name=\"{}\" file=\"{}\" tests=\"{}\" failures=\"{}\" skipped=\"{skipped}\" time=\"{time:.3}\">\n",
            xml(&r.name),
            xml(&r.file),
            r.steps.len().max(1),
            failed(r),
        ));
        if let Some(error) = &r.error {
            out.push_str(&format!(
                "    <testcase classname=\"{}\" name=\"setup\"><failure message=\"{}\"/></testcase>\n",
                xml(&r.name),
                xml(error)
            ));
        }
        for (i, s) in r.steps.iter().enumerate() {
            let name = xml(&format!("{:03} {} {}", i + 1, s.kind, s.text));
            let head = format!(
                "    <testcase classname=\"{}\" name=\"{name}\" time=\"{:.3}\"",
                xml(&r.name),
                s.seconds
            );
            match s.ok {
                Some(true) => out.push_str(&format!("{head}/>\n")),
                Some(false) => out.push_str(&format!(
                    "{head}><failure message=\"{}\"/></testcase>\n",
                    xml(s.error.as_deref().unwrap_or("failed"))
                )),
                None => out.push_str(&format!("{head}><skipped/></testcase>\n")),
            }
        }
        out.push_str("  </testsuite>\n");
    }
    out.push_str("</testsuites>\n");
    out
}

/// `test FILE... [--offscreen] [--junit OUT]`: the files, the game arguments and the report path.
pub fn parse_args(args: &[String]) -> Result<(Vec<PathBuf>, bool, Option<PathBuf>), String> {
    let (mut files, mut offscreen, mut junit) = (Vec::new(), false, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--offscreen" => offscreen = true,
            "--junit" => junit = Some(PathBuf::from(it.next().ok_or("--junit takes a path")?)),
            other if other.starts_with("--") => return Err(format!("unknown flag {other}")),
            file => files.push(PathBuf::from(file)),
        }
    }
    if files.is_empty() {
        return Err("usage: sunrise-ctl test FILE... [--offscreen] [--junit OUT]".into());
    }
    Ok((files, offscreen, junit))
}

impl Session {
    /// The screen the game shows, if it answers.
    fn screen(&mut self) -> Option<String> {
        let reply = self.game("screen").ok()?;
        reply["screen"].as_str().map(str::to_owned)
    }

    /// One action, paced as `mcp --paced` paces: the pause menu this run opened closes before
    /// it, and opens again after it while the game is playing.
    fn paced(&mut self, line: &str) -> Result<Value, String> {
        if std::mem::take(&mut self.held) && self.screen().as_deref() == Some("paused") {
            let _ = self.game("resume");
        }
        let result = self.game(line).map_err(|f| {
            f.reply["error"]
                .as_str()
                .map_or_else(|| f.reply.to_string(), str::to_owned)
        });
        if self.screen().as_deref() == Some("playing") {
            self.held = self.game("pause").is_ok();
        }
        result
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        match step {
            Step::Do(line) => self.paced(line).map(drop),
            Step::Wait(c) => self.paced(&format!("wait-for {c}")).map(drop),
            Step::Expect {
                cmd,
                path,
                check: c,
            } => {
                let reply = self.game(cmd).map_err(|f| f.reply.to_string())?;
                check(&reply, path, c)
            }
        }
    }

    /// Run one file in its own game; the game is quit and its world copy removed after.
    fn run_file(&mut self, path: &Path, offscreen: bool) -> FileResult {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("test")
            .to_owned();
        let mut result = FileResult {
            file: path.display().to_string(),
            name: stem.clone(),
            error: None,
            steps: Vec::new(),
        };
        let test = match std::fs::read_to_string(path)
            .map_err(|e| format!("{}: {e}", path.display()))
            .and_then(|text| parse(&text, &stem))
        {
            Ok(test) => test,
            Err(e) => {
                result.error = Some(e);
                return result;
            }
        };
        result.name = test.name.clone();
        let world = path.parent().unwrap_or(Path::new(".")).join(&test.world);
        if !world.join("level.dat").is_file() {
            result.error = Some(format!("no recorded world at {}", world.display()));
            return result;
        }
        let folder = format!("sunrise-test-{}-{}", test.name, std::process::id());
        let saves = self.home.join("saves");
        let copy = saves.join(&folder);
        let _ = std::fs::remove_dir_all(&copy);
        if let Err(e) = copy_dir(&world, &copy) {
            result.error = Some(format!("copying {}: {e}", world.display()));
            return result;
        }
        let mut args = vec!["--world".to_owned(), folder];
        if offscreen {
            args.push("--offscreen".to_owned());
        }
        let socket = self.socket.clone();
        self.client = None;
        let started = launch::launch(&socket, &args)
            .map_err(|reply| {
                reply["error"]
                    .as_str()
                    .unwrap_or("launch failed")
                    .to_owned()
            })
            .and_then(|_| {
                self.wait_ready(300.0)
                    .map_err(|f| f.reply.to_string())
                    .map(drop)
            });
        if let Err(e) = started {
            result.error = Some(e);
        } else {
            self.held = false;
            let mut failed_action = false;
            for step in &test.steps {
                if failed_action {
                    result.steps.push(StepResult {
                        kind: step.kind(),
                        text: step.text(),
                        ok: None,
                        error: None,
                        seconds: 0.0,
                    });
                    continue;
                }
                let t = Instant::now();
                let outcome = self.step(step);
                // A failed action or wait leaves the world elsewhere: later steps are skipped.
                // A failed expectation changes nothing, so the run goes on.
                failed_action = outcome.is_err() && !matches!(step, Step::Expect { .. });
                result.steps.push(StepResult {
                    kind: step.kind(),
                    text: step.text(),
                    ok: Some(outcome.is_ok()),
                    error: outcome.err(),
                    seconds: t.elapsed().as_secs_f64(),
                });
            }
        }
        self.stop_game();
        remove_dir_retrying(&copy);
        result
    }

    /// Quit the game and wait for its endpoint to close.
    fn stop_game(&mut self) {
        let _ = self.game("quit");
        self.client = None;
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline && sunrise_control::connect(&self.socket).is_ok() {
            thread::sleep(Duration::from_millis(250));
        }
        // The process lets go of its files a moment after its endpoint.
        thread::sleep(Duration::from_secs(2));
    }

    /// `sunrise-ctl test`: the report and the exit status.
    pub fn run_tests(&mut self, args: &[String]) -> (Value, u8) {
        let (files, offscreen, junit_path) = match parse_args(args) {
            Ok(parsed) => parsed,
            Err(e) => return (json!({ "error": e, "kind": "usage" }), USAGE),
        };
        let results: Vec<FileResult> = files
            .iter()
            .map(|f| {
                let r = self.run_file(f, offscreen);
                eprintln!(
                    "{} {}{}",
                    if r.passed() { "PASS" } else { "FAIL" },
                    r.file,
                    r.first_failure()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default()
                );
                r
            })
            .collect();
        let passed = results.iter().filter(|r| r.passed()).count();
        let mut report = json!({
            "ok": passed == results.len(),
            "passed": passed,
            "failed": results.len() - passed,
            "tests": results.iter().map(FileResult::to_json).collect::<Vec<_>>(),
        });
        if let Some(path) = junit_path {
            match std::fs::write(&path, junit(&results)) {
                Ok(()) => report["junit"] = json!(path),
                Err(e) => report["junit_error"] = json!(format!("{}: {e}", path.display())),
            }
        }
        let status = if passed == results.len() {
            0
        } else {
            GAME_ERROR
        };
        (report, status)
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let dest = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else if kind.is_file() && entry.file_name() != "session.lock" {
            std::fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

fn remove_dir_retrying(dir: &Path) {
    for _ in 0..10 {
        if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"{"format":"sunrise-test/1","name":"smoke","world":"smoke.world","ticks":40}
{"do":"give stone 2","tick":3}
{"wait":"ticks 10","tick":4}

{"expect":{"cmd":"state","path":"/player/health","eq":20.0}}
{"expect":{"cmd":"state","path":"/player/vehicle","absent":true}}
{"expect":{"cmd":"inventory","path":"/counts/minecraft:stone","exists":true}}
"#;

    #[test]
    fn parses_the_test_format() {
        let t = parse(FILE, "fallback").unwrap();
        assert_eq!(
            (t.name.as_str(), t.world.as_str()),
            ("smoke", "smoke.world")
        );
        assert_eq!(
            t.steps,
            [
                Step::Do("give stone 2".into()),
                Step::Wait("ticks 10".into()),
                Step::Expect {
                    cmd: "state".into(),
                    path: "/player/health".into(),
                    check: Check::Eq(json!(20.0))
                },
                Step::Expect {
                    cmd: "state".into(),
                    path: "/player/vehicle".into(),
                    check: Check::Absent
                },
                Step::Expect {
                    cmd: "inventory".into(),
                    path: "/counts/minecraft:stone".into(),
                    check: Check::Exists
                },
            ]
        );
        let bare = parse(r#"{"do":"jump"}"#, "mine").unwrap();
        assert_eq!(
            (bare.name.as_str(), bare.world.as_str()),
            ("mine", "mine.world")
        );
        for bad in [
            r#"{"format":"sunrise-test/9"}"#,
            r#"{"jump":1}"#,
            r#"{"expect":{"path":"player"}}"#,
            r#"{"expect":{"path":"/a"}}"#,
            "not json",
        ] {
            assert!(parse(bad, "x").is_err(), "{bad}");
        }
    }

    #[test]
    fn expectations_compare_exact_json() {
        let state = json!({ "player": { "health": 20.0, "food": 18, "name": "Dev" } });
        assert!(check(&state, "/player/health", &Check::Eq(json!(20.0))).is_ok());
        // Exact: no tolerance, and 20 the integer is not 20.0.
        assert_eq!(
            check(&state, "/player/health", &Check::Eq(json!(19.5))).unwrap_err(),
            "/player/health: expected 19.5, got 20.0"
        );
        assert!(check(&state, "/player/health", &Check::Eq(json!(20))).is_err());
        assert!(
            check(&state, "/player/xp", &Check::Eq(json!(0)))
                .unwrap_err()
                .contains("absent")
        );
        assert!(check(&state, "/player/name", &Check::Exists).is_ok());
        assert!(check(&state, "/player/xp", &Check::Exists).is_err());
        assert!(check(&state, "/player/xp", &Check::Absent).is_ok());
        assert!(check(&state, "/player/food", &Check::Absent).is_err());
        assert!(check(&state, "", &Check::Eq(state.clone())).is_ok());
    }

    fn step(ok: Option<bool>, error: Option<&str>) -> StepResult {
        StepResult {
            kind: "do",
            text: "give <stone> 2".into(),
            ok,
            error: error.map(str::to_owned),
            seconds: 0.5,
        }
    }

    #[test]
    fn junit_has_a_suite_per_file_and_a_case_per_step() {
        let pass = FileResult {
            file: "a.sunrise-test".into(),
            name: "a".into(),
            error: None,
            steps: vec![step(Some(true), None)],
        };
        let fail = FileResult {
            file: "b.sunrise-test".into(),
            name: "b".into(),
            error: None,
            steps: vec![
                step(Some(false), Some("expected \"x\" & y")),
                step(None, None),
            ],
        };
        let broken = FileResult {
            file: "c.sunrise-test".into(),
            name: "c".into(),
            error: Some("no world".into()),
            steps: vec![],
        };
        assert!(pass.passed() && !fail.passed() && !broken.passed());
        assert_eq!(
            fail.first_failure().unwrap(),
            "step 1 (do give <stone> 2): expected \"x\" & y"
        );
        let xml = junit(&[pass, fail, broken]);
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"sunrise-ctl test\" tests=\"4\" failures=\"2\">"));
        assert!(xml.contains("<testsuite name=\"a\" file=\"a.sunrise-test\" tests=\"1\" failures=\"0\" skipped=\"0\" time=\"0.500\">"));
        assert!(xml.contains("name=\"001 do give &lt;stone&gt; 2\" time=\"0.500\"/>"));
        assert!(xml.contains("<failure message=\"expected &quot;x&quot; &amp; y\"/>"));
        assert!(xml.contains("<skipped/>"));
        assert!(xml.contains("name=\"setup\"><failure message=\"no world\"/>"));
        assert_eq!(xml.matches("<testsuite ").count(), 3);
        assert!(xml.ends_with("</testsuites>\n"));
    }

    #[test]
    fn args_take_files_offscreen_and_junit() {
        let args = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let (files, offscreen, junit) = parse_args(&args(
            "a.sunrise-test --offscreen b.sunrise-test --junit out.xml",
        ))
        .unwrap();
        assert_eq!(
            files,
            [
                PathBuf::from("a.sunrise-test"),
                PathBuf::from("b.sunrise-test")
            ]
        );
        assert!(offscreen);
        assert_eq!(junit, Some(PathBuf::from("out.xml")));
        assert!(parse_args(&args("--offscreen")).is_err());
        assert!(parse_args(&args("a --junit")).is_err());
        assert!(parse_args(&args("a --paced")).is_err());
    }
}
