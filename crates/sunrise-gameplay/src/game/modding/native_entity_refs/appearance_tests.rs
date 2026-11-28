//! `LevelRef::appearance` and `LevelRef::set_appearance` on a real server game (#5081): what a
//! painted block presents to its neighbours (`IBlockExtension.getAppearance`), published as data.
use super::tests::with_game_at;
use mod_api::{
    Appearance, BlockUpdateFlags, Direction, Host, LevelReadError, LevelRef, LevelWriteError,
    WorldEpoch,
};
use std::sync::Arc;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_level::chunk::Chunk;

fn state(game: &crate::game::ServerGame<'_>, name: &str) -> mod_api::BlockState {
    let host: &dyn Host = game;
    host.block_state_id(name).unwrap()
}

fn engine_state(state: mod_api::BlockState) -> Option<u32> {
    use sunrise_gameplay_common::game::api_values::TryIntoEngine as _;
    state.try_into_engine(&()).ok().map(|id| id.0)
}

#[test]
#[ignore = "daily"]
fn a_painted_block_presents_grass_to_its_neighbours_until_it_is_replaced() {
    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::SERVER_INPUTS,
    ]);
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.native_lifecycle.world_open_ready().unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.world.connection_group_log = Some(Default::default());

        let level = game.level("minecraft:overworld").unwrap();
        let log_y = state(game, "minecraft:oak_log[axis=y]");
        let log_x = state(game, "minecraft:oak_log[axis=x]");
        let stone = state(game, "minecraft:stone");
        let grass = state(game, "minecraft:grass_block[snowy=false]");
        let at = [2, 64, 3];

        // A vanilla block presents itself: it has no published appearance.
        assert_eq!(
            level.set_block(game, at, log_y, BlockUpdateFlags::NONE),
            Ok(true)
        );
        assert_eq!(level.appearance(game, at), Ok(None));

        // Painted with grass on its top side, beside the group it already has.
        assert_eq!(level.set_connection_group(game, at, Some(4)), Ok(true));
        let painted = Appearance::new(grass, 1 << Direction::Up as u8);
        assert_eq!(level.set_appearance(game, at, Some(painted)), Ok(true));
        assert_eq!(level.set_appearance(game, at, Some(painted)), Ok(false));
        let read = level.appearance(game, at).unwrap().unwrap();
        assert_eq!(read, painted);
        assert!(read.on(Direction::Up));
        assert!(!read.on(Direction::North));
        assert_eq!(level.connection_group(game, at), Ok(Some(4)));
        // The engine stores the grass state's own id, which the client mesher reads.
        let look = game.world.appearance(at[0], at[1], at[2]).unwrap();
        assert_eq!(look.faces, 1 << Direction::Up as u8);
        assert_eq!(Some(look.state), engine_state(grass));
        assert!(
            game.world
                .connection_group_log
                .as_ref()
                .unwrap()
                .contains(&(2, 64, 3))
        );

        // Clearing the group keeps the paint, and painting every side replaces it.
        assert_eq!(level.set_connection_group(game, at, None), Ok(true));
        assert_eq!(level.appearance(game, at), Ok(Some(painted)));
        let everywhere = Appearance::all(grass);
        assert_eq!(level.set_appearance(game, at, Some(everywhere)), Ok(true));
        assert!(Direction::ALL.iter().all(|&side| everywhere.on(side)));

        // Unloaded and out-of-height positions refuse quietly; a stale handle refuses both ways.
        assert_eq!(
            level.set_appearance(game, [32, 64, 0], Some(everywhere)),
            Ok(false)
        );
        assert_eq!(
            level.set_appearance(game, [2, 9999, 3], Some(everywhere)),
            Ok(false)
        );
        assert_eq!(level.appearance(game, [32, 64, 0]), Ok(None));
        let stale = LevelRef::new(WorldEpoch::new(0), level.dimension());
        assert_eq!(stale.appearance(game, at), Err(LevelReadError::Stale));
        assert_eq!(
            stale.set_appearance(game, at, Some(everywhere)),
            Err(LevelWriteError::Stale)
        );

        // A state change of the same block keeps the paint; another block ends it.
        assert_eq!(
            level.set_block(game, at, log_x, BlockUpdateFlags::NONE),
            Ok(true)
        );
        assert_eq!(level.appearance(game, at), Ok(Some(everywhere)));
        game.world.connection_group_log.as_mut().unwrap().clear();
        assert_eq!(
            level.set_block(game, at, stone, BlockUpdateFlags::NONE),
            Ok(true)
        );
        assert_eq!(level.appearance(game, at), Ok(None));
        assert_eq!(game.world.cell_link(at[0], at[1], at[2]), None);
        assert!(
            game.world
                .connection_group_log
                .as_ref()
                .unwrap()
                .contains(&(2, 64, 3))
        );

        // An appearance on no side is a clear.
        assert_eq!(level.set_appearance(game, at, Some(painted)), Ok(true));
        assert_eq!(
            level.set_appearance(game, at, Some(Appearance::new(grass, 0))),
            Ok(true)
        );
        assert_eq!(level.appearance(game, at), Ok(None));
    });
}
