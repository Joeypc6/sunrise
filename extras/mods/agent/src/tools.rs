//! Mod-declared agent tools (#7278): a mod offers its own tools to the player's agent through
//! two client events, and `sunrise-ctl mcp` lists them beside its own as `<modid>.<tool>`.
//!
//! - `mod-tools` posts [`ListAgentTools`] once and keeps what the listeners added until the
//!   endpoint closes or reopens (there is no cheaper signal that the mod set changed).
//! - `mod-tool NAME JSON` posts [`CallAgentTool`] and replies `{"result": ...}`, or an error when
//!   no listener answered (the mod is switched off, or its listener panicked and was switched off)
//!   or the listener answered `Err`.
//!
//! Nothing here runs per tick or per frame: only those two lines post the events. Handlers are
//! synchronous; a tool that needs ticks to finish is a later addition.
use crate::protocol::Handled;
use mod_api::ClientHost;
use serde_json::{Value, json};
use std::fmt;
use std::sync::{Arc, Mutex};

/// Whether `id` follows the mod id rule (`[a-z0-9_]{1,64}`), which tool names follow too.
pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The mod whose listener is running now, when the game's dispatch names it.
fn listening_mod() -> Option<&'static str> {
    mod_api::content::crash::current_native_mod()
}

/// A tool's name: `<modid>.<tool>` on the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolName {
    mod_id: String,
    tool: String,
}

impl ToolName {
    /// Parse `<modid>.<tool>`; both parts follow the mod id rule.
    pub fn parse(name: &str) -> Result<Self, String> {
        let Some((mod_id, tool)) = name.split_once('.') else {
            return Err(format!("tool name {name:?} is not <modid>.<tool>"));
        };
        if !valid_id(mod_id) || !valid_id(tool) {
            return Err(format!(
                "tool name {name:?}: the mod id and the tool are each [a-z0-9_]{{1,64}}"
            ));
        }
        Ok(Self {
            mod_id: mod_id.to_owned(),
            tool: tool.to_owned(),
        })
    }

    /// The mod that offers the tool.
    pub fn mod_id(&self) -> &str {
        &self.mod_id
    }

    /// The tool, without its mod.
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// Whether this is `mod_id`'s tool `tool`: `if event.name().is(MOD_ID, "scan")`.
    pub fn is(&self, mod_id: &str, tool: &str) -> bool {
        self.mod_id == mod_id && self.tool == tool
    }
}

impl fmt::Display for ToolName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.mod_id, self.tool)
    }
}

/// Why a tool did not do what it was asked; the agent sees it as a tool error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolError(String);

impl ToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolError {}

impl From<String> for ToolError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

impl From<&str> for ToolError {
    fn from(message: &str) -> Self {
        Self(message.to_owned())
    }
}

/// One tool a mod offers: `ToolSpec::new(MOD_ID, "scan", "What it does", SCHEMA)`, where
/// `SCHEMA` is the JSON schema of its arguments, an object schema (`{"type":"object",...}`).
#[derive(Clone, Copy, Debug)]
pub struct ToolSpec {
    mod_id: &'static str,
    tool: &'static str,
    description: &'static str,
    schema: &'static str,
}

impl ToolSpec {
    pub const fn new(
        mod_id: &'static str,
        tool: &'static str,
        description: &'static str,
        schema: &'static str,
    ) -> Self {
        Self {
            mod_id,
            tool,
            description,
            schema,
        }
    }
}

/// A tool [`ListAgentTools`] took.
#[derive(Clone, Debug)]
struct Listed {
    name: ToolName,
    description: &'static str,
    schema: Value,
}

/// Posted on the client when the agent asks which tools the mods offer. A mod adds its own:
///
/// ```rust,ignore
/// #[cfg(feature = "sunrise_agent")]
/// #[subscribe]
/// fn agent_tools(&self, _host: &mut dyn ClientHost, event: &mut sunrise_agent::ListAgentTools) {
///     let _ = event.add(sunrise_agent::ToolSpec::new(MOD_ID, "scan", "Scan the area", SCHEMA));
/// }
/// ```
#[derive(mod_api::Event, Debug, Default)]
#[event(id = "sunrise_agent:list_tools", side = client)]
#[non_exhaustive]
pub struct ListAgentTools {
    tools: Vec<Listed>,
    refused: Vec<String>,
}

