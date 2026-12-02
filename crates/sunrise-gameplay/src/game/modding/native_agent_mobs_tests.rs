//! The agent mod's `mob` lines (#7300 mob-control addendum) through its server half's own entry,
//! `sunrise_agent::mobs::serve`, which the owner's `sunrise_agent:req` payload reaches on the
//! integrated server: the selection the engine resolves as the owner's command would, and each
//! order's effect as the server then reports it. Each test runs in a process of its own.
use crate::game::native_guest_turn_tests::with_resident_guests;
use mod_api::{
    EntityRef, HitHost, Hooks, LivingDamagePostEvent, LivingDeathPostEvent, ModEntry, PlayerRef,
    ServerHost, prelude::*,
};
use mod_platform::testing::with_mods;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;

const MODULE: &str = "game::server_side::native_agent_mobs_tests::";

/// Runs the test's body in a fresh child process.
fn fresh(test: &str) -> bool {
    run_fresh_cases(
        &format!("{MODULE}{test}"),
        "SUNRISE_AGENT_MOBS_CHILD",
        &["mobs"],
    )
}

/// A stone floor at y 63 under guest 12, who stands in for the world's owner (on the integrated
/// server's thread the owner is a hub player too) with the owner's permission level 4.
fn world(test: impl FnOnce(&mut crate::game::ServerGame<'_>, PlayerRef)) {
    with_resident_guests(|game| {
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        set_permission(game, 4);
        let host: &dyn ServerHost = &*game;
        let owner = host.players().server_players()[0];
        assert_eq!(owner.uuid(), 12);
        test(game, owner);
    });
}

/// The stand-in owner's permission level: 4 is the owner's with cheats on, 0 without.
fn set_permission(game: &mut crate::game::ServerGame<'_>, level: u8) {
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |guest| guest.permission = level);
}

fn mob(
    game: &mut crate::game::ServerGame<'_>,
    owner: PlayerRef,
    line: &str,
) -> Result<Value, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    sunrise_agent::mobs::serve(game, owner, &words)
}

fn summon(game: &mut crate::game::ServerGame<'_>, kind: &str, at: [f64; 3]) -> EntityRef {
    let level = game.level(game.dim.id()).unwrap();
    game.level_summon(level, kind, at, Default::default())
        .unwrap()
        .unwrap()
}

