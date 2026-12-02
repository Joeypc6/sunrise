//! What happened in the game, for agents (`events`, `wait-for`; docs/agent-control.md): the
//! state is compared once a client tick, after the game ran, so watching never changes what the
//! game does. Nothing is compared while no agent is connected, no recording runs and no wait is
//! pending: the tick then costs one host read (the mod's own tick count) and two atomic loads.
use crate::protocol::Handled;
use mod_api::control::ControlReply;
use mod_api::{ClientHost, EntityRef, Host};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The `help` lines of this family, as the engine listed them.
pub const HELP: &[&str] = &[
    "events [--since SEQ]           what happened (screen, chat, death, respawn, item, hurt, heal, food, dimension, world), oldest first",
    "wait-for screen NAME|widget ID|loaded|chat TEXT|event KIND [--timeout S] [--since SEQ]  reply once it holds (default 30 s; chat and event count from SEQ, else from now)",
    "wait-for chunk X Z [loaded|rendered]|entity TYPE [near X Y Z R] [count N]|block X Y Z STATE  the client's view",
    "wait-for log PATTERN [--mod ID] [--level L]|mod-event ID|ticks N|all JSON|any JSON  a log line (glob), a mod's emit, ticks, or a JSON list of conditions",
];

/// Events kept for `events`.
pub const KEPT: usize = 256;

/// What the last tick saw.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub screen: String,
    pub world: Option<String>,
    pub dimension: String,
    /// How many chat lines this client received, as the engine's `chat_received`.
    pub chat: u64,
    pub counts: BTreeMap<String, i64>,
    /// The player's health and food level, while there is a player.
    pub vitals: Option<(f32, i64)>,
    pub hit: Option<Hit>,
}

/// The newest damage: a number that changes with each, the damage type, the amount and the
/// kind of what dealt it.
pub type Hit = (i64, String, Option<f32>, Option<String>);

#[derive(Debug, PartialEq)]
pub enum Condition {
    Screen(String),
    Widget(String),
    Loaded,
    Chat(String),
    Event(String),
    /// Chunk (`x`, `z`) is loaded, or (`rendered`) drawn.
    Chunk {
        x: i32,
        z: i32,
        rendered: bool,
    },
    /// At least `count` entities of `kind`, within `near`'s radius of its point when given.
    Entity {
        kind: String,
        near: Option<([f64; 3], f64)>,
        count: usize,
    },
    /// The block at `pos` is `state`: a full state string, or a block id.
    Block {
        pos: [i32; 3],
        state: String,
    },
    /// A captured log line after `since` (set when the wait starts) matching the glob.
    Log {
        pattern: String,
        filter: crate::capture::Filter,
        since: u64,
    },
    /// A mod's `emit` of this kind (event `mod:ID`).
    ModEvent(String),
    /// `n` client ticks after `from` (set when the wait starts).
    Ticks {
        n: u64,
        from: u64,
    },
    All(Vec<Condition>),
    Any(Vec<Condition>),
}

struct Wait {
    condition: Condition,
    /// The `wait-for log` conditions in it: each holds the log reader until the wait ends.
    logs: usize,
    /// The event sequence number when the wait started.
    since: u64,
    started: Instant,
    timeout: Duration,
    reply: ControlReply,
}

#[derive(Default)]
struct Events {
    /// The sequence number of the newest event (the first is 1).
    seq: u64,
    log: VecDeque<Value>,
    last: Option<Snapshot>,
    waits: Vec<Wait>,
    /// The newest damage event the server sent about this player.
    hit: Option<Hit>,
    /// Chat lines received since the last tick, oldest first, and the count of all.
    chat: Vec<String>,
    chat_count: u64,
}

impl Events {
    fn push(&mut self, tick: u64, mut event: Value) {
        self.seq += 1;
        event["seq"] = self.seq.into();
        event["tick"] = tick.into();
        if self.log.len() == KEPT {
            self.log.pop_front();
        }
        self.log.push_back(event);
    }
}

static EVENTS: Mutex<Option<Events>> = Mutex::new(None);
/// Whether a `wait-for` is pending: the tick checks only then.
static WAITING: AtomicBool = AtomicBool::new(false);
/// Whether the tick watches: an agent is connected, a recording runs or a wait is pending.
static WATCHING: AtomicBool = AtomicBool::new(false);
/// The mod's own count of client ticks in a world: `state.ticks`, and the events' `tick`.
static TICKS: AtomicU64 = AtomicU64::new(0);