impl ListAgentTools {
    pub fn new() -> Self {
        Self::default()
    }

    /// Offer a tool. Refused, and logged, when its mod id is not the listening mod's, its
    /// name is not `[a-z0-9_]{1,64}`, another tool has its name, or its schema is not an
    /// object schema.
    pub fn add(&mut self, spec: ToolSpec) -> Result<(), ToolError> {
        let result = self.check(spec, listening_mod());
        match result {
            Ok(listed) => {
                self.tools.push(listed);
                Ok(())
            }
            Err(why) => {
                log::warn!("Sunrise: agent tool refused: {why}");
                self.refused.push(why.message().to_owned());
                Err(why)
            }
        }
    }

    fn check(&self, spec: ToolSpec, listener: Option<&str>) -> Result<Listed, ToolError> {
        let shown = format!("{}.{}", spec.mod_id, spec.tool);
        if let Some(listener) = listener
            && listener != spec.mod_id
        {
            return Err(ToolError::new(format!(
                "{shown}: mod {listener} can only add its own tools"
            )));
        }
        let name = ToolName::parse(&shown).map_err(ToolError::new)?;
        if self.tools.iter().any(|t| t.name == name) {
            return Err(ToolError::new(format!("{shown}: added twice")));
        }
        let schema: Value = serde_json::from_str(spec.schema)
            .map_err(|e| ToolError::new(format!("{shown}: the schema is not JSON ({e})")))?;
        if schema.get("type").and_then(Value::as_str) != Some("object") {
            return Err(ToolError::new(format!(
                "{shown}: the schema is not an object schema ({{\"type\":\"object\",...}})"
            )));
        }
        Ok(Listed {
            name,
            description: spec.description,
            schema,
        })
    }

    /// The names of the tools taken, in the order they were added.
    pub fn names(&self) -> impl Iterator<Item = &ToolName> {
        self.tools.iter().map(|t| &t.name)
    }

    fn has(&self, name: &ToolName) -> bool {
        self.tools.iter().any(|t| &t.name == name)
    }

    /// The `mod-tools` reply: each tool as MCP lists one, and what was refused.
    fn reply(&self) -> Value {
        let tools: Vec<Value> = self
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name.to_string(),
                    "description": t.description,
                    "inputSchema": t.schema,
                })
            })
            .collect();
        json!({ "tools": tools, "refused": self.refused })
    }
}

/// Posted on the client when the agent calls a mod's tool. The mod whose tool it is answers:
///
/// ```rust,ignore
/// #[cfg(feature = "sunrise_agent")]
/// #[subscribe]
/// fn agent_call(&self, host: &mut dyn ClientHost, event: &mut sunrise_agent::CallAgentTool) {
///     if event.name().is(MOD_ID, "scan") {
///         event.answer(Ok(serde_json::json!({ "found": 3 })));
///     }
/// }
/// ```
#[derive(mod_api::Event, Debug)]
#[event(id = "sunrise_agent:call_tool", side = client)]
#[non_exhaustive]
pub struct CallAgentTool {
    name: ToolName,
    args: Value,
    answer: Option<Result<Value, ToolError>>,
}

impl CallAgentTool {
    pub fn new(name: ToolName, args: Value) -> Self {
        Self {
            name,
            args,
            answer: None,
        }
    }

    /// The tool called.
    pub fn name(&self) -> &ToolName {
        &self.name
    }

    /// Its arguments, as the agent sent them (MCP's JSON).
    pub fn args(&self) -> &Value {
        &self.args
    }

    /// Answer the call. The first answer stands; another mod's listener cannot answer.
    pub fn answer(&mut self, answer: Result<Value, ToolError>) {
        self.answer_as(listening_mod(), answer);
    }

    fn answer_as(&mut self, listener: Option<&str>, answer: Result<Value, ToolError>) {
        if listener.is_some_and(|l| l != self.name.mod_id) {
            log::warn!(
                "Sunrise: mod {} answered {}, a tool it does not own; ignored",
                listener.unwrap_or_default(),
                self.name
            );
            return;
        }
        if self.answer.is_none() {
            self.answer = Some(answer);
        }
    }

