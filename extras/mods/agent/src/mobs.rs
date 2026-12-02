//! `mob ...`: the server half's orders to mobs (#7300 mob-control addendum), answered on the
//! integrated server of a world this window owns, for its owner only (`server::serve_payload`).
//!
//! The mobs are picked by an entity argument as the owner would type it in a command
//! (`@e[type=minecraft:zombie,distance=..16,limit=3,sort=nearest]`, a name or a UUID), which the
//! engine parses and resolves with the owner's permission (`ServerHost::select_entities`), or by
//! entity ids (`12` or `12,15`). The selection is resolved once per line; an id whose entity is
//! dead or not loaded, and an entity the command does not apply to, is reported under `skipped`.
//!
//! `follow` and `flee` are orders: they last until `mob stop`, the mob's (or the other
//! entity's) death, or the agent disconnecting. One server-tick listener runs over the ordered
//! mobs only; with no order it loads one atomic.
use mod_api::{ActiveEffect, EntityRef, PlayerRef, ServerHost};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The `help` lines of `mob`.
pub const HELP: &[&str] = &[
    "mob select MOBS                list the ids MOBS picks (a selector such as @e[type=zombie,distance=..16], or ids 12,15)",
    "mob move MOBS X Y Z [SPEED]    path the mobs to a spot",
    "mob follow MOBS ENTITY [SPEED] keep pathing the mobs to an entity until mob stop",
    "mob attack MOBS ENTITY         set the mobs' target and make them aggressive",
    "mob stop MOBS                  stop the mobs' paths and end their follow and flee orders",
    "mob freeze MOBS on|off         turn the mobs' own AI off or on (NoAI)",
    "mob kill MOBS                  kill the mobs (needs cheats)",
    "mob look MOBS X Y Z            turn the mobs' heads to a spot",
    "mob effect MOBS ID SECONDS [AMPLIFIER]  give the mobs a status effect",
    "mob attribute MOBS ID BASE     set an attribute's base value (needs cheats)",
    "mob flee MOBS ENTITY [SPEED]   keep the mobs running from an entity until mob stop",
    "mob damage MOBS AMOUNT [--by ENTITY] [--type ID]  hurt the mobs as /damage does (needs cheats)",
    "mob mount MOBS VEHICLE         seat the mobs on an entity",
    "mob dismount MOBS              take the mobs off what they ride",
];

/// Which entities a line names.
#[derive(Clone, Debug, PartialEq)]
pub enum Selection {
    /// An entity argument: a selector, a player name or a UUID.
    Selector(String),
    /// Entity ids.
    Ids(Vec<u32>),
}

/// What a `mob` line asks.
#[derive(Clone, Debug, PartialEq)]
pub enum MobCommand {
    Select,
    Move {
        at: [f64; 3],
        speed: f64,
    },
    Follow {
        leader: Selection,
        speed: f64,
    },
    Attack {
        target: Selection,
    },
    Stop,
    Freeze(bool),
    Kill,
    Look {
        at: [f64; 3],
    },
    Effect {
        id: String,
        seconds: i32,
        amplifier: i32,
    },
    Attribute {
        id: String,
        base: f64,
    },
    Flee {
        from: Selection,
        speed: f64,
    },
    Damage {
        amount: f32,
        by: Option<Selection>,
        kind: String,
    },
    Mount {
        vehicle: Selection,
    },
    Dismount,
}

/// A parsed `mob` line: the mobs and the command.
#[derive(Clone, Debug, PartialEq)]
pub struct MobLine {
    pub mobs: Selection,
    pub command: MobCommand,
}

