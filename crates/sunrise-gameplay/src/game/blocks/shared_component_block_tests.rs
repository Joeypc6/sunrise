//! A block entity type that keeps its item's shared value while the block stands and gives it back
//! to the drop and the picked item (`BlockEntity.applyImplicitComponents`,
//! `collectImplicitComponents`).
use super::loot_context_tests::with_tables_at;
use crate::game::ServerGame;
use crate::game::native_entity_refs::tests::run_fresh_cases;
use crate::game::native_guest_turn_tests::{
    add_fixture_guest, give_admitted_guest_body, open_fixture_hub,
};
use crate::game::server_side::{ServerAt, ServerTurn};
use mod_api::{DimensionKey, LevelHost, SharedComponent, Tag};
use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, Mutex},
};
use sunrise_core::prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS};
use sunrise_core::{game_mode::GameMode, geometry::Vec3, position::ChunkPos};
use sunrise_gameplay_common::game::{
    Dim, block_items::BlockItemsGameExt1 as _, mods::register_components,
};
use sunrise_items::items::ItemStack;
use sunrise_level::{
    chunk::Chunk,
    containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields},
};
use sunrise_protocol::packets::play::{PickItemFromBlock, Serverbound};
use sunrise_sim::motion::PlayerMotion;

const AT: [i32; 3] = [4, 100, 4];
const GUEST: u32 = 14;
/// Given back with `set_shared`.
const CHARGE: &str = "example:charge";
/// Given back with `set`, so the item gets a value of its own.
const GAUGE: &str = "example:gauge";
const COMPONENTS: [&str; 2] = [CHARGE, GAUGE];

struct Int(&'static str);
impl mod_api::Component for Int {
    type Value = i32;
    fn id(&self) -> &str {
        self.0
    }
    fn decode(&self, value: &Tag) -> Option<i32> {
        match value {
            Tag::Int(value) => Some(*value),
            _ => None,
        }
    }
    fn encode(&self, value: i32) -> Tag {
        Tag::Int(value)
    }
}

/// The handles of each placed block.
type Held = Arc<Mutex<HashMap<(DimensionKey, [i32; 3]), Vec<SharedComponent>>>>;

/// A pick without Ctrl builds its item from the block's handles, as the collect callback does.
struct EngineBlock(Held);
#[mod_api::sunrise_part]
impl mod_api::BlockPart for EngineBlock {
    fn clone_item_stack(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::CloneItemStackEvent<'_>,
    ) -> Option<mod_api::ItemStack> {
        if event.include_data {
            return None;
        }
        let item = mod_api::__private::item_key("minecraft:barrel").unwrap();
        let mut stack = mod_api::ItemStack::new(item, 1).unwrap();
        let level = host.level(event.dimension.key().id()).unwrap();
        let at = [event.pos.x, event.pos.y, event.pos.z];
        for shared in &self.0.lock().unwrap()[&(level.dimension(), at)] {
            if shared.id().as_str() == GAUGE {
                let value = shared.get(&Int(GAUGE)).unwrap();
                stack.set(&Int(GAUGE), value).unwrap();
            } else {
                stack.set_shared(shared.clone());
            }
        }
        Some(stack)
    }
}

struct Engines(Held);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Engines {
    fn component_types(
        &self,
        _: &mod_api::RegistrationContext,
        event: &mut mod_api::ComponentTypesEvent<'_>,
    ) {
        for id in COMPONENTS {
            event.register(mod_api::ComponentType::new(id).shared_value());
        }
    }
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let barrel = r.block_key("minecraft:barrel");
        r.block_part(barrel, EngineBlock(self.0.clone()));
        let (kept, given) = (self.0.clone(), self.0.clone());
        r.block_entity_type("engine")
            .apply_implicit_components(
                move |host: &dyn LevelHost,
                      event: &mut mod_api::ApplyImplicitComponentsEvent<'_, '_>| {
                    let ids = COMPONENTS.into_iter();
                    let shared = ids.filter_map(|id| event.components.shared(id)).collect();
                    let block = (host.dimension().unwrap(), event.pos);
                    kept.lock().unwrap().insert(block, shared);
                },
            )
            .collect_implicit_components(
                move |event: &mod_api::CollectImplicitComponentsEvent<'_>,
                      output: &mut mod_api::ImplicitComponentOutput| {
                    let block = (event.dimension.unwrap(), event.pos);
                    for shared in given.lock().unwrap()[&block].clone() {
                        if shared.id().as_str() == GAUGE {
                            output.set(GAUGE, shared.value());
                        } else {
                            output.set_shared(shared);
                        }
                    }
                },
            )
            .build();
    }
}

const TABLE: &str = r#"{"type":"minecraft:block","pools":[{"rolls":1,"entries":[
    {"type":"minecraft:item","name":"minecraft:barrel","modifier":[
        {"type":"minecraft:copy_components","source":"block_entity",
         "include":["example:charge","example:gauge"]}]}]}]}"#;