fn events() -> MutexGuard<'static, Option<Events>> {
    EVENTS.lock().unwrap_or_else(|p| p.into_inner())
}

fn with<R>(f: impl FnOnce(&mut Events) -> R) -> R {
    f(events().get_or_insert_with(Events::default))
}

/// The client ticks counted in a world (`state.ticks`).
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

thread_local! {
    /// The reply channel of the line being answered: a family that answers later keeps it.
    static CURRENT: RefCell<Option<ControlReply>> = const { RefCell::new(None) };
}

/// The dispatcher sets the reply channel of the line it is about to answer (`None` after).
pub fn set_current_reply(reply: Option<ControlReply>) {
    CURRENT.with(|c| *c.borrow_mut() = reply);
}

/// The reply channel of the line being answered, for a command that answers later.
pub fn current_reply() -> Result<ControlReply, String> {
    CURRENT
        .with(|c| c.borrow().clone())
        .ok_or_else(|| "this command answers later and needs the control socket".into())
}

/// An event from outside the tick's comparison (`user-input`, `replay`).
pub fn note(event: Value) {
    let tick = ticks();
    crate::record::note_event(tick, &event);
    with(|e| e.push(tick, event));
}

/// A chat line this client received (the `client_chat_received` hook), while watching.
pub fn note_chat(text: &str) {
    if !WATCHING.load(Ordering::Acquire) {
        return;
    }
    with(|e| {
        e.chat_count += 1;
        e.chat.push(text.to_owned());
    });
}

/// `client_damage_event`: the server's damage event; the local player's names the next
/// `hurt` or `death` event's cause.
pub fn note_damage(
    host: &dyn ClientHost,
    entity: EntityRef,
    damage_type: &str,
    cause: Option<&str>,
) {
    if !WATCHING.load(Ordering::Acquire) || host.local_player().map(|p| p.entity()) != Some(entity)
    {
        return;
    }
    with(|e| {
        let n = e.hit.as_ref().map_or(0, |h| h.0) + 1;
        e.hit = Some((n, damage_type.to_owned(), None, cause.map(str::to_owned)));
    });
}

/// The screen as `state` names it (`dead`, `playing`, `title`, ...).
pub fn screen_label(host: &dyn ClientHost) -> String {
    crate::reads::state::screen_label(host)
}

/// The item counts of the local player's inventory.
fn inventory_counts(host: &dyn ClientHost) -> BTreeMap<String, i64> {
    let mut counts = BTreeMap::new();
    let Some(player) = host.local_player() else {
        return counts;
    };
    let shared: &dyn Host = host;
    player.with_inventory(shared, |view| {
        for (_, stack) in view.iter() {
            if let Some(id) = stack.item().id(shared) {
                *counts.entry(id.to_owned()).or_insert(0) += i64::from(stack.count());
            }
        }
    });
    counts
}

/// What this tick sees.
fn snapshot(host: &dyn ClientHost, chat: u64, hit: Option<Hit>) -> Snapshot {
    let server = host.client_session().client_server();
    let world = server.as_ref().map(|s| {
        s.name
            .or(s.save_folder)
            .or(s.address)
            .unwrap_or("server")
            .to_owned()
    });
    let player = host.local_player().filter(|_| world.is_some());
    Snapshot {
        screen: screen_label(host),
        dimension: host.dimension().to_owned(),
        chat,
        counts: if world.is_some() {
            inventory_counts(host)
        } else {
            BTreeMap::new()
        },
        vitals: player.and_then(|p| {
            let health = host.living(p.entity()).and_then(|l| l.health(host))?;
            let food = p.food(host).map_or(0, |f| i64::from(f.level));
            Some((health, food))
        }),
        hit,
        world,
    }
}

/// What the newest damage was, for a `hurt` or `death` event.
fn add_cause(event: &mut Value, before: &Snapshot, now: &Snapshot) {
    if let Some((at, kind, damage, by)) = &now.hit
        && before.hit.as_ref().is_none_or(|h| h.0 != *at)
    {
        event["cause"] = kind.as_str().into();
        // A server's client only learns the health it is left with.
        if let Some(damage) = damage {
            event["damage"] = (*damage).into();
        }
        if let Some(by) = by {
            event["by"] = by.as_str().into();
        }
    }
}