/// `minecraft:` in front of a bare name.
fn id(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

/// The selection starting at `words[at]` and the words it took: a selector's brackets may hold
/// spaces (`@e[type=zombie, limit=2]`), so it runs until they close.
fn selection(words: &[&str], at: usize, what: &str) -> Result<(Selection, usize), String> {
    let first = *words.get(at).ok_or_else(|| format!("missing {what}"))?;
    if !first.starts_with('@')
        && first
            .split(',')
            .all(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit()))
    {
        let ids = first
            .split(',')
            .map(|w| w.parse().map_err(|_| format!("invalid entity id {w}")))
            .collect::<Result<_, _>>()?;
        return Ok((Selection::Ids(ids), 1));
    }
    let mut text = String::new();
    let mut depth = 0i32;
    for (taken, word) in words[at..].iter().enumerate() {
        if taken > 0 {
            text.push(' ');
        }
        text.push_str(word);
        depth += word.matches('[').count() as i32 - word.matches(']').count() as i32;
        if depth <= 0 {
            return Ok((Selection::Selector(text), taken + 1));
        }
    }
    Err(format!("the {what} selector's [ is not closed"))
}

fn num(words: &[&str], i: usize, what: &str) -> Result<f64, String> {
    let word = words.get(i).ok_or_else(|| format!("missing {what}"))?;
    word.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("invalid {what}: {word}"))
}

fn xyz(words: &[&str], i: usize) -> Result<[f64; 3], String> {
    Ok([
        num(words, i, "X")?,
        num(words, i + 1, "Y")?,
        num(words, i + 2, "Z")?,
    ])
}

/// An optional speed at `i` (1.0 without), and nothing after it.
fn speed(words: &[&str], i: usize) -> Result<f64, String> {
    let speed = match words.get(i) {
        Some(_) => num(words, i, "speed")?,
        None => 1.0,
    };
    end(words, i + 1)?;
    Ok(speed)
}

fn end(words: &[&str], i: usize) -> Result<(), String> {
    match words.get(i) {
        Some(extra) => Err(format!("unexpected {extra}")),
        None => Ok(()),
    }
}

/// Parse `mob SUB MOBS ARGS...` (`words[0]` is `mob`).
pub fn parse(words: &[&str]) -> Result<MobLine, String> {
    let sub = *words
        .get(1)
        .ok_or("usage: mob select|move|follow|attack|stop|freeze|kill|look|effect|attribute|flee|damage|mount|dismount MOBS ...")?;
    let (mobs, taken) = selection(words, 2, "MOBS")?;
    let i = 2 + taken;
    let command = match sub {
        "select" => {
            end(words, i)?;
            MobCommand::Select
        }
        "move" => MobCommand::Move {
            at: xyz(words, i)?,
            speed: speed(words, i + 3)?,
        },
        "follow" | "flee" => {
            let (other, n) = selection(words, i, "ENTITY")?;
            let speed = speed(words, i + n)?;
            if sub == "follow" {
                MobCommand::Follow {
                    leader: other,
                    speed,
                }
            } else {
                MobCommand::Flee { from: other, speed }
            }
        }
        "attack" => {
            let (target, n) = selection(words, i, "ENTITY")?;
            end(words, i + n)?;
            MobCommand::Attack { target }
        }
        "stop" => {
            end(words, i)?;
            MobCommand::Stop
        }
        "freeze" => {
            let on = match words.get(i).copied() {
                Some("on" | "true") => true,
                Some("off" | "false") => false,
                _ => return Err("usage: mob freeze MOBS on|off".into()),
            };
            end(words, i + 1)?;
            MobCommand::Freeze(on)
        }
        "kill" => {
            end(words, i)?;
            MobCommand::Kill
        }
        "look" => {
            let at = xyz(words, i)?;
            end(words, i + 3)?;
            MobCommand::Look { at }
        }
        "effect" => {
            let effect = id(words.get(i).ok_or("missing effect ID")?);
            let seconds = num(words, i + 1, "SECONDS")?;
            let amplifier = match words.get(i + 2) {
                Some(_) => num(words, i + 2, "AMPLIFIER")?,
                None => 0.0,
            };
            end(words, i + 3)?;
            if !(0.0..=1_000_000.0).contains(&seconds) || !(0.0..=255.0).contains(&amplifier) {
                return Err("SECONDS is 0 to 1000000 and AMPLIFIER 0 to 255".into());
            }
            MobCommand::Effect {
                id: effect,
                seconds: seconds as i32,
                amplifier: amplifier as i32,
            }
        }
        "attribute" => {
            let attribute = id(words.get(i).ok_or("missing attribute ID")?);
            let base = num(words, i + 1, "BASE")?;
            end(words, i + 2)?;
            MobCommand::Attribute {
                id: attribute,
                base,
            }
        }
        "damage" => {
            let amount = num(words, i, "AMOUNT")?;
            if amount < 0.0 {
                return Err("AMOUNT is 0 or more".into());
            }
            let (mut by, mut kind) = (None, "minecraft:generic".to_owned());
            let mut at = i + 1;
            while let Some(&flag) = words.get(at) {
                match flag {
                    "--by" => {
                        let (entity, n) = selection(words, at + 1, "--by ENTITY")?;
                        by = Some(entity);
                        at += 1 + n;
                    }
                    "--type" => {
                        kind = id(words.get(at + 1).ok_or("missing --type ID")?);
                        at += 2;
                    }
                    other => return Err(format!("unexpected {other}")),
                }
            }
            MobCommand::Damage {
                amount: amount as f32,
                by,
                kind,
            }
        }
        "mount" => {
            let (vehicle, n) = selection(words, i, "VEHICLE")?;
            end(words, i + n)?;
            MobCommand::Mount { vehicle }
        }
        "dismount" => {
            end(words, i)?;
            MobCommand::Dismount
        }
        other => return Err(format!("unknown mob command {other}; try help")),
    };
    Ok(MobLine { mobs, command })
}

