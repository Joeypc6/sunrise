//! A content mod's arrow type (the `minecraft:arrow` template) through the game's own entry
//! points: a player's bow and crossbow and a dispenser shoot it from its item, `/summon`
//! makes it, it flies and hits with its own base damage, saves and loads with its chunk
//! under its id, and a player picks it up as its item. Each test runs in its own process:
//! the arrow types are registered once per process.
use crate::game::creatures::loaded_arrow_shot_tests::with_game;
use std::collections::{HashMap, HashSet};
use sunrise_core::{nbt::Tag, position::BlockPos};
use sunrise_gameplay::game::ServerGame;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    entities::arrows::Pickup,
    projectiles::{Projectile, ProjectileKind},
};

/// Runs `test` in a process of its own over [`with_game`]'s world (a stone floor at y 199,
/// a still pig at 13.5 200 2.5), with the arrow type `ruby:dart` shot as `ruby:shaft`
/// (base damage 3.5) and the shaft in `#minecraft:arrows` beside vanilla's three arrows.
fn with_mod_arrow(test: &str, body: impl FnOnce(&mut ServerGame<'_>)) {
    sunrise_gameplay_common::game::in_own_process(
        &format!("cut_layout::game::creatures::mod_arrow_tests::{test}"),
        || {
            assert!(sunrise_sim::projectiles::register_arrow_types([(
                "ruby:dart".into(),
                "ruby:shaft".into(),
                3.5
            )]));
            assert!(sunrise_sim::lan::tracking::register_templates([(
                "ruby:dart".into(),
                "minecraft:arrow".into()
            )]));
            with_game(|game| {
                let arrows = [
                    "minecraft:arrow",
                    "minecraft:spectral_arrow",
                    "minecraft:tipped_arrow",
                    "ruby:shaft",
                ]
                .map(str::to_owned)
                .to_vec();
                let items = game.items().with_tags(
                    None,
                    Some(HashMap::from([("minecraft:arrows".to_owned(), arrows)])),
                );
                game.server_items = Some(std::sync::Arc::new(items));
                body(game);
            });
        },
    );
}

fn base_damage(p: &Projectile) -> f64 {
    match p.kind {
        ProjectileKind::Arrow { base_damage, .. } => base_damage,
        _ => f64::NAN,
    }
}

/// The one projectile in the world.
fn only_projectile<'g>(game: &'g ServerGame<'_>) -> &'g Projectile {
    let [p] = &game.creatures.projectiles[..] else {
        panic!("one projectile, not {}", game.creatures.projectiles.len());
    };
    p
}

/// `BowItem.releaseUsing` through `ProjectileWeaponItem.createProjectile`: the drawn
/// `ruby:shaft` is an `ArrowItem`, whose `createArrow` makes the mod's own arrow, carrying
/// one shaft; `AbstractArrow.setOwner` makes a survival player's arrow `ALLOWED` to pick
/// up, and `useAmmo` takes one shaft of the four. Before, the bow shot a `minecraft:arrow`
/// with vanilla's base damage of 2.
#[test]
#[ignore = "daily"]
fn a_bow_shoots_a_mod_arrow_item_as_its_own_type_with_its_base_damage() {
    with_mod_arrow(
        "a_bow_shoots_a_mod_arrow_item_as_its_own_type_with_its_base_damage",
        |game| {
            game.creative = false;
            *game.held_mut() = Some(ItemStack::new("minecraft:bow", 1));
            game.inventory[9] = Some(ItemStack::new("ruby:shaft", 4));
            let bow = game.held().unwrap().clone();
            game.release_bow(&bow, 20);
            let arrow = only_projectile(game);
            assert_eq!(arrow.entity_type(), "ruby:dart");
            assert_eq!(base_damage(arrow), 3.5);
            let state = arrow.arrow.as_ref().unwrap();
            assert_eq!(state.pickup, Pickup::Allowed);
            assert_eq!(
                (&*state.pickup_item.item, state.pickup_item.count),
                ("ruby:shaft", 1)
            );
            assert_eq!(
                game.inventory[9].as_ref().map(|s| (&*s.item, s.count)),
                Some(("ruby:shaft", 3))
            );
        },
    );
}

/// `CrossbowItem.performShooting` shoots the charged `ruby:shaft` through
/// `ProjectileWeaponItem.createProjectile`'s `createArrow`: the mod's own arrow with its
/// base damage, fired from the crossbow, with the crossbow's hit sound. Before, a
/// `minecraft:arrow` with base damage 2.
#[test]
#[ignore = "daily"]
fn a_crossbow_shoots_its_charged_mod_arrow_item_as_its_own_type() {
    with_mod_arrow(
        "a_crossbow_shoots_its_charged_mod_arrow_item_as_its_own_type",
        |game| {
            let mut crossbow = ItemStack::new("minecraft:crossbow", 1);
            crossbow.data_mut().charged = vec![ItemStack::new("ruby:shaft", 1)];
            *game.held_mut() = Some(crossbow);
            game.shoot_crossbow();
            let arrow = only_projectile(game);
            assert_eq!(arrow.entity_type(), "ruby:dart");
            assert_eq!(base_damage(arrow), 3.5);
            let state = arrow.arrow.as_ref().unwrap();
            assert_eq!(&*state.pickup_item.item, "ruby:shaft");
            assert!(state.crossbow_hit_sound);
            assert_eq!(
                state.fired_from_weapon.as_ref().map(|w| &*w.item),
                Some("minecraft:crossbow")
            );
        },
    );
}

/// `ProjectileDispenseBehavior` with the arrow item's `asProjectile`: the dispensed shaft
/// is the mod's arrow, `ALLOWED` to pick up and carrying the shaft. Before, a dispenser
/// dropped the shaft as an item.
#[test]
#[ignore = "daily"]
fn a_dispenser_shoots_a_mod_arrow_item_as_its_own_type() {
    with_mod_arrow(
        "a_dispenser_shoots_a_mod_arrow_item_as_its_own_type",
        |game| {
            assert!(game.run_command("setblock 5 200 5 minecraft:dispenser[facing=east]"));
            game.world
                .block_entities
                .get_mut(&(5, 200, 5))
                .unwrap()
                .slots_mut()[0] = Some(ItemStack::new("ruby:shaft", 1));
            game.dispense_from(BlockPos::new(5, 200, 5), game.world.block(5, 200, 5))
                .unwrap();
            let arrow = only_projectile(game);
            assert_eq!(arrow.entity_type(), "ruby:dart");
            assert_eq!(base_damage(arrow), 3.5);
            let state = arrow.arrow.as_ref().unwrap();
            assert_eq!(state.pickup, Pickup::Allowed);
            assert_eq!(
                (&*state.pickup_item.item, state.pickup_item.count),
                ("ruby:shaft", 1)
            );
            assert!(game.dropped.is_empty(), "the shaft is shot, not dropped");
        },
    );
}

/// `/summon ruby:dart` makes the mod's arrow (`AbstractArrow.readAdditionalSaveData`
/// with no `pickup` or `damage`: `DISALLOWED`, the type's base damage, its item as
/// `getDefaultPickupItem`). Shot at the still pig two blocks a tick, it hits on its first
/// tick: `AbstractArrow.onHitEntity` deals `ceil(speed 2 * base damage 3.5)` = 7 of the
/// pig's 10 health (vanilla's own arrow would deal `ceil(2 * 2)` = 4). Before, the
/// summon failed.
#[test]
#[ignore = "daily"]
fn a_summoned_mod_arrow_flies_and_hits_with_its_own_base_damage() {
    with_mod_arrow(
        "a_summoned_mod_arrow_flies_and_hits_with_its_own_base_damage",
        |game| {
            assert!(
                game.run_command(
                    "summon ruby:dart 11.5 200.5 2.5 {NoGravity:1b,Motion:[2d,0d,0d]}"
                )
            );
            let arrow = only_projectile(game);
            assert_eq!(arrow.entity_type(), "ruby:dart");
            assert_eq!(base_damage(arrow), 3.5);
            let state = arrow.arrow.as_ref().unwrap();
            assert_eq!(state.pickup, Pickup::Disallowed);
            assert_eq!(&*state.pickup_item.item, "ruby:shaft");
            game.tick_projectiles().unwrap();
            let pig = game
                .mobs
                .iter()
                .find(|m| game.persist.uuid_of(m.id) == Some([114, 0, 0, 99]))
                .unwrap();
            assert_eq!(pig.health, 3.0);
        },
    );
}

/// The mod's arrow saves with its chunk under its own id with its base damage
/// (`AbstractArrow.addAdditionalSaveData`'s `damage`), loads back as the same type from
/// the chunk's entity records, and a survival player touching it while it is in the
/// ground (`AbstractArrow.playerTouch`, `ALLOWED`) takes its item, the shaft. Before, the
/// summon failed, and a saved `ruby:dart` loaded as nothing.
#[test]
#[ignore = "daily"]
fn a_mod_arrow_saves_and_loads_under_its_id_and_is_picked_up_as_its_item() {
    with_mod_arrow(
        "a_mod_arrow_saves_and_loads_under_its_id_and_is_picked_up_as_its_item",
        |game| {
            const UUID: [i32; 4] = [114, 0, 0, 7];
            assert!(game.run_command(
                "summon ruby:dart 2.5 200 2.5 {UUID:[I;114,0,0,7],NoGravity:1b,Motion:[0d,0d,0d],pickup:1b,inGround:1b}"
            ));
            let id = only_projectile(game).id;
            let keys = HashSet::from([(0, 0)]);
            let (_, tag) = game.save_projectile(0, &keys).unwrap();
            assert_eq!(tag.get("id"), Some(&Tag::String("ruby:dart".into())));
            assert_eq!(tag.get("damage"), Some(&Tag::Double(3.5f64.to_bits())));
            assert!(game.kill_target(Target::Projectile(id)));
            assert!(game.creatures.projectiles.is_empty());
            game.world.queue_entity_nbt((0, 0), vec![tag]);
            game.spawn_loaded_entities();
            let arrow = only_projectile(game);
            assert_eq!(game.persist.uuid_of(arrow.id), Some(UUID));
            assert_eq!(arrow.entity_type(), "ruby:dart");
            assert_eq!(base_damage(arrow), 3.5);
            let state = arrow.arrow.as_ref().unwrap();
            assert_eq!(state.pickup, Pickup::Allowed);
            assert!(state.in_ground);
            game.creative = false;
            game.touch_arrows();
            assert!(game.creatures.projectiles.is_empty(), "the arrow is taken");
            let taken: Vec<_> = game
                .inventory
                .iter()
                .flatten()
                .map(|s| (&*s.item, s.count))
                .collect();
            assert_eq!(taken, [("ruby:shaft", 1)]);
        },
    );
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