/// The events between two snapshots; `chat` is newest first.
pub fn diff(before: &Snapshot, now: &Snapshot, chat: &[String]) -> Vec<Value> {
    let mut out = Vec::new();
    if before.world != now.world {
        if let Some(name) = &before.world {
            out.push(json!({ "event": "world", "state": "closed", "name": name }));
        }
        if let Some(name) = &now.world {
            out.push(json!({ "event": "world", "state": "opened", "name": name }));
        }
    }
    if before.dimension != now.dimension && now.world.is_some() && before.world == now.world {
        out.push(json!({ "event": "dimension", "from": before.dimension, "to": now.dimension }));
    }
    if before.screen != now.screen {
        out.push(json!({ "event": "screen", "from": before.screen, "to": now.screen }));
        if now.screen == "dead" {
            let mut death = json!({ "event": "death" });
            add_cause(&mut death, before, now);
            out.push(death);
        } else if before.screen == "dead" {
            out.push(json!({ "event": "respawn" }));
        }
    }
    // Oldest first; `chat` is newest first.
    for text in chat.iter().rev() {
        out.push(json!({ "event": "chat", "text": text }));
    }
    // Not across a respawn, which refills both.
    if before.world == now.world
        && before.screen != "dead"
        && let (Some((health0, food0)), Some((health, food))) = (before.vitals, now.vitals)
    {
        if health < health0 {
            let mut hurt = json!({ "event": "hurt", "amount": health0 - health, "health": health });
            add_cause(&mut hurt, before, now);
            out.push(hurt);
        } else if health > health0 {
            out.push(json!({ "event": "heal", "amount": health - health0, "health": health }));
        }
        if food != food0 {
            out.push(json!({ "event": "food", "delta": food - food0, "food": food }));
        }
    }
    if before.world == now.world {
        let names = before.counts.keys().chain(now.counts.keys());
        let mut seen = BTreeSet::new();
        for item in names.filter(|n| seen.insert(*n)) {
            let delta = now.counts.get(item).unwrap_or(&0) - before.counts.get(item).unwrap_or(&0);
            if delta != 0 {
                out.push(json!({ "event": "item", "item": item, "delta": delta }));
            }
        }
    }
    out
}

/// `events [--since SEQ] [--limit N]` → (since, newest N).
pub fn parse_events(words: &[&str]) -> Result<(u64, Option<usize>), String> {
    let (mut since, mut limit) = (0, None);
    let mut it = words.iter();
    while let Some(word) = it.next() {
        match (*word, it.next()) {
            ("--since", Some(n)) => {
                since = n.parse().map_err(|_| "--since takes a number")?;
            }
            ("--limit", Some(n)) => {
                limit = Some(n.parse().map_err(|_| "--limit takes a number")?);
            }
            _ => return Err("events [--since SEQ] [--limit N]".into()),
        }
    }
    Ok((since, limit))
}

/// The condition, the timeout and `--since`.
pub fn parse_wait(words: &[&str]) -> Result<(Condition, Duration, Option<u64>), String> {
    let mut rest = Vec::new();
    let mut timeout = 30.0;
    let mut since = None;
    let mut i = 0;
    while i < words.len() {
        if words[i] == "--timeout" {
            timeout = words
                .get(i + 1)
                .and_then(|t| t.parse::<f64>().ok())
                .ok_or("--timeout takes seconds")?;
            i += 2;
        } else if words[i] == "--since" {
            since = Some(
                words
                    .get(i + 1)
                    .and_then(|t| t.parse::<u64>().ok())
                    .ok_or("--since takes an event seq")?,
            );
            i += 2;
        } else {
            rest.push(words[i]);
            i += 1;
        }
    }
    let condition = parse_condition(&rest)?;
    Ok((
        condition,
        Duration::from_secs_f64(timeout.clamp(0.0, 3600.0)),
        since,
    ))
}

const USAGE: &str = "wait-for screen NAME|widget ID|loaded|chat TEXT|event KIND|chunk X Z [loaded|rendered]|entity TYPE [near X Y Z R] [count N]|block X Y Z STATE|log PATTERN [--mod ID] [--level L]|mod-event ID|ticks N|all JSON|any JSON [--timeout S] [--since SEQ]";