// ---- orders ------------------------------------------------------------------

#[derive(Clone, Copy)]
enum OrderKind {
    Follow,
    Flee,
}

#[derive(Clone, Copy)]
struct Order {
    mob: EntityRef,
    kind: OrderKind,
    /// The entity followed or fled from.
    other: EntityRef,
    speed: f64,
}

/// Whether any order exists: the tick listener reads only this when none does.
static ANY_ORDER: AtomicBool = AtomicBool::new(false);
static ORDERS: Mutex<Vec<Order>> = Mutex::new(Vec::new());

fn orders() -> std::sync::MutexGuard<'static, Vec<Order>> {
    ORDERS.lock().unwrap_or_else(|p| p.into_inner())
}

/// A mob's new order replaces its old one; `None` ends it.
fn set_order(mob: EntityRef, order: Option<Order>) {
    let mut orders = orders();
    orders.retain(|o| o.mob != mob);
    orders.extend(order);
    ANY_ORDER.store(!orders.is_empty(), Ordering::Release);
}

/// The agent disconnected: every order ends.
pub fn end_orders() {
    if ANY_ORDER.swap(false, Ordering::AcqRel) {
        orders().clear();
    }
}

/// How far a fleeing mob looks for a spot, as `AvoidEntityGoal` does (`getPosAway(mob, 16, 7, ..)`).
const FLEE_RANGE: (i32, i32) = (16, 7);
/// A follower stops this close to its leader (`FollowMobGoal`'s stop distance is 3).
const FOLLOW_STOP: f64 = 2.0;

fn alive(host: &dyn ServerHost, entity: EntityRef) -> bool {
    entity.is_alive(host) == Some(true)
}

/// Once a server tick: each ordered mob paths again; orders whose mob or other entity is gone end.
pub fn tick(host: &mut dyn ServerHost) {
    if !ANY_ORDER.load(Ordering::Acquire) {
        return;
    }
    let current = orders().clone();
    let mut ended = Vec::new();
    for order in current {
        let (Some(mob), true, true) = (
            host.mob(order.mob),
            alive(host, order.mob),
            alive(host, order.other),
        ) else {
            ended.push(order.mob);
            continue;
        };
        let (Some(at), Some(other)) = (order.mob.position(host), order.other.position(host)) else {
            ended.push(order.mob);
            continue;
        };
        let d2: f64 = (0..3).map(|i| (at[i] - other[i]).powi(2)).sum();
        match order.kind {
            OrderKind::Follow if d2 <= FOLLOW_STOP * FOLLOW_STOP => {
                mob.stop(host);
            }
            OrderKind::Follow => {
                mob.move_to(host, other, order.speed);
            }
            OrderKind::Flee => {
                // `AvoidEntityGoal`: a new spot once the last one is reached, while the other
                // entity is within the range it flees from.
                let near = d2 <= f64::from(FLEE_RANGE.0 * FLEE_RANGE.0);
                if near
                    && mob.is_done(host) != Some(false)
                    && let Some(away) = mob.pos_away(host, FLEE_RANGE.0, FLEE_RANGE.1, other)
                {
                    mob.move_to(host, away, order.speed);
                }
            }
        }
    }
    if !ended.is_empty() {
        let mut orders = orders();
        orders.retain(|o| !ended.contains(&o.mob));
        ANY_ORDER.store(!orders.is_empty(), Ordering::Release);
    }
}