fn with_engines(test: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn, &Held)) {
    let held = Held::default();
    let entries = vec![mod_api::ModEntry::new(
        "example",
        Box::new(Engines(held.clone())),
    )];
    let prepared = crate::prepared_test_root::prepared_root(&[SERVER_INPUTS, WORLDGEN_INPUTS]);
    mod_platform::testing::with_mods(entries.into(), || {
        register_components(&prepared).unwrap();
        mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
            .unwrap();
        mod_api::__private::resolve_block_entity_types(["example:engine"], |_| Some(())).unwrap();
        let tables = [("minecraft/blocks/barrel", TABLE)];
        with_tables_at(prepared, "shared-component", &tables, |game, lp| {
            test(game, lp, &held);
        });
    });
}

fn engine(charge: i32) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:barrel", 1);
    for id in [CHARGE, GAUGE] {
        stack.data_mut().set_other(id, Some(Tag::Int(charge)));
    }
    stack
}

fn handle(stack: &ItemStack, id: &str) -> SharedComponent {
    let shared = stack.data().and_then(|data| data.shared().get(id).cloned());
    shared.unwrap_or_else(|| panic!("{id} of {stack:?}"))
}

fn read(stack: &ItemStack, id: &str) -> Option<Tag> {
    stack.data()?.value(id).map(Cow::into_owned)
}

fn place(game: &mut ServerGame<'_>, lp: &mut ServerTurn, stack: &ItemStack) {
    let barrel = game.pack.assets.registry.default_state("minecraft:barrel");
    let world = &mut lp.common.lv.world;
    world.set(AT[0], AT[1], AT[2], barrel.unwrap()).unwrap();
    let entity = ModBlockEntity::new("example:engine".into(), ModBlockEntityFields::default());
    world
        .block_entities
        .insert((AT[0], AT[1], AT[2]), BlockEntity::Mod(Box::new(entity)));
    game.apply_placed_item(lp, AT, stack, false);
}