/// One condition out of its words (`--timeout` and `--since` already taken out).
pub fn parse_condition(rest: &[&str]) -> Result<Condition, String> {
    let text = rest.get(1..).map(|r| r.join(" ")).unwrap_or_default();
    let need = |text: String| {
        if text.is_empty() {
            Err(USAGE.to_string())
        } else {
            Ok(text)
        }
    };
    let args = rest.get(1..).unwrap_or_default();
    let int = |w: &str| {
        w.parse::<i32>()
            .map_err(|_| format!("{w}: not a whole number"))
    };
    let num = |w: &str| w.parse::<f64>().map_err(|_| format!("{w}: not a number"));
    Ok(match rest.first().copied() {
        Some("screen") => Condition::Screen(need(text)?),
        Some("widget") => Condition::Widget(need(text)?),
        Some("loaded") => Condition::Loaded,
        Some("chat") => Condition::Chat(need(text)?),
        Some("event") => Condition::Event(need(text)?),
        Some("chunk") => match args {
            [x, z] | [x, z, "loaded"] => Condition::Chunk {
                x: int(x)?,
                z: int(z)?,
                rendered: false,
            },
            [x, z, "rendered"] => Condition::Chunk {
                x: int(x)?,
                z: int(z)?,
                rendered: true,
            },
            _ => return Err("wait-for chunk X Z [loaded|rendered]".into()),
        },
        Some("entity") => {
            let usage = "wait-for entity TYPE [near X Y Z R] [count N]";
            let (kind, mut more) = args.split_first().ok_or(usage)?;
            let (mut near, mut count) = (None, 1);
            loop {
                match more {
                    [] => break,
                    ["near", x, y, z, r, tail @ ..] => {
                        near = Some(([num(x)?, num(y)?, num(z)?], num(r)?));
                        more = tail;
                    }
                    ["count", n, tail @ ..] => {
                        count = n.parse().map_err(|_| format!("count {n}: not a count"))?;
                        more = tail;
                    }
                    _ => return Err(usage.into()),
                }
            }
            let kind = if kind.contains(':') {
                (*kind).to_owned()
            } else {
                format!("minecraft:{kind}")
            };
            Condition::Entity { kind, near, count }
        }
        Some("block") => match args {
            [x, y, z, state] => Condition::Block {
                pos: [int(x)?, int(y)?, int(z)?],
                state: (*state).to_owned(),
            },
            _ => return Err("wait-for block X Y Z STATE".into()),
        },
        Some("log") => {
            let (filter, words) = crate::capture::Filter::parse(args)?;
            let pattern = words.join(" ");
            if pattern.is_empty() {
                return Err("wait-for log PATTERN [--mod ID] [--level L]".into());
            }
            Condition::Log {
                pattern,
                filter,
                since: 0,
            }
        }
        Some("mod-event") => Condition::ModEvent(need(text)?),
        Some("ticks") => match args {
            [n] => Condition::Ticks {
                n: n.parse().map_err(|_| format!("ticks {n}: not a count"))?,
                from: 0,
            },
            _ => return Err("wait-for ticks N".into()),
        },
        Some(word @ ("all" | "any")) => {
            let list: Vec<String> = serde_json::from_str(&text).map_err(|e| {
                format!("wait-for {word} takes a JSON list of conditions, such as [\"screen playing\", \"ticks 20\"]: {e}")
            })?;
            if list.is_empty() {
                return Err(format!("wait-for {word}: the list is empty"));
            }
            let parts = list
                .iter()
                .map(|c| parse_condition(&c.split_whitespace().collect::<Vec<_>>()))
                .collect::<Result<Vec<_>, _>>()?;
            if word == "all" {
                Condition::All(parts)
            } else {
                Condition::Any(parts)
            }
        }
        _ => return Err(USAGE.into()),
    })
}

/// A new wait's starting points: the tick count and the log reader. Returns the log
/// conditions armed, each released when the wait ends.
fn arm(condition: &mut Condition, host: &dyn ClientHost) -> usize {
    match condition {
        Condition::Ticks { from, .. } => {
            *from = ticks();
            0
        }
        Condition::Log { since, .. } => {
            *since = crate::capture::acquire(host);
            1
        }
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter_mut().map(|p| arm(p, host)).sum()
        }
        _ => 0,
    }
}

/// What one tick's check of the waits reads at most once.
struct Seen {
    screen: String,
    ui: Option<Value>,
}