// ---- the server half ---------------------------------------------------------

/// The selection's entities now, and what it named that is gone.
fn resolve(
    host: &mut dyn ServerHost,
    owner: PlayerRef,
    selection: &Selection,
) -> Result<(Vec<EntityRef>, Vec<Value>), String> {
    match selection {
        Selection::Selector(text) => Ok((host.select_entities(owner, text)?, Vec::new())),
        Selection::Ids(ids) => {
            let mut found = Vec::new();
            let mut skipped = Vec::new();
            for &id in ids {
                match host.entity(id) {
                    Some(entity) if alive(host, entity) => found.push(entity),
                    Some(_) => skipped.push(json!({ "id": id, "why": "dead" })),
                    None => skipped.push(json!({ "id": id, "why": "not loaded" })),
                }
            }
            Ok((found, skipped))
        }
    }
}

/// The one entity a selection names (`follow`'s leader, `attack`'s target, ...).
fn one(
    host: &mut dyn ServerHost,
    owner: PlayerRef,
    selection: &Selection,
    what: &str,
) -> Result<EntityRef, String> {
    let (found, _) = resolve(host, owner, selection)?;
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(format!("no {what} found")),
        _ => Err(format!("{what} picks {} entities; pick one", found.len())),
    }
}

/// `kill`, `attribute` and `damage` need what `/kill`, `/attribute` and `/damage` need:
/// permission level 2, which the world's owner has with cheats on.
fn cheats(host: &dyn ServerHost, owner: PlayerRef, sub: &str) -> Result<(), String> {
    if owner.permission_level(host).unwrap_or(0) >= 2 {
        Ok(())
    } else {
        Err(format!(
            "mob {sub} needs cheats (permission level 2), as /{sub} does"
        ))
    }
}