    /// The answer, if a listener gave one.
    pub fn into_answer(self) -> Option<Result<Value, ToolError>> {
        self.answer
    }
}

/// The tools the listeners added, kept until the endpoint opens or closes.
pub type Cache = Mutex<Option<Arc<ListAgentTools>>>;
static CACHE: Cache = Mutex::new(None);

/// Forget the tools: the next `mod-tools` asks the mods again.
pub fn forget() {
    CACHE.lock().unwrap_or_else(|p| p.into_inner()).take();
}

fn listed(cache: &Cache, post: impl FnOnce(&mut ListAgentTools)) -> Arc<ListAgentTools> {
    let mut slot = cache.lock().unwrap_or_else(|p| p.into_inner());
    slot.get_or_insert_with(|| {
        let mut event = ListAgentTools::new();
        post(&mut event);
        Arc::new(event)
    })
    .clone()
}

/// Answer `mod-tools` or `mod-tool NAME JSON` (the whole line: JSON keeps its spaces).
pub fn run(
    cache: &Cache,
    line: &str,
    post_list: impl FnOnce(&mut ListAgentTools),
    post_call: impl FnOnce(&mut CallAgentTool),
) -> Result<Handled, String> {
    let line = line.trim();
    let (command, rest) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(c, r)| (c, r.trim()));
    match command {
        "mod-tools" if rest.is_empty() => Ok(Handled::Reply(listed(cache, post_list).reply())),
        "mod-tools" => Err("usage: mod-tools".to_owned()),
        "mod-tool" => {
            let (name, args) = rest
                .split_once(char::is_whitespace)
                .map_or((rest, ""), |(n, a)| (n, a.trim()));
            if name.is_empty() {
                return Err("usage: mod-tool NAME [JSON]".to_owned());
            }
            let name = ToolName::parse(name)?;
            let args: Value = if args.is_empty() {
                json!({})
            } else {
                serde_json::from_str(args)
                    .map_err(|e| format!("mod-tool {name}: the arguments are not JSON ({e})"))?
            };
            if !listed(cache, post_list).has(&name) {
                return Err(format!("unknown tool {name}"));
            }
            let mut event = CallAgentTool::new(name.clone(), args);
            post_call(&mut event);
            match event.into_answer() {
                Some(Ok(value)) => Ok(Handled::Reply(json!({ "result": value }))),
                Some(Err(e)) => Err(format!("{name}: {e}")),
                None => Err(format!(
                    "{name}: no answer (mod {} is switched off, or its listener failed)",
                    name.mod_id()
                )),
            }
        }
        _ => Ok(Handled::No),
    }
}