fn holds(
    condition: &Condition,
    host: &mut dyn ClientHost,
    seen: &mut Seen,
    since_seq: u64,
) -> bool {
    match condition {
        Condition::Screen(name) => seen.screen == *name,
        Condition::Widget(id) => {
            // The `ui` family's own widget ids, read once a tick while such a wait waits.
            let value = seen
                .ui
                .get_or_insert_with(|| match crate::families(host, &["ui"]) {
                    Ok(Handled::Reply(value)) => value,
                    Ok(Handled::Deferred | Handled::No) | Err(_) => Value::Null,
                });
            has_widget(value, id)
        }
        Condition::Loaded => host.level_ready(),
        Condition::Chat(text) => with(|e| {
            since(&e.log, since_seq).any(|ev| {
                ev["event"] == "chat"
                    && ev["text"]
                        .as_str()
                        .is_some_and(|t| t.contains(text.as_str()))
            })
        }),
        Condition::Event(kind) => {
            with(|e| since(&e.log, since_seq).any(|ev| ev["event"] == kind.as_str()))
        }
        Condition::ModEvent(id) => {
            let kind = format!("mod:{id}");
            with(|e| since(&e.log, since_seq).any(|ev| ev["event"] == kind.as_str()))
        }
        Condition::Chunk { x, z, rendered } => {
            if *rendered {
                // R4.g: read only while such a wait is pending.
                host.chunk_rendered(*x, *z)
            } else {
                player_level(&*host).is_some_and(|level| {
                    let y = level.height(&*host).map_or(0, |(min_y, _)| min_y);
                    level.is_loaded(&*host, [x.saturating_mul(16), y, z.saturating_mul(16)])
                })
            }
        }
        Condition::Entity { kind, near, count } => {
            let reply = crate::reads::entities::entities_value(&*host, f64::MAX, Some(kind));
            let found = reply["entities"].as_array().map_or(0, |list| {
                list.iter()
                    .filter(|e| match near {
                        None => true,
                        Some((at, r)) => e["pos"].as_array().is_some_and(|p| {
                            let p: Vec<f64> = p.iter().filter_map(Value::as_f64).collect();
                            p.len() == 3 && crate::world::distance([p[0], p[1], p[2]], *at) <= *r
                        }),
                    })
                    .count()
            });
            found >= *count
        }
        Condition::Block { pos, state } => player_level(&*host).is_some_and(|level| {
            let (id, full) = crate::world::names(&*host, level.block_state(&*host, *pos));
            block_matches(state, &id, &full)
        }),
        Condition::Log {
            pattern,
            filter,
            since,
        } => crate::capture::seen(*since, pattern, filter),
        Condition::Ticks { n, from } => ticks() >= from.saturating_add(*n),
        Condition::All(parts) => parts.iter().all(|p| holds(p, host, seen, since_seq)),
        Condition::Any(parts) => parts.iter().any(|p| holds(p, host, seen, since_seq)),
    }
}

/// Whether `want` names the block whose id is `id` and whose state string is `full`: the whole
/// state, or the id alone (`minecraft:` may be left out).
pub fn block_matches(want: &str, id: &str, full: &str) -> bool {
    let want = if want.contains(':') {
        want.to_owned()
    } else {
        format!("minecraft:{want}")
    };
    want == full || want == id
}

fn player_level(host: &dyn ClientHost) -> Option<mod_api::LevelRef> {
    host.local_player()?.entity().level(host)
}

/// A mod's event (`sunrise_agent::emit`): kind `mod:<kind>` in the event log. While no agent
/// watches it costs one atomic load.
pub fn emit(kind: &str, data: Value) {
    if !WATCHING.load(Ordering::Acquire) {
        return;
    }
    note(json!({ "event": format!("mod:{kind}"), "data": data }));
}

fn since(log: &VecDeque<Value>, seq: u64) -> impl Iterator<Item = &Value> {
    log.iter().filter(move |e| e["seq"].as_u64() > Some(seq))
}