/// One `mob` line of the owner, on the server thread.
pub fn serve(host: &mut dyn ServerHost, owner: PlayerRef, words: &[&str]) -> Result<Value, String> {
    let line = parse(words)?;
    let sub = words[1];
    if matches!(
        line.command,
        MobCommand::Kill | MobCommand::Attribute { .. } | MobCommand::Damage { .. }
    ) {
        cheats(host, owner, sub)?;
    }
    // The other entity, resolved once with the mobs.
    let other = match &line.command {
        MobCommand::Follow { leader: s, .. }
        | MobCommand::Flee { from: s, .. }
        | MobCommand::Attack { target: s }
        | MobCommand::Mount { vehicle: s } => Some(one(host, owner, s, "ENTITY")?),
        MobCommand::Damage { by: Some(s), .. } => Some(one(host, owner, s, "--by ENTITY")?),
        _ => None,
    };
    let effect = match &line.command {
        MobCommand::Effect {
            id,
            seconds,
            amplifier,
        } => {
            let key = host
                .effect_key(id)
                .ok_or_else(|| format!("unknown effect {id}"))?;
            Some(ActiveEffect::new(
                key,
                seconds * 20,
                *amplifier,
                false,
                true,
                true,
            ))
        }
        _ => None,
    };
    let (found, mut skipped) = resolve(host, owner, &line.mobs)?;
    let mut ids = Vec::new();
    let mut extra = Vec::new();
    for entity in found {
        let mob = host.mob(entity);
        let living = host.living(entity);
        let applied: Result<(), &str> = match &line.command {
            MobCommand::Select => {
                extra.push(json!({
                    "id": entity.id(),
                    "kind": entity.kind(&*host).and_then(|k| k.id(&*host)).map(|n| n.as_str().to_owned()),
                    "pos": entity.position(&*host),
                }));
                Ok(())
            }
            MobCommand::Move { at, speed } => match mob {
                Some(m) if m.move_to(host, *at, *speed) => Ok(()),
                Some(_) => Err("no path"),
                None => Err("not a mob"),
            },
            MobCommand::Follow { speed, .. } | MobCommand::Flee { speed, .. } => match mob {
                Some(_) => {
                    let kind = if matches!(line.command, MobCommand::Follow { .. }) {
                        OrderKind::Follow
                    } else {
                        OrderKind::Flee
                    };
                    set_order(
                        entity,
                        Some(Order {
                            mob: entity,
                            kind,
                            other: other.expect("resolved above"),
                            speed: *speed,
                        }),
                    );
                    Ok(())
                }
                None => Err("not a mob"),
            },
            MobCommand::Attack { .. } => match (mob, other.and_then(|o| host.living(o))) {
                (None, _) => Err("not a mob"),
                (_, None) => Err("the target is not living"),
                (Some(m), Some(target)) => {
                    if m.set_target(host, Some(target)) && m.set_aggressive(host, true) {
                        Ok(())
                    } else {
                        Err("refused")
                    }
                }
            },
            MobCommand::Stop => {
                set_order(entity, None);
                match mob {
                    Some(m) if m.stop(host) => Ok(()),
                    Some(_) => Err("refused"),
                    None => Err("not a mob"),
                }
            }
            MobCommand::Freeze(on) => match mob {
                Some(m) if m.set_no_ai(host, *on) => Ok(()),
                Some(_) => Err("refused"),
                None => Err("not a mob"),
            },
            MobCommand::Kill => match entity.kill(host) {
                Ok(true) => Ok(()),
                Ok(false) => Err("refused"),
                Err(_) => Err("gone"),
            },
            MobCommand::Look { at } => match mob {
                Some(m) if m.look_at(host, *at) => Ok(()),
                Some(_) => Err("refused"),
                None => Err("not a mob"),
            },
            MobCommand::Effect { .. } => match living {
                Some(l) if l.add_effect(host, effect.as_ref().expect("resolved above")) => Ok(()),
                Some(_) => Err("refused"),
                None => Err("not living"),
            },
            MobCommand::Attribute { id, base } => match living {
                Some(l) if l.set_attribute_base(host, id, *base) => Ok(()),
                Some(_) => Err("refused"),
                None => Err("not living"),
            },
            MobCommand::Damage { amount, kind, .. } => {
                // `/damage TARGET AMOUNT TYPE by ENTITY`: the entity is both the direct and the
                // causing one.
                match entity.hurt(host, kind, *amount, other, other) {
                    Some(true) => Ok(()),
                    Some(false) => Err("refused"),
                    None => Err("gone"),
                }
            }
            MobCommand::Mount { .. } => {
                match entity.start_riding(host, other.expect("resolved above"), false) {
                    Ok(()) => Ok(()),
                    Err(_) => Err("refused"),
                }
            }
            MobCommand::Dismount => {
                if entity.stop_riding(host) {
                    Ok(())
                } else {
                    Err("not riding")
                }
            }
        };
        match applied {
            Ok(()) => ids.push(entity.id()),
            Err(why) => skipped.push(json!({ "id": entity.id(), "why": why })),
        }
    }
    let mut reply = json!({ "ok": true, "ids": ids, "skipped": skipped });
    if matches!(line.command, MobCommand::Select) {
        reply["entities"] = Value::Array(extra);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: &str) -> Result<MobLine, String> {
        parse(&line.split_whitespace().collect::<Vec<_>>())
    }

    #[test]
    fn a_selector_runs_until_its_brackets_close() {
        let line = p("mob move @e[type=zombie, distance=..16,limit=3] 1 64 2.5 1.2").unwrap();
        assert_eq!(
            line.mobs,
            Selection::Selector("@e[type=zombie, distance=..16,limit=3]".into())
        );
        assert_eq!(
            line.command,
            MobCommand::Move {
                at: [1.0, 64.0, 2.5],
                speed: 1.2
            }
        );
        assert!(
            p("mob stop @e[type=zombie")
                .unwrap_err()
                .contains("not closed")
        );
    }

    #[test]
    fn ids_names_and_uuids_are_selections() {
        assert_eq!(
            p("mob kill 12,15").unwrap().mobs,
            Selection::Ids(vec![12, 15])
        );
        assert_eq!(p("mob kill 7").unwrap().mobs, Selection::Ids(vec![7]));
        assert_eq!(
            p("mob kill Steve").unwrap().mobs,
            Selection::Selector("Steve".into())
        );
        assert_eq!(
            p("mob select @e").unwrap(),
            MobLine {
                mobs: Selection::Selector("@e".into()),
                command: MobCommand::Select
            }
        );
    }

    #[test]
    fn each_command_takes_its_arguments() {
        assert_eq!(
            p("mob follow @e[type=wolf] @p").unwrap().command,
            MobCommand::Follow {
                leader: Selection::Selector("@p".into()),
                speed: 1.0
            }
        );
        assert_eq!(
            p("mob flee 3 @e[type=player,limit=1] 1.5").unwrap().command,
            MobCommand::Flee {
                from: Selection::Selector("@e[type=player,limit=1]".into()),
                speed: 1.5
            }
        );
        assert_eq!(
            p("mob attack 3 9").unwrap().command,
            MobCommand::Attack {
                target: Selection::Ids(vec![9])
            }
        );
        assert_eq!(
            p("mob freeze 3 on").unwrap().command,
            MobCommand::Freeze(true)
        );
        assert_eq!(
            p("mob freeze 3 off").unwrap().command,
            MobCommand::Freeze(false)
        );
        assert!(p("mob freeze 3").is_err());
        assert_eq!(
            p("mob effect 3 speed 10").unwrap().command,
            MobCommand::Effect {
                id: "minecraft:speed".into(),
                seconds: 10,
                amplifier: 0
            }
        );
        assert_eq!(
            p("mob attribute 3 max_health 40").unwrap().command,
            MobCommand::Attribute {
                id: "minecraft:max_health".into(),
                base: 40.0
            }
        );
        assert_eq!(
            p("mob look 3 1 2 3").unwrap().command,
            MobCommand::Look {
                at: [1.0, 2.0, 3.0]
            }
        );
        assert_eq!(
            p("mob mount 3 @e[type=boat,limit=1]").unwrap().command,
            MobCommand::Mount {
                vehicle: Selection::Selector("@e[type=boat,limit=1]".into())
            }
        );
        assert_eq!(p("mob dismount 3").unwrap().command, MobCommand::Dismount);
        assert!(p("mob stop 3 extra").unwrap_err().contains("unexpected"));
        assert!(p("mob move 3 1 2").is_err());
        assert!(p("mob move 3 1 2 NaN").is_err());
        assert!(p("mob dance 3").unwrap_err().contains("unknown"));
    }

    #[test]
    fn damage_takes_by_and_type_in_any_order() {
        assert_eq!(
            p("mob damage 3 4").unwrap().command,
            MobCommand::Damage {
                amount: 4.0,
                by: None,
                kind: "minecraft:generic".into()
            }
        );
        assert_eq!(
            p("mob damage @e[type=pig] 2.5 --type mob_attack --by @e[type=zombie, limit=1]")
                .unwrap()
                .command,
            MobCommand::Damage {
                amount: 2.5,
                by: Some(Selection::Selector("@e[type=zombie, limit=1]".into())),
                kind: "minecraft:mob_attack".into()
            }
        );
        assert!(p("mob damage 3 -1").is_err());
        assert!(p("mob damage 3 1 --by").is_err());
        assert!(p("mob damage 3 1 --what").is_err());
    }
}
