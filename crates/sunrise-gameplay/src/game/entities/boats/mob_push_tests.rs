//! `LivingEntity.pushEntities` on carts and boats through the entity walk. The expected motions are a vanilla 26.3 server's.
use super::*;
use crate::game::{
    ServerGame, native_entity_refs::tests::with_resident_game, server_side::ServerTurn,
};

const STILL: &str = "NoAI:1b,NoGravity:1b";

/// Run `test` over a straight north-south track through the chunk's corner column.
fn on_track(test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn)) {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            for z in -8..10 {
                set_block(game, lp, [0, 199, z], "minecraft:stone");
                set_block(game, lp, [0, 200, z], "minecraft:rail");
            }
            test(game, lp);
        });
    });
}

fn set_block(game: &ServerGame<'_>, lp: &mut ServerTurn, [x, y, z]: [i32; 3], block: &str) {
    let state = game.pack.assets.registry.default_state(block).unwrap();
    lp.common.lv.world.set(x, y, z, state).unwrap();
}

fn summon(
    game: &mut ServerGame<'_>,
    lp: &mut ServerTurn,
    kind: &str,
    z: f64,
    nbt: &str,
) -> EntityKey {
    let kind = format!("minecraft:{kind}");
    let target = game
        .summon_with_nbt(lp, &kind, [0.5, 200.0625, z], &format!("{{{nbt}}}"))
        .unwrap()
        .expect("summon the entity");
    vehicle_key(lp, target.entity_id().unwrap()).unwrap()
}

fn kill_pigs(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    let kill = "kill @e[type=minecraft:pig]";
    assert!(game.as_console(lp, |g, lp| g.run_command(lp, kill)));
}

/// One tick of the entities, the cart pushes first as in the level's tick.
fn tick(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    game.push_carts(lp);
    game.tick_entities_walk(lp, true).unwrap();
}

/// The place and motion of `key` along the track.
fn along(lp: &ServerTurn, key: EntityKey) -> [f64; 2] {
    let base = lp.common.lv.store.base(key).unwrap();
    [base.position().z, base.velocity.z]
}

fn motion(lp: &ServerTurn, key: EntityKey) -> f64 {
    along(lp, key)[1]
}

fn riders(lp: &ServerTurn, key: EntityKey) -> Vec<ServerOccupant> {
    let riding = lp.common.lv.store.riding();
    riding.passengers_of(ServerOccupant::Entity(key)).to_vec()
}

/// A pig killed after its first push goes on pushing the cart, and the cart rolls as far as vanilla's.
#[test]
#[ignore = "daily"]
fn a_dying_mob_keeps_pushing_a_cart() {
    on_track(|game, lp| {
        summon(game, lp, "pig", 1.9, "NoAI:1b");
        let cart = summon(game, lp, "minecart", 1.1, "");
        tick(game, lp);
        assert_eq!(along(lp, cart), [1.049999999254942, -0.04800000071525574]);
        kill_pigs(game, lp);
        tick(game, lp);
        assert_eq!(along(lp, cart), [0.9519999977946283, -0.09408000140190123]);
        for _ in 0..25 {
            tick(game, lp);
        }
        assert_eq!(along(lp, cart), [-0.5523469465718277, -0.03390612362724293]);
    });
}