/// Whether `value` (the `ui` reply) holds a widget whose `id` is `id`.
fn has_widget(value: &Value, id: &str) -> bool {
    match value {
        Value::Object(map) => {
            map.get("id").and_then(Value::as_str) == Some(id)
                || map.values().any(|v| has_widget(v, id))
        }
        Value::Array(list) => list.iter().any(|v| has_widget(v, id)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

/// `client_tick_post`: count the tick, then, only while watching (`connected`: an agent is on
/// the endpoint), record what changed and answer the waits that hold.
pub fn client_tick_post(host: &mut dyn ClientHost, connected: bool) {
    if host.local_player().is_some() {
        TICKS.fetch_add(1, Ordering::Relaxed);
    } else {
        TICKS.store(0, Ordering::Relaxed);
    }
    let watching = connected || WAITING.load(Ordering::Acquire) || crate::record::active();
    let was = WATCHING.swap(watching, Ordering::AcqRel);
    if !watching {
        // Nothing compares while no one watches: the next watcher starts from its own first
        // snapshot.
        if was && let Some(e) = events().as_mut() {
            e.last = None;
        }
        return;
    }
    let tick = ticks();
    let (chat, hit, chat_count) =
        with(|e| (std::mem::take(&mut e.chat), e.hit.clone(), e.chat_count));
    let now = snapshot(host, chat_count, hit);
    let position = host
        .local_player()
        .and_then(|p| p.entity().position(&*host));
    let mut found = Vec::new();
    with(|e| {
        if let Some(before) = &e.last
            && *before != now
        {
            let newest_first: Vec<String> = chat.iter().rev().cloned().collect();
            for mut event in diff(before, &now, &newest_first) {
                // Where it happened: a death drops the inventory there.
                if let Some(at) = position
                    && matches!(event["event"].as_str(), Some("death" | "hurt"))
                {
                    event["position"] = json!(at);
                }
                found.push(event.clone());
                e.push(tick, event);
            }
        }
        e.last = Some(now);
    });
    for event in &found {
        crate::record::note_event(tick, event);
    }
    if WAITING.load(Ordering::Acquire) {
        answer_waits(host);
    }
}

fn answer_waits(host: &mut dyn ClientHost) {
    let waits = with(|e| std::mem::take(&mut e.waits));
    let mut seen = Seen {
        screen: screen_label(host),
        ui: None,
    };
    let mut kept = Vec::new();
    for wait in waits {
        let done = holds(&wait.condition, host, &mut seen, wait.since);
        let screen = &seen.screen;
        let waited = wait.started.elapsed();
        let reply = if done {
            json!({ "ok": true, "waited_seconds": waited.as_secs_f64(), "screen": screen, "tick": ticks() })
        } else if waited >= wait.timeout {
            json!({
                "error": format!(
                    "timed out after {} s; the screen is {screen}",
                    wait.timeout.as_secs_f64(),
                ),
                "kind": "timeout",
            })
        } else {
            kept.push(wait);
            continue;
        };
        for _ in 0..wait.logs {
            crate::capture::release();
        }
        wait.reply.send(reply.to_string());
    }
    let pending = with(|e| {
        e.waits.extend(kept);
        !e.waits.is_empty()
    });
    WAITING.store(pending, Ordering::Release);
}

/// Whether a `wait-for` is waiting: its agent is still watching.
pub fn has_waits() -> bool {
    WAITING.load(Ordering::Acquire)
}

/// `events` and `wait-for`; `Handled::No` for any other.
pub fn command(host: &mut dyn ClientHost, words: &[&str]) -> Result<Handled, String> {
    match words[0] {
        "events" => {
            let (old_seq, limit) = parse_events(&words[1..])?;
            Ok(Handled::Reply(with(|e| {
                let events: Vec<&Value> = since(&e.log, old_seq).collect();
                let skipped = events.len().saturating_sub(limit.unwrap_or(usize::MAX));
                json!({
                    "events": events[skipped..],
                    "last": e.seq,
                    "skipped": skipped,
                })
            })))
        }
        "wait-for" => {
            let (mut condition, timeout, since) = parse_wait(&words[1..])?;
            let reply = current_reply()?;
            let logs = arm(&mut condition, host);
            with(|e| {
                let since = since.unwrap_or(e.seq);
                e.waits.push(Wait {
                    condition,
                    logs,
                    since,
                    started: Instant::now(),
                    timeout,
                    reply,
                });
            });
            // Answered at the end of the next tick if it already holds.
            WAITING.store(true, Ordering::Release);
            WATCHING.store(true, Ordering::Release);
            Ok(Handled::Deferred)
        }
        _ => Ok(Handled::No),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_take_since_and_limit_in_any_order() {
        assert_eq!(parse_events(&[]).unwrap(), (0, None));
        assert_eq!(
            parse_events(&["--limit", "5", "--since", "42"]).unwrap(),
            (42, Some(5))
        );
        assert!(parse_events(&["--limit"]).is_err());
        assert!(parse_events(&["--since", "x"]).is_err());
    }

    fn snap(screen: &str, chat: u64, logs: i64) -> Snapshot {
        Snapshot {
            screen: screen.into(),
            world: Some("w".into()),
            dimension: "minecraft:overworld".into(),
            chat,
            counts: BTreeMap::from([("minecraft:oak_log".to_owned(), logs)]),
            vitals: Some((20.0, 20)),
            hit: None,
        }
    }

    #[test]
    fn a_servers_damage_event_names_the_cause() {
        let before = snap("playing", 0, 0);
        let mut now = snap("playing", 0, 0);
        now.vitals = Some((17.0, 20));
        now.hit = Some((
            1,
            "minecraft:mob_attack".into(),
            None,
            Some("minecraft:drowned".into()),
        ));
        let hurt = &diff(&before, &now, &[])[0];
        assert_eq!(hurt["cause"], "minecraft:mob_attack");
        assert_eq!(hurt["by"], "minecraft:drowned");
        assert!(
            hurt.get("damage").is_none(),
            "the server's client only knows the health"
        );
    }

    #[test]
    fn health_and_food_changes_are_events() {
        let before = snap("playing", 0, 0);
        let mut now = snap("playing", 0, 0);
        now.vitals = Some((17.0, 19));
        now.hit = Some((40, "mob_attack".into(), Some(3.0), Some("Zombie".into())));
        let events = diff(&before, &now, &[]);
        assert_eq!(
            events[0],
            json!({ "event": "hurt", "amount": 3.0, "health": 17.0,
                    "cause": "mob_attack", "damage": 3.0, "by": "Zombie" })
        );
        assert_eq!(
            events[1],
            json!({ "event": "food", "delta": -1, "food": 19 })
        );
        // The same hit is not named again; a respawn's refill is no heal.
        let mut healed = snap("playing", 0, 0);
        healed.hit = now.hit.clone();
        assert_eq!(diff(&now, &healed, &[])[0]["event"], "heal");
        let mut dead = now;
        dead.screen = "dead".into();
        assert!(
            diff(&dead, &snap("playing", 0, 0), &[])
                .iter()
                .all(|e| e["event"] != "heal")
        );
    }

    #[test]
    fn diffs_name_what_changed() {
        let events = diff(
            &snap("playing", 3, 1),
            &snap("dead", 5, 0),
            &["newest".into(), "older".into()],
        );
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["screen", "death", "chat", "chat", "item"]);
        assert_eq!(events[2]["text"], "older", "chat oldest first");
        assert_eq!(events[4]["delta"], -1);
        let back = diff(&snap("dead", 5, 0), &snap("playing", 5, 0), &[]);
        assert_eq!(back[1]["event"], "respawn");
        let mut closed = snap("title", 5, 0);
        closed.world = None;
        closed.counts.clear();
        let left = diff(&snap("playing", 5, 4), &closed, &[]);
        assert_eq!(
            left[0],
            json!({ "event": "world", "state": "closed", "name": "w" })
        );
        assert!(
            left.iter().all(|e| e["event"] != "item"),
            "leaving drops no items"
        );
    }

    #[test]
    fn keeps_the_newest_events_numbered() {
        let mut e = Events::default();
        for i in 0..300 {
            e.push(i, json!({ "event": "chat" }));
        }
        assert_eq!(e.log.len(), KEPT);
        assert_eq!(since(&e.log, 295).count(), 5);
        assert_eq!(since(&e.log, 0).next().unwrap()["seq"], 45);
    }

    #[test]
    fn parses_conditions_and_timeouts() {
        let (c, t, since) =
            parse_wait(&["chat", "hello", "--since", "7", "there", "--timeout", "5"]).unwrap();
        assert!(matches!(c, Condition::Chat(ref s) if s == "hello there"));
        assert_eq!((t, since), (Duration::from_secs(5), Some(7)));
        assert!(matches!(
            parse_wait(&["loaded"]).unwrap().0,
            Condition::Loaded
        ));
        assert_eq!(
            parse_wait(&["loaded", "--timeout", "99999"]).unwrap().1,
            Duration::from_secs(3600)
        );
        assert!(parse_wait(&["screen"]).is_err());
        assert!(parse_wait(&["soon"]).is_err());
    }

    #[test]
    fn parses_the_client_view_conditions() {
        let c = |words: &str| parse_wait(&words.split(' ').collect::<Vec<_>>()).map(|w| w.0);
        assert_eq!(
            c("chunk 3 -4").unwrap(),
            Condition::Chunk {
                x: 3,
                z: -4,
                rendered: false
            }
        );
        assert_eq!(
            c("chunk 3 -4 rendered").unwrap(),
            Condition::Chunk {
                x: 3,
                z: -4,
                rendered: true
            }
        );
        assert!(c("chunk 3").is_err() && c("chunk 3 4 drawn").is_err());
        assert_eq!(
            c("entity zombie near 1 64 -2.5 8 count 3").unwrap(),
            Condition::Entity {
                kind: "minecraft:zombie".into(),
                near: Some(([1.0, 64.0, -2.5], 8.0)),
                count: 3
            }
        );
        assert_eq!(
            c("entity ae2:tiny_tnt").unwrap(),
            Condition::Entity {
                kind: "ae2:tiny_tnt".into(),
                near: None,
                count: 1
            }
        );
        assert!(
            c("entity").is_err()
                && c("entity zombie near 1 2 3").is_err()
                && c("entity cow count x").is_err()
        );
        assert_eq!(
            c("block 1 -60 2 minecraft:stone").unwrap(),
            Condition::Block {
                pos: [1, -60, 2],
                state: "minecraft:stone".into()
            }
        );
        assert!(c("block 1 2 stone").is_err());
    }

    #[test]
    fn parses_log_mod_ticks_and_lists() {
        let c = |words: &str| parse_wait(&words.split(' ').collect::<Vec<_>>()).map(|w| w.0);
        let Condition::Log {
            pattern,
            filter,
            since,
        } = c("log grid * lost --mod ae2 --level warn --timeout 5").unwrap()
        else {
            panic!("not a log wait");
        };
        assert_eq!((pattern.as_str(), since), ("grid * lost", 0));
        assert_eq!(filter.module.as_deref(), Some("ae2"));
        assert_eq!(filter.level, Some(log::Level::Warn));
        assert!(c("log --mod ae2").is_err());
        assert_eq!(
            c("mod-event crafted").unwrap(),
            Condition::ModEvent("crafted".into())
        );
        assert_eq!(c("ticks 20").unwrap(), Condition::Ticks { n: 20, from: 0 });
        assert!(c("ticks").is_err() && c("ticks -1").is_err());
        assert_eq!(
            c(r#"all ["screen playing", "any [\"ticks 5\", \"loaded\"]"]"#).unwrap(),
            Condition::All(vec![
                Condition::Screen("playing".into()),
                Condition::Any(vec![Condition::Ticks { n: 5, from: 0 }, Condition::Loaded]),
            ])
        );
        assert!(c("any []").is_err() && c("all screen").is_err() && c(r#"all ["soon"]"#).is_err());
    }

    #[test]
    fn a_block_matches_its_state_or_its_id() {
        let full = "minecraft:oak_log[axis=y]";
        assert!(block_matches(
            "minecraft:oak_log[axis=y]",
            "minecraft:oak_log",
            full
        ));
        assert!(block_matches("oak_log", "minecraft:oak_log", full));
        assert!(!block_matches("oak_log[axis=x]", "minecraft:oak_log", full));
        assert!(!block_matches("stone", "minecraft:oak_log", full));
    }

    #[test]
    fn emit_costs_nothing_unwatched_and_names_its_kind() {
        let count = || {
            with(|e| {
                e.log
                    .iter()
                    .filter(|ev| ev["event"] == "mod:test_emit")
                    .count()
            })
        };
        let was = WATCHING.swap(false, Ordering::AcqRel);
        emit("test_emit", json!({ "n": 1 }));
        assert_eq!(count(), 0);
        WATCHING.store(true, Ordering::Release);
        emit("test_emit", json!({ "n": 2 }));
        WATCHING.store(was, Ordering::Release);
        assert_eq!(count(), 1);
        let data = with(|e| {
            e.log
                .iter()
                .rev()
                .find(|ev| ev["event"] == "mod:test_emit")
                .unwrap()["data"]
                .clone()
        });
        assert_eq!(data, json!({ "n": 2 }));
    }

    #[test]
    fn a_widget_is_found_anywhere_in_the_ui_reply() {
        let ui = json!({ "screen": "options", "widgets": [
            { "id": "done", "label": "Done" },
            { "id": "list", "children": [{ "id": "row-3" }] },
        ]});
        assert!(has_widget(&ui, "done"));
        assert!(has_widget(&ui, "row-3"));
        assert!(!has_widget(&ui, "cancel"));
    }
}
