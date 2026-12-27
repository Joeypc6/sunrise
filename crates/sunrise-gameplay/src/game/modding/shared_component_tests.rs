//! A component registered with `shared_value`, through real inventories of LAN guests.
use crate::game::native_guest_turn_tests::{add_fixture_guest_listening, with_guests};
use crate::game::server_side::{ServerAt, ServerAtRef, players::ServerPlayers};
use mod_api::{HostTransaction, ItemPlace, ItemStack, PlayerRef, ServerHost, Tag};
use sunrise_protocol::packets::play::Clientbound;

const GUEST: u32 = 14;
const CHARGE: &str = "test:charge";

struct Charge;
impl mod_api::Component for Charge {
    type Value = i32;
    fn id(&self) -> &str {
        CHARGE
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

/// Run a guest's tick sync and take the inventory slots it was sent.
fn sent(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    rx: &std::sync::mpsc::Receiver<sunrise_sim::lan::Out>,
) -> Vec<i16> {
    let level = lp.lv.hub_level();
    let hub = &mut game.server.lan.as_mut().unwrap().hub;
    let mut players = ServerPlayers::new(&mut game.server.players, &mut lp.common.pl, &mut lp.pl);
    hub.sync_guest_after_tick(level, GUEST, &mut players);
    rx.try_iter()
        .flat_map(|out| match out {
            sunrise_sim::lan::Out::Packet(body) => vec![body],
            sunrise_sim::lan::Out::Packets(bodies) => bodies,
            _ => Vec::new(),
        })
        .filter_map(|body| {
            let mut reader = sunrise_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            match Clientbound::decode(id, reader.rest()) {
                Ok(Clientbound::ContainerSetSlot(set)) => Some(set.slot),
                _ => None,
            }
        })
        .collect()
}

fn charge(host: &ServerAtRef<'_, '_>, player: PlayerRef, slot: u32) -> Option<i32> {
    player.with_inventory(host, |view| view.get(slot)?.get(&Charge))?
}

/// A mod changes the value through the slot's handle: every stack sharing it reads the change,
/// and no slot is sent until the component is set anew.
#[test]
#[ignore = "daily"]
fn a_mod_changes_a_shared_value_in_place_and_sends_no_slot_until_it_is_set_anew() {
    mod_api::testing::with_shared_components(&[CHARGE], || {
        with_guests(|game| {
            let rx = add_fixture_guest_listening(game, GUEST);
            game.with_turn(|game, lp| {
                let player = mod_api::Players::server_players(&ServerAtRef { g: game, lp })
                    .into_iter()
                    .find(|player| player.uuid() == u128::from(GUEST))
                    .unwrap();
                let key = mod_api::__private::item_key("minecraft:stone").unwrap();
                let mut stack = ItemStack::new(key, 5).unwrap();
                stack.set(&Charge, 1).unwrap();
                sent(game, lp, &rx);
                for slot in [10, 11] {
                    let mut host = ServerAt { g: game, lp };
                    player
                        .set_inventory_slot(&mut host, slot, Some(stack.clone()))
                        .unwrap();
                }
                assert_eq!(sent(game, lp, &rx), [10, 11]);

                let read = ServerAtRef { g: game, lp };
                let shared = player
                    .with_inventory(&read, |view| view.get(10)?.shared(&Charge))
                    .flatten()
                    .expect("the slot's shared value");
                shared
                    .mutate(&mut ServerAt { g: game, lp }, &Charge, |charge| *charge = 2)
                    .unwrap();
                let read = ServerAtRef { g: game, lp };
                for slot in [10, 11] {
                    assert_eq!(charge(&read, player, slot), Some(2), "slot {slot}");
                }
                assert_eq!(stack.get(&Charge), Some(2));
                assert!(sent(game, lp, &rx).is_empty());

                let place = ItemPlace::PlayerSlot {
                    player: u128::from(GUEST),
                    slot: 10,
                };
                let host: &mut dyn ServerHost = &mut ServerAt { g: game, lp };
                host.transaction(|host, tx| {
                    place.edit(host, tx, |editor| editor.set(&Charge, 3).unwrap())
                })
                .unwrap();
                assert_eq!(sent(game, lp, &rx), [10]);
                let read = ServerAtRef { g: game, lp };
                assert_eq!(charge(&read, player, 10), Some(3));
                assert_eq!(charge(&read, player, 11), Some(2), "it kept the old value");
            });
        });
    });
}