/// A dying pig still gets quarter recoil from pushing a still cart, but a moving cart neither pushes nor picks it up.
#[test]
#[ignore = "daily"]
fn a_dying_mob_is_not_pushed_or_picked_up_by_a_cart() {
    on_track(|game, lp| {
        let pig = summon(game, lp, "pig", 1.6, "NoAI:1b");
        let cart = summon(game, lp, "minecart", 1.1, "");
        kill_pigs(game, lp);
        for (motion_after, pig_motion) in [
            (-0.04800000071525574, 0.012500000186264515),
            (-0.09408000140190123, 0.02500000037252903),
            (-0.1383168020610809, 0.037500000558793545),
            (-0.1807841306938934, 0.05000000074505806),
            (-0.17355276546613765, 0.05000000074505806),
        ] {
            tick(game, lp);
            assert_eq!(motion(lp, cart), motion_after);
            assert_eq!(along(lp, pig), [1.6, pig_motion]);
        }
    });
    for dying in [true, false] {
        on_track(|game, lp| {
            let cart = summon(game, lp, "minecart", 0.5, "Motion:[0d,0d,0.2d]");
            let pig = summon(game, lp, "pig", 1.7, "NoAI:1b");
            if dying {
                kill_pigs(game, lp);
            }
            tick(game, lp);
            assert_eq!(riders(lp, cart).is_empty(), dying);
            assert_eq!(motion(lp, cart), 0.192);
            assert_eq!(motion(lp, pig), 0.0);
        });
    }
}

/// `tickDeath` removes a mob before its 20th push: a cart held at a wall is pushed on 19 ticks.
#[test]
#[ignore = "daily"]
fn a_dying_mob_pushes_a_cart_on_nineteen_ticks() {
    on_track(|game, lp| {
        set_block(game, lp, [0, 200, 0], "minecraft:stone");
        summon(game, lp, "pig", 2.3, "NoAI:1b");
        let cart = summon(game, lp, "minecart", 1.5, "");
        kill_pigs(game, lp);
        for at in 1..=23 {
            game.push_carts(lp);
            assert_eq!(motion(lp, cart) < 0.0, at <= 19, "tick {at}");
            game.tick_entities_walk(lp, true).unwrap();
            assert_eq!(motion(lp, cart), 0.0, "tick {at}");
        }
    });
}

/// A dying pig pushes the boat at a wall on 19 ticks, never boards it and is not pushed back.
#[test]
#[ignore = "daily"]
fn a_dying_mob_keeps_pushing_a_boat() {
    on_track(|game, lp| {
        set_block(game, lp, [0, 200, 0], "minecraft:stone");
        let boat = summon(game, lp, "oak_boat", 1.7, STILL);
        let pig = summon(game, lp, "pig", 2.5, "NoAI:1b");
        kill_pigs(game, lp);
        for at in 1..=23 {
            tick(game, lp);
            let expected = match at {
                1 => -0.044721360216395986,
                2..=19 => -0.04506939161488613,
                _ => 0.0,
            };
            assert_eq!(motion(lp, boat), expected, "tick {at}");
            assert_eq!(riders(lp, boat), []);
            if at <= 19 {
                assert_eq!(along(lp, pig), [2.5, 0.0], "tick {at}");
            }
        }
    });
}

/// A pig that ticks before the boat pushes it first and boards in the boat's own tick; the boat glides to rest with it.
#[test]
#[ignore = "daily"]
fn a_mob_that_ticks_before_a_boat_pushes_it_before_it_boards() {
    on_track(|game, lp| {
        let pig = summon(game, lp, "pig", 1.9, "NoAI:1b");
        let boat = summon(game, lp, "oak_boat", 1.6, "");
        for expected in [
            [1.5753524851979273, -0.024647514802072883],
            [1.5531697224637042, -0.02218276273422305],
            [1.5398600642942921, -0.013309658169412106],
            [1.531874269075318, -0.007985795218974242],
            [1.5270827917535372, -0.00479147732178074],
            [1.524207905246231, -0.0028748865073061655],
            [1.5224829732733047, -0.0017249319729263348],
            [1.5214480140484234, -0.001034959224881384],
        ] {
            tick(game, lp);
            assert_eq!(along(lp, boat), expected);
            assert_eq!(riders(lp, boat), [ServerOccupant::Entity(pig)]);
            assert_eq!(along(lp, pig), [expected[0], 0.0]);
        }
    });
}

/// A boat that ticks before the pig takes it aboard at once and is never pushed.
#[test]
#[ignore = "daily"]
fn a_boat_that_ticks_before_a_mob_boards_it_without_a_push() {
    on_track(|game, lp| {
        let boat = summon(game, lp, "oak_boat", 1.6, "");
        let pig = summon(game, lp, "pig", 1.9, "NoAI:1b");
        for _ in 0..3 {
            tick(game, lp);
            assert_eq!(along(lp, boat), [1.6, 0.0]);
            assert_eq!(riders(lp, boat), [ServerOccupant::Entity(pig)]);
        }
    });
}