/// The `mod-tools` and `mod-tool` lines, posted to the mods' listeners.
pub fn command(host: &mut dyn ClientHost, line: &str) -> Result<Handled, String> {
    let host = std::cell::RefCell::new(host);
    run(
        &CACHE,
        line,
        |event| {
            host.borrow_mut().post(event);
        },
        |event| {
            host.borrow_mut().post(event);
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = r#"{"type":"object","properties":{"r":{"type":"integer"}}}"#;

    fn spec(mod_id: &'static str, tool: &'static str, schema: &'static str) -> ToolSpec {
        ToolSpec::new(mod_id, tool, "a tool", schema)
    }

    fn reply(handled: Result<Handled, String>) -> Result<Value, String> {
        match handled? {
            Handled::Reply(v) => Ok(v),
            other => panic!("{other:?}"),
        }
    }

    fn list(event: &mut ListAgentTools) {
        event.add(spec("radar", "scan", SCHEMA)).unwrap();
        event.add(spec("radar", "ping", SCHEMA)).unwrap();
    }

    #[test]
    fn names_follow_the_mod_id_rule() {
        let name = ToolName::parse("radar.scan").unwrap();
        assert!(name.is("radar", "scan") && !name.is("radar", "ping"));
        assert_eq!(name.to_string(), "radar.scan");
        for bad in [
            "radar",
            "radar.",
            ".scan",
            "Radar.scan",
            "radar.sc-an",
            "radar.a.b",
        ] {
            assert!(ToolName::parse(bad).is_err(), "{bad}");
        }
        assert!(ToolName::parse(&format!("radar.{}", "a".repeat(65))).is_err());
    }

    #[test]
    fn bad_names_schemas_and_other_mods_are_refused() {
        let mut event = ListAgentTools::new();
        assert!(event.check(spec("radar", "scan", SCHEMA), None).is_ok());
        let refused = |e: &ListAgentTools, s, l| e.check(s, l).unwrap_err().to_string();
        assert!(refused(&event, spec("radar", "Scan", SCHEMA), None).contains("[a-z0-9_]"));
        assert!(refused(&event, spec("radar", "scan", "[]"), None).contains("object schema"));
        assert!(refused(&event, spec("radar", "scan", "{"), None).contains("not JSON"));
        assert!(
            refused(&event, spec("radar", "scan", SCHEMA), Some("thief"))
                .contains("mod thief can only add its own tools")
        );
        assert!(
            event
                .check(spec("radar", "scan", SCHEMA), Some("radar"))
                .is_ok()
        );
        event.add(spec("radar", "scan", SCHEMA)).unwrap();
        assert!(event.add(spec("radar", "scan", SCHEMA)).is_err());
        assert!(
            event
                .add(spec("radar", "x", r#"{"type":"string"}"#))
                .is_err()
        );
        assert_eq!(event.names().count(), 1);
        assert_eq!(event.reply()["refused"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn mod_tools_lists_once_per_endpoint() {
        let cache = Cache::new(None);
        let mut posts = 0;
        for _ in 0..2 {
            let v = reply(run(
                &cache,
                "mod-tools",
                |e| {
                    posts += 1;
                    list(e);
                },
                |_| unreachable!(),
            ))
            .unwrap();
            assert_eq!(v["tools"][0]["name"], "radar.scan");
            assert_eq!(v["tools"][0]["inputSchema"]["type"], "object");
            assert_eq!(v["tools"][1]["name"], "radar.ping");
        }
        assert_eq!(posts, 1);
        assert_eq!(run(&cache, "status", |_| {}, |_| {}).unwrap(), Handled::No);
    }

    #[test]
    fn mod_tool_posts_the_call_with_its_arguments() {
        let cache = Cache::new(None);
        let v = reply(run(
            &cache,
            "mod-tool radar.scan {\"r\":  4, \"s\": \"a  b\"}",
            list,
            |e| {
                assert!(e.name().is("radar", "scan"));
                assert_eq!(e.args()["s"], "a  b");
                let r = e.args()["r"].clone();
                e.answer_as(Some("radar"), Ok(json!({ "radius": r })));
                e.answer_as(Some("radar"), Ok(json!("second")));
            },
        ))
        .unwrap();
        assert_eq!(v, json!({ "result": { "radius": 4 } }));
        // No JSON is an empty object.
        let v = reply(run(&cache, "mod-tool radar.ping", list, |e| {
            assert_eq!(e.args(), &json!({}));
            e.answer(Ok(json!(true)));
        }))
        .unwrap();
        assert_eq!(v["result"], true);
    }

    #[test]
    fn calls_that_fail_are_errors() {
        let cache = Cache::new(None);
        let err =
            |line: &str, call: fn(&mut CallAgentTool)| run(&cache, line, list, call).unwrap_err();
        // No listener answered: switched off, or its listener panicked.
        assert!(err("mod-tool radar.scan {}", |_| {}).contains("no answer"));
        assert!(
            err("mod-tool radar.scan {}", |e| e
                .answer(Err("too far".into())))
            .ends_with("radar.scan: too far")
        );
        // Another mod cannot answer for radar.
        assert!(
            err("mod-tool radar.scan {}", |e| e
                .answer_as(Some("thief"), Ok(json!(1))))
            .contains("no answer")
        );
        assert!(err("mod-tool radar.nope {}", |_| {}).contains("unknown tool radar.nope"));
        assert!(err("mod-tool radar {}", |_| {}).contains("<modid>.<tool>"));
        assert!(err("mod-tool radar.scan {nope", |_| {}).contains("not JSON"));
        assert!(err("mod-tool", |_| {}).contains("usage"));
    }
}