fn ids(reply: &Value) -> Vec<u64> {
    reply["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap())
        .collect()
}

fn ticks(game: &mut crate::game::ServerGame<'_>, n: usize) {
    for _ in 0..n {
        game.tick_server(false).unwrap();
    }
}

/// `mob move` paths the mob to the spot: it stands there within a block afterwards.
#[test]
#[ignore = "daily"]
fn mob_move_reaches_the_spot() {
    if fresh("mob_move_reaches_the_spot") {
        return;
    }
    world(|game, owner| {
        let cow = summon(game, "minecraft:cow", [3.5, 64.0, 3.5]);
        // `PathNavigation.canUpdatePath`: a ground mob paths once it stands on the floor.
        ticks(game, 5);
        let reply = mob(
            game,
            owner,
            &format!("mob move {} 9.5 64 9.5 1.2", cow.id()),
        )
        .unwrap();
        assert_eq!(ids(&reply), [u64::from(cow.id())], "{reply}");
        let mut reached = false;
        for _ in 0..200 {
            ticks(game, 1);
            let at = cow.position(&*game).unwrap();
            if (at[0] - 9.5).abs() <= 1.0 && (at[2] - 9.5).abs() <= 1.0 {
                reached = true;
                break;
            }
        }
        assert!(reached, "the cow is at {:?}", cow.position(&*game));
    });
}

/// `mob attack` sets the target and the aggressive flag the server reports for the mob.
#[test]
#[ignore = "daily"]
fn mob_attack_sets_the_target_the_server_reports() {
    if fresh("mob_attack_sets_the_target_the_server_reports") {
        return;
    }
    world(|game, owner| {
        let zombie = summon(game, "minecraft:zombie", [3.5, 64.0, 3.5]);
        let pig = summon(game, "minecraft:pig", [8.5, 64.0, 8.5]);
        let reply = mob(
            game,
            owner,
            &format!("mob attack {} {}", zombie.id(), pig.id()),
        )
        .unwrap();
        assert_eq!(ids(&reply), [u64::from(zombie.id())], "{reply}");
        let host: &dyn ServerHost = &*game;
        let as_mob = host.mob(zombie).unwrap();
        assert_eq!(as_mob.target(host).map(|t| t.entity()), Some(pig));
        assert_eq!(as_mob.is_aggressive(host), Some(true));
        // A target that is not living is refused before anything changes.
        let err = mob(game, owner, &format!("mob attack {} 999999", zombie.id())).unwrap_err();
        assert!(err.contains("no ENTITY"), "{err}");
    });
}

/// `mob freeze on` turns the mob's AI off: it holds its position for 40 ticks though it was
/// told to move; `off` gives it back.
#[test]
#[ignore = "daily"]
fn mob_freeze_holds_the_position_across_40_ticks() {
    if fresh("mob_freeze_holds_the_position_across_40_ticks") {
        return;
    }
    world(|game, owner| {
        let cow = summon(game, "minecraft:cow", [3.5, 64.0, 3.5]);
        ticks(game, 5);
        let id = cow.id();
        mob(game, owner, &format!("mob freeze {id} on")).unwrap();
        let host: &dyn ServerHost = &*game;
        assert_eq!(host.mob(cow).unwrap().no_ai(host), Some(true));
        let before = cow.position(&*game).unwrap();
        let _ = mob(game, owner, &format!("mob move {id} 12.5 64 12.5 1.5")).unwrap();
        ticks(game, 40);
        assert_eq!(cow.position(&*game).unwrap(), before);
        mob(game, owner, &format!("mob freeze {id} off")).unwrap();
        let host: &dyn ServerHost = &*game;
        assert_eq!(host.mob(cow).unwrap().no_ai(host), Some(false));
    });
}

/// `mob kill` kills the mob once: one `living_death_post`, and the id is reported dead after.
#[test]
#[ignore = "daily"]
fn mob_kill_fires_the_death_event_once() {
    if fresh("mob_kill_fires_the_death_event_once") {
        return;
    }
    struct Deaths(Arc<Mutex<Vec<u32>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Deaths {
        fn living_death_post(&self, _: &mut dyn ServerHost, event: &mut LivingDeathPostEvent<'_>) {
            self.0.lock().unwrap().push(event.entity);
        }
    }
    let deaths = Arc::new(Mutex::new(Vec::new()));
    with_mods(
        vec![ModEntry::new("deaths", Box::new(Deaths(deaths.clone())))].into(),
        || {
            world(|game, owner| {
                let pig = summon(game, "minecraft:pig", [3.5, 64.0, 3.5]);
                let id = pig.id();
                let reply = mob(game, owner, &format!("mob kill {id}")).unwrap();
                assert_eq!(ids(&reply), [u64::from(id)], "{reply}");
                ticks(game, 30);
                assert_eq!(deaths.lock().unwrap().as_slice(), [id]);
                let again = mob(game, owner, &format!("mob kill {id}")).unwrap();
                assert!(ids(&again).is_empty(), "{again}");
                assert_eq!(again["skipped"].as_array().unwrap().len(), 1, "{again}");
                ticks(game, 5);
                assert_eq!(deaths.lock().unwrap().len(), 1);
                // Without cheats, `mob kill` is refused as `/kill` is.
                set_permission(game, 0);
                let pig = summon(game, "minecraft:pig", [5.5, 64.0, 5.5]);
                let err = mob(game, owner, &format!("mob kill {}", pig.id())).unwrap_err();
                assert!(err.contains("cheats"), "{err}");
            })
        },
    );
}

/// The selection is the entity argument the owner would type: a vanilla selector resolved
/// with the owner's permission from the owner's position, in selector order.
#[test]
#[ignore = "daily"]
fn a_selector_resolves_as_the_owners_command_would() {
    if fresh("a_selector_resolves_as_the_owners_command_would") {
        return;
    }
    world(|game, owner| {
        let far = summon(game, "minecraft:zombie", [12.5, 64.0, 12.5]);
        let near = summon(game, "minecraft:zombie", [2.5, 64.0, 2.5]);
        let cow = summon(game, "minecraft:cow", [4.5, 64.0, 4.5]);
        let host: &mut dyn ServerHost = &mut *game;
        let mut zombies = host
            .select_entities(owner, "@e[type=minecraft:zombie]")
            .unwrap();
        zombies.sort_by_key(|e| e.id());
        let mut expected = vec![far, near];
        expected.sort_by_key(|e| e.id());
        assert_eq!(zombies, expected);
        assert_eq!(
            host.select_entities(owner, "@e[type=minecraft:zombie,limit=1,sort=nearest]")
                .unwrap(),
            [near]
        );
        assert_eq!(
            host.select_entities(owner, "@e[type=minecraft:cow, distance=..16]")
                .unwrap(),
            [cow]
        );
        assert!(host.select_entities(owner, "@e[type=").is_err());
        assert!(
            host.select_entities(owner, "@e[type=minecraft:cow] extra")
                .is_err()
        );
        assert!(
            host.select_entities(owner, "@e[type=minecraft:wolf]")
                .is_err(),
            "nothing selected is the command's error"
        );
        let reply = mob(
            game,
            owner,
            "mob select @e[type=minecraft:zombie,limit=1,sort=nearest]",
        )
        .unwrap();
        assert_eq!(ids(&reply), [u64::from(near.id())], "{reply}");
        // Without cheats the owner may not use `@` selectors, as in a command.
        set_permission(game, 0);
        let host: &mut dyn ServerHost = &mut *game;
        assert!(host.select_entities(owner, "@e").is_err());
    });
}

/// `mob damage --by --type` hurts through the normal path with the source /damage builds: the
/// type, and the entity as both the direct and the causing one.
#[test]
#[ignore = "daily"]
fn sourced_damage_hurts_with_the_source_damage_builds() {
    if fresh("sourced_damage_hurts_with_the_source_damage_builds") {
        return;
    }
    type Hurt = (i32, String, i32, i32);
    struct Hurts(Arc<Mutex<Vec<Hurt>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Hurts {
        fn living_damage_post(&self, _: &mut dyn HitHost, event: &mut LivingDamagePostEvent<'_>) {
            self.0.lock().unwrap().push((
                event.entity,
                event.source.damage_type.to_owned(),
                event.source.direct,
                event.source.causing,
            ));
        }
    }
    let hurts = Arc::new(Mutex::new(Vec::new()));
    with_mods(
        vec![ModEntry::new("hurts", Box::new(Hurts(hurts.clone())))].into(),
        || {
            world(|game, owner| {
                let zombie = summon(game, "minecraft:zombie", [3.5, 64.0, 3.5]);
                let pig = summon(game, "minecraft:pig", [6.5, 64.0, 6.5]);
                let before = game.living(pig).unwrap().health(&*game).unwrap();
                let reply = mob(
                    game,
                    owner,
                    &format!(
                        "mob damage {} 3 --by {} --type mob_attack",
                        pig.id(),
                        zombie.id()
                    ),
                )
                .unwrap();
                assert_eq!(ids(&reply), [u64::from(pig.id())], "{reply}");
                let after = game.living(pig).unwrap().health(&*game).unwrap();
                assert_eq!(before - after, 3.0);
                let zombie_id = zombie.id() as i32;
                assert_eq!(
                    hurts.lock().unwrap().as_slice(),
                    [(
                        pig.id() as i32,
                        "minecraft:mob_attack".to_owned(),
                        zombie_id,
                        zombie_id
                    )]
                );
            })
        },
    );
}