fn by_command(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> ItemStack {
    let before = lp.common.lv.bodies.items.iter().len();
    assert!(game.run_command(lp, "setblock 4 100 4 air destroy"));
    game.flush_spill(lp);
    let drops: Vec<_> = lp.common.lv.bodies.items.iter().skip(before).collect();
    assert_eq!(drops.len(), 1);
    drops[0].1.stack.clone()
}

fn by_player(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> ItemStack {
    let mut kept = Vec::new();
    assert!(game.player_break_block(lp, AT, Some(&mut kept)).unwrap());
    assert_eq!(kept.len(), 1);
    kept.remove(0)
}

#[test]
#[ignore = "daily"]
fn a_placed_blocks_drop_and_pick_hold_the_value_its_item_shared() {
    // Component types are registered once per process.
    if run_fresh_cases(
        "game::server_side::spill::shared_component_block_tests::a_placed_blocks_drop_and_pick_hold_the_value_its_item_shared",
        "SUNRISE_SHARED_COMPONENT_BLOCK_CHILD",
        &["break_and_pick"],
    ) {
        return;
    }
    with_engines(|game, lp, held| {
        let set =
            |game: &mut ServerGame<'_>, lp: &mut ServerTurn, shared: &SharedComponent, id, to| {
                let host = &mut ServerAt { g: game, lp };
                shared.mutate(host, &Int(id), |value| *value = to).unwrap();
            };
        for destroy in [by_command, by_player] {
            let placed = engine(4);
            let hand = placed.clone();
            place(game, lp, &placed);
            drop(placed);
            let block = (lp.common.lv.dim().key(), AT);
            let handles = held.lock().unwrap()[&block].clone();
            let [charge, gauge] = &handles[..] else {
                panic!("not both values: {handles:?}");
            };
            assert!(charge.is_same(&handle(&hand, CHARGE)));
            for (shared, id) in [(charge, CHARGE), (gauge, GAUGE)] {
                set(game, lp, shared, id, 9);
                assert_eq!(read(&hand, id), Some(Tag::Int(9)));
            }

            let picked = game.picked_stack(lp, AT, true).expect("a picked item");
            let dropped = destroy(game, lp);
            for stack in [&picked, &dropped] {
                assert_eq!(&*stack.item, "minecraft:barrel");
                assert_eq!(read(stack, CHARGE), Some(Tag::Int(9)));
                assert_eq!(read(stack, GAUGE), Some(Tag::Int(9)));
                assert!(handle(stack, CHARGE).is_same(charge));
                assert!(!handle(stack, GAUGE).is_same(gauge));
            }
            set(game, lp, &handle(&dropped, CHARGE), CHARGE, 2);
            set(game, lp, gauge, GAUGE, 2);
            assert_eq!(read(&hand, CHARGE), Some(Tag::Int(2)));
            assert_eq!(read(&hand, GAUGE), Some(Tag::Int(2)));
            for stack in [&picked, &dropped] {
                assert_eq!(read(stack, CHARGE), Some(Tag::Int(2)));
                assert_eq!(read(stack, GAUGE), Some(Tag::Int(9)), "its own value");
            }
        }
    });
}

#[test]
#[ignore = "daily"]
fn blocks_at_the_same_position_of_two_dimensions_each_drop_their_own_shared_value() {
    if run_fresh_cases(
        "game::server_side::spill::shared_component_block_tests::blocks_at_the_same_position_of_two_dimensions_each_drop_their_own_shared_value",
        "SUNRISE_SHARED_COMPONENT_DIMENSION_CHILD",
        &["two_dimensions"],
    ) {
        return;
    }
    with_engines(|game, lp, held| {
        let hands = [(Dim::Overworld, engine(1)), (Dim::Nether, engine(1))];
        for (dim, hand) in &hands {
            game.set_root_dim(lp, *dim).unwrap();
            assert_eq!(lp.common.lv.dim(), *dim);
            if *dim == Dim::Nether {
                let world = &mut lp.common.lv.world;
                world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let ticks = &mut lp.common.lv.block_ticks;
                ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
            }
            place(game, lp, hand);
        }
        assert_eq!(held.lock().unwrap().len(), 2);
        for (i, (dim, hand)) in hands.iter().enumerate() {
            game.set_root_dim(lp, *dim).unwrap();
            let picked = game.picked_stack(lp, AT, true).expect("a picked item");
            let dropped = by_player(game, lp);
            for stack in [&picked, &dropped] {
                assert!(handle(stack, CHARGE).is_same(&handle(hand, CHARGE)));
                assert!(!handle(stack, CHARGE).is_same(&handle(&hands[1 - i].1, CHARGE)));
            }
        }
    });
}

fn add_creative_guest(game: &mut ServerGame<'_>, lp: &mut ServerTurn) {
    open_fixture_hub(game, lp);
    add_fixture_guest(game, GUEST);
    let body = PlayerMotion::new(game.motion, Vec3::new(3.0, 100.0, 5.0));
    give_admitted_guest_body(game, lp, GUEST, body, true);
    let lan = game.server.lan.as_ref().unwrap();
    let guest = game.server.players.by_conn_mut(lan, GUEST).unwrap();
    guest.mode_parts().set_mode(GameMode::Creative);
}

fn middle_click(game: &mut ServerGame<'_>, lp: &mut ServerTurn, include_data: bool) {
    let pick = PickItemFromBlock {
        pos: AT,
        include_data,
    };
    game.lan_guest_packet(lp, GUEST, Serverbound::PickItemFromBlock(pick));
}

fn selected_item(game: &mut ServerGame<'_>, lp: &mut ServerTurn) -> ItemStack {
    let held = game.as_player(lp, GUEST, |_, lp| {
        lp.common.pl.inventory[lp.common.pl.selected].clone()
    });
    held.flatten().expect("an item in the selected slot")
}

/// `handlePickItemFromBlock`: the copy a creative player gets holds the block's value, and
/// taking one from the block takes it from the copy, with and without Ctrl.
#[test]
#[ignore = "daily"]
fn a_creative_picks_copy_follows_the_value_the_block_shares() {
    let flag = "SUNRISE_SHARED_COMPONENT_PICK_CHILD";
    if run_fresh_cases(
        "game::server_side::spill::shared_component_block_tests::a_creative_picks_copy_follows_the_value_the_block_shares",
        flag,
        &["plain", "ctrl"],
    ) {
        return;
    }
    let ctrl = std::env::var(flag).unwrap() == "ctrl";
    with_engines(|game, lp, held| {
        place(game, lp, &engine(4));
        add_creative_guest(game, lp);
        middle_click(game, lp, ctrl);
        let copy = selected_item(game, lp);
        assert_eq!(&*copy.item, "minecraft:barrel");
        for id in [CHARGE, GAUGE] {
            assert_eq!(read(&copy, id), Some(Tag::Int(4)));
        }

        let handles = held.lock().unwrap()[&(lp.common.lv.dim().key(), AT)].clone();
        let [charge, gauge] = &handles[..] else {
            panic!("not both values: {handles:?}");
        };
        for (shared, id) in [(charge, CHARGE), (gauge, GAUGE)] {
            let host = &mut ServerAt { g: game, lp };
            shared.mutate(host, &Int(id), |value| *value -= 1).unwrap();
        }
        let copy = selected_item(game, lp);
        assert!(handle(&copy, CHARGE).is_same(charge));
        assert_eq!(read(&copy, CHARGE), Some(Tag::Int(3)));
        assert_eq!(read(&copy, GAUGE), Some(Tag::Int(4)), "its own value");
    });
}