/// A golem that no boat seats is pushed in the boat's tick and pushes back in its own, in the order they tick.
#[test]
#[ignore = "daily"]
fn a_mob_too_wide_for_a_boat_pushes_it_in_its_own_turn() {
    let runs = [
        (
            true,
            [
                -0.09500000022351741,
                -0.18049999815970652,
                -0.16244999404028057,
            ],
            [
                0.10000000149011613,
                0.20000000298023224,
                0.20000000298023224,
            ],
        ),
        (
            false,
            [
                -0.10000000149011615,
                -0.1399999997019768,
                -0.17599999713897707,
            ],
            [0.10000000149011615, 0.15000000223517423, 0.2000000029802323],
        ),
    ];
    for (golem_first, boat_motions, golem_motions) in runs {
        on_track(|game, lp| {
            let early = golem_first.then(|| summon(game, lp, "iron_golem", 2.4, "NoAI:1b"));
            let boat = summon(game, lp, "oak_boat", 1.1, "NoGravity:1b");
            let golem = early.unwrap_or_else(|| summon(game, lp, "iron_golem", 2.4, "NoAI:1b"));
            for (b, g) in boat_motions.into_iter().zip(golem_motions) {
                tick(game, lp);
                assert_eq!([motion(lp, boat), motion(lp, golem)], [b, g]);
            }
        });
    }
}

/// Bats and vexes push no boat and neither does a mob whose team forbids collisions; a zombie in the same place does.
#[test]
#[ignore = "daily"]
fn bats_vexes_and_teams_without_collisions_push_no_boat() {
    let push = |kind: &str, calm: bool| {
        let mut out = 0.0;
        on_track(|game, lp| {
            summon(game, lp, kind, 1.9, STILL);
            let boat = summon(game, lp, "oak_chest_boat", 1.1, "NoGravity:1b");
            if calm {
                for command in [
                    "team add calm".to_owned(),
                    "team modify calm collisionRule never".to_owned(),
                    format!("team join calm @e[type=minecraft:{kind}]"),
                ] {
                    assert!(game.as_console(lp, |g, lp| g.run_command(lp, &command)));
                }
            }
            tick(game, lp);
            out = motion(lp, boat);
        });
        out
    };
    assert_eq!(push("zombie", false), -0.040249223128516066);
    for (kind, calm) in [("zombie", true), ("bat", false), ("vex", false)] {
        assert_eq!(push(kind, calm), 0.0, "{kind}");
    }
}

/// A moving golem pushes a boat after travel, so recoil does not alter the same tick's move.
#[test]
#[ignore = "daily"]
fn a_moving_mob_pushes_a_boat_from_its_moved_position() {
    on_track(|game, lp| {
        for z in -1..=3 {
            set_block(game, lp, [0, 200, z], "minecraft:air");
        }
        let golem_id = game
            .summon_with_nbt(
                lp,
                "minecraft:iron_golem",
                [0.5, 200.0, 0.5],
                "{Motion:[0.0d,0.0d,-0.2d]}",
            )
            .unwrap()
            .unwrap()
            .entity_id()
            .unwrap();
        let golem = vehicle_key(lp, golem_id).unwrap();
        let boat_id = game
            .summon_with_nbt(
                lp,
                "minecraft:oak_boat",
                [0.5, 200.0625, 1.55],
                "{NoGravity:1b}",
            )
            .unwrap()
            .unwrap()
            .entity_id()
            .unwrap();
        let boat = vehicle_key(lp, boat_id).unwrap();
        tick(game, lp);
        assert_eq!(along(lp, golem), [0.3, -0.2820000067353249]);
        assert_eq!(motion(lp, boat), 0.0950000002235174);
    });
}
