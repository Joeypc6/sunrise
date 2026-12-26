//! `OldMinecartBehavior.pushAndPickupEntities` through the entity walk. The expected motions are a vanilla 26.3 server's.
use super::*;
use crate::game::{ServerGame, native_entity_refs::tests::with_resident_game};

/// A straight north-south track through the chunk's corner column.
fn lay_track(game: &ServerGame<'_>, lp: &mut ServerTurn) {
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    let rail = registry.default_state("minecraft:rail").unwrap();
    for z in -8..10 {
        lp.common.lv.world.set(0, 199, z, stone).unwrap();
        lp.common.lv.world.set(0, 200, z, rail).unwrap();
    }
}

/// Summon a minecart on the track at `z` with the entity data `nbt`.
fn summon_cart(game: &mut ServerGame<'_>, lp: &mut ServerTurn, z: f64, nbt: &str) -> EntityKey {
    let at = [0.5, 200.0625, z];
    game.summon_with_nbt(lp, "minecraft:minecart", at, nbt)
        .unwrap()
        .expect("summon the minecart");
    let carts = &lp.common.lv.bodies.carts;
    carts.iter().last().expect("the summoned minecart").0
}

/// Whether the cart meets mobs is decided once, by its speed before any push: an empty minecart too slow for that when it bumps into one carrying a pig is sped up by the other cart in tick 6, and the pig does not slow it down again in the same pass.
#[test]
#[ignore = "daily"]
fn a_cart_sped_up_by_the_cart_it_pushes_does_not_meet_its_passenger() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            lay_track(game, lp);
            let pig = r#"{Passengers:[{id:"minecraft:pig",NoAI:1b}]}"#;
            let carrying = summon_cart(game, lp, 1.5, pig);
            let empty = summon_cart(game, lp, -0.5, "{Motion:[0d,0d,0.3d]}");
            for (tick, carrying_z, empty_z) in [
                (1, 0.0, 0.288),
                (2, 0.0, 0.27647999999999995),
                (3, 0.0, 0.2154207992549419),
                (4, 0.15174309015256787, 0.05249139345016983),
                (5, 0.20263428403601705, 0.08751375887759198),
                (6, 0.22734633905821297, 0.11590116858946381),
                (7, 0.22666430004103832, 0.11126512184588526),
                (8, 0.22598430714091522, 0.10681451697204984),
            ] {
                game.tick_entities_walk(lp, true).unwrap();
                assert_eq!(
                    [cart_velocity(lp, carrying).z, cart_velocity(lp, empty).z],
                    [carrying_z, empty_z],
                    "tick {tick}"
                );
            }
        });
    });
}
