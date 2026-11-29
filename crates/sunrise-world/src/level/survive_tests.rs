//! Soil and plant support rules over an in-memory level.
use super::tests::{TestLevel, fixture};
use super::*;

/// Uses prepared client resources, as `tests` does.
#[test]
fn a_soils_answer_comes_before_the_plants_may_place_on() {
    use std::cell::RefCell;

    /// A level whose soil answers `canSustainPlant` for one block, and whose plant answers
    /// `mayPlaceOn`, recording what the soil was asked.
    struct Soil {
        inner: TestLevel,
        b: &'static Behaviours,
        /// A soil block and its answer.
        soil: Option<(BlockId, bool)>,
        /// A plant and the one block its own `mayPlaceOn` allows.
        plant: Option<(BlockId, BlockId)>,
        asked: RefCell<Vec<(BlockId, BlockId, BlockPos)>>,
    }
    impl BlockEntityNeighbors for Soil {}

    impl LevelAccess for Soil {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.inner.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.inner.set_raw(pos, state)
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.inner.is_loaded(pos)
        }
        fn random(&mut self) -> &mut LegacyRandom {
            self.inner.random()
        }
        fn game_time(&self) -> i64 {
            self.inner.game_time()
        }
        fn emit(&mut self, event: LevelEvent) {
            self.inner.emit(event);
        }
        fn before_can_sustain_plant(
            &self,
            _: &Ticks,
            _: Option<&PreviewBlocks>,
            state: BlockStateId,
            ground: BlockStateId,
            ground_pos: BlockPos,
            _: Direction,
            sustains: &mut Option<bool>,
        ) -> bool {
            self.asked
                .borrow_mut()
                .push((self.b.block(state), self.b.block(ground), ground_pos));
            if let Some((soil, answer)) = self.soil
                && self.b.block(ground) == soil
            {
                *sustains = Some(answer);
            }
            false
        }
        fn before_may_place_on(
            &self,
            _: &Ticks,
            _: Option<&PreviewBlocks>,
            state: BlockStateId,
            ground: BlockStateId,
            _ground_pos: BlockPos,
            may: &mut Option<bool>,
        ) -> bool {
            if let Some((plant, on)) = self.plant
                && self.b.block(state) == plant
            {
                *may = Some(self.b.block(ground) == on);
            }
            false
        }
    }
    let Some(f) = fixture() else { return };
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (dandelion, stone, grass, cobblestone) = (
        state("minecraft:dandelion"),
        state("minecraft:stone"),
        state("minecraft:grass_block"),
        state("minecraft:cobblestone"),
    );
    let mut level = Soil {
        inner: TestLevel::new(b),
        b,
        soil: None,
        plant: None,
        asked: RefCell::new(Vec::new()),
    };
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    let place = |level: &mut Soil, ticks: &mut Ticks| {
        let ctx = PlaceContext {
            clicked_pos: ground,
            face: Direction::Up,
            hit: sunrise_core::geometry::Vec3::new(1.5, 2.0, 1.5),
            inside: false,
            source: PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: false,
            },
            item: "minecraft:dandelion".into(),
            can_use_game_master_blocks: false,
        };
        b.place_block(level, ticks, &ctx)
    };

    // Default: no soil answers, so vanilla's rule runs. A dandelion stands on grass and not on stone.
    level.set_raw(ground, grass);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, stone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    // The soil is asked for the plant above it, at its own position.
    assert_eq!(
        level.asked.borrow().last().copied(),
        Some((b.block(dandelion), b.block(stone), ground))
    );
    assert_eq!(
        place(&mut level, &mut ticks),
        PlaceOutcome::Failed,
        "no answer from the soil refuses the dandelion on stone"
    );

    // Allow: the soil lets the dandelion stand on stone, so it is placed there.
    level.soil = Some((b.block(stone), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    assert!(matches!(
        place(&mut level, &mut ticks),
        PlaceOutcome::Placed { pos: p, .. } if p == pos
    ));
    assert_eq!(level.block_state(pos), dandelion);
    // A soil that answers for stone leaves other soil to vanilla.
    level.set_raw(pos, b.air());
    level.set_raw(ground, grass);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, cobblestone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));

    // Deny: the soil refuses a dandelion on grass, where vanilla allows it.
    level.soil = Some((b.block(grass), false));
    level.set_raw(ground, grass);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    assert_eq!(place(&mut level, &mut ticks), PlaceOutcome::Failed);
    // A planted dandelion pops off when its ground turns to a soil that refuses it.
    level.soil = None;
    level.set_raw(pos, dandelion);
    level.soil = Some((b.block(grass), false));
    level.set_raw(ground, stone);
    b.set_block(&mut level, &mut ticks, ground, grass, flags::UPDATE_ALL);
    assert_eq!(level.block_state(pos), b.air());

    // The soil's answer comes before the plant's own: the plant allows only stone, the soil
    // refuses stone and allows grass, and the soil's answer wins both ways.
    level.set_raw(pos, b.air());
    level.plant = Some((b.block(dandelion), b.block(stone)));
    level.soil = Some((b.block(stone), false));
    level.set_raw(ground, stone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.soil = Some((b.block(grass), true));
    level.set_raw(ground, grass);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    // With no answer from that soil the plant's `mayPlaceOn` decides.
    level.soil = Some((b.block(cobblestone), true));
    level.set_raw(ground, stone);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, grass);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
}

#[test]
fn piston_settlement_keeps_a_plant_with_an_inert_support_part() {
    struct InertSupport {
        level: TestLevel,
        plant: BlockStateId,
        soil: BlockStateId,
        on_soil: bool,
    }
    impl BlockEntityNeighbors for InertSupport {}
    impl LevelAccess for InertSupport {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.level.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.level.set_raw(pos, state)
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.level.is_loaded(pos)
        }
        fn random(&mut self) -> &mut LegacyRandom {
            self.level.random()
        }
        fn game_time(&self) -> i64 {
            self.level.game_time()
        }
        fn before_can_sustain_plant(
            &self,
            _: &Ticks,
            _: Option<&PreviewBlocks>,
            state: BlockStateId,
            ground: BlockStateId,
            _: BlockPos,
            _: Direction,
            _: &mut Option<bool>,
        ) -> bool {
            self.on_soil && state == self.plant && ground == self.soil
        }
        fn before_may_place_on(
            &self,
            _: &Ticks,
            _: Option<&PreviewBlocks>,
            state: BlockStateId,
            _: BlockStateId,
            _: BlockPos,
            _: &mut Option<bool>,
        ) -> bool {
            !self.on_soil && state == self.plant
        }
    }

    let b = data::inert_support_fixture();
    let state = |name| b.default_of(b.table.block_by_name(name).unwrap());
    let plant = state("test:plant");
    let soil = state("test:soil");
    let moving = state("minecraft:moving_piston");
    let pos = BlockPos::new(1, 2, 1);
    for on_soil in [true, false] {
        let mut level = InertSupport {
            level: TestLevel::new(&b),
            plant,
            soil,
            on_soil,
        };
        let mut ticks = Ticks::new(0);
        ticks.add_empty_chunk(pos.chunk()).unwrap();
        level.set_raw(pos.offset(0, -1, 0), soil);
        assert!(!b.can_survive(&mut level, &mut ticks, pos, plant));

        level.set_raw(pos, moving);
        ticks.load_moving_piston(
            pos,
            MovingPiston {
                moved_state: plant,
                direction: Direction::East,
                extending: true,
                source: false,
                progress: 1.0,
                progress_o: 0.5,
                last_ticked: 0,
                death_ticks: 0,
                id: 0,
            },
        );
        b.tick_block_entities(&mut level, &mut ticks);
        assert_eq!(
            level.block_state(pos),
            plant,
            "inert Part on soil: {on_soil}"
        );
    }
}

/// A level whose soils answer `canSustainPlant` by block, recording every question: the
/// plant, the soil, the soil's position and its face towards the plant.
struct Soils {
    inner: TestLevel,
    b: &'static Behaviours,
    answers: Vec<(BlockId, bool)>,
    asked: std::cell::RefCell<Vec<(BlockId, BlockId, BlockPos, Direction)>>,
}
impl BlockEntityNeighbors for Soils {}
impl LevelAccess for Soils {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.inner.block_state(pos)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        self.inner.set_raw(pos, state)
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.inner.is_loaded(pos)
    }
    fn random(&mut self) -> &mut LegacyRandom {
        self.inner.random()
    }
    fn game_time(&self) -> i64 {
        self.inner.game_time()
    }
    fn emit(&mut self, event: LevelEvent) {
        self.inner.emit(event);
    }
    fn block_light(&self, pos: BlockPos) -> i32 {
        self.inner.block_light(pos)
    }
    fn sky_light(&self, pos: BlockPos) -> i32 {
        self.inner.sky_light(pos)
    }
    fn before_can_sustain_plant(
        &self,
        _: &Ticks,
        _: Option<&PreviewBlocks>,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: BlockPos,
        facing: Direction,
        sustains: &mut Option<bool>,
    ) -> bool {
        let soil = self.b.block(ground);
        self.asked
            .borrow_mut()
            .push((self.b.block(state), soil, ground_pos, facing));
        if let Some(&(_, answer)) = self.answers.iter().find(|(block, _)| *block == soil) {
            *sustains = Some(answer);
        }
        false
    }
}

/// The block data the soil tests read, from the prepared client resources.
fn prepared() -> &'static super::tests::Fixture {
    static FIXTURE: std::sync::OnceLock<super::tests::Fixture> = std::sync::OnceLock::new();
    FIXTURE.get_or_init(|| {
        let root = crate::prepared_test_root::prepared_root(&[&[
            "facts.json",
            "block-behaviours.json",
            "gameplay-facts.json",
            "block-tags.json",
            "cached-collision.nbt",
            "data/minecraft/tags/fluid",
        ]]);
        let registry = data::load_registry(&root).expect("registry");
        let behaviours = Behaviours::load(&registry, &root).expect("behaviours");
        super::tests::Fixture {
            registry,
            behaviours,
        }
    })
}

fn soils(f: &'static super::tests::Fixture) -> (Soils, Ticks) {
    let mut ticks = Ticks::new(0);
    for x in -1..=1 {
        for z in -1..=1 {
            ticks.add_empty_chunk(ChunkPos::new(x, z)).unwrap();
        }
    }
    let level = Soils {
        inner: TestLevel::new(&f.behaviours),
        b: &f.behaviours,
        answers: Vec::new(),
        asked: std::cell::RefCell::new(Vec::new()),
    };
    (level, ticks)
}

#[test]
#[ignore = "daily"]
fn a_soils_answer_decides_sugar_cane_cactus_bamboo_and_chorus_before_their_own_rules() {
    let f = prepared();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, sand, grass, end_stone, water) = (
        state("minecraft:stone"),
        state("minecraft:sand"),
        state("minecraft:grass_block"),
        state("minecraft:end_stone"),
        state("minecraft:water"),
    );
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    // Each plant with a soil vanilla allows it on.
    for (plant, allowed) in [
        ("minecraft:cactus", sand),
        ("minecraft:bamboo", grass),
        ("minecraft:bamboo_sapling", grass),
        ("minecraft:chorus_plant", end_stone),
        ("minecraft:chorus_flower", end_stone),
    ] {
        let plant = state(plant);
        level.answers.clear();
        // Default: no soil answers, so vanilla's rule runs.
        level.set_raw(ground, allowed);
        assert!(b.can_survive(&mut level, &mut ticks, pos, plant));
        level.set_raw(ground, stone);
        assert!(!b.can_survive(&mut level, &mut ticks, pos, plant));
        // The soil is asked for the plant above it, at its own position, for its top face.
        assert_eq!(
            level.asked.borrow().last().copied(),
            Some((b.block(plant), b.block(stone), ground, Direction::Up))
        );
        // Allow: stone holds the plant, where vanilla refuses it.
        level.answers.push((b.block(stone), true));
        assert!(b.can_survive(&mut level, &mut ticks, pos, plant));
        // Deny: the soil vanilla allows refuses it.
        level.answers.push((b.block(allowed), false));
        level.set_raw(ground, allowed);
        assert!(!b.can_survive(&mut level, &mut ticks, pos, plant));
    }

    let cane = state("minecraft:sugar_cane");
    level.answers.clear();
    level.set_raw(ground, sand);
    assert!(
        !b.can_survive(&mut level, &mut ticks, pos, cane),
        "no water beside"
    );
    // Allow: the soil holds sugar cane with no water beside it.
    level.answers.push((b.block(sand), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, cane));
    // Deny: the soil refuses it with water beside it, where vanilla allows it.
    level.set_raw(BlockPos::new(2, 1, 1), water);
    level.answers = vec![(b.block(sand), false)];
    assert!(!b.can_survive(&mut level, &mut ticks, pos, cane));
    level.answers.clear();
    assert!(b.can_survive(&mut level, &mut ticks, pos, cane));
    // Sugar cane on sugar cane stands before the soil is asked.
    level.set_raw(ground, cane);
    level.answers.push((b.block(cane), false));
    assert!(b.can_survive(&mut level, &mut ticks, pos, cane));

    // A cactus beside a solid block falls before its soil is asked.
    let cactus = state("minecraft:cactus");
    level.answers = vec![(b.block(stone), true)];
    level.set_raw(ground, stone);
    level.set_raw(BlockPos::new(1, 2, 2), stone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, cactus));
}

#[test]
#[ignore = "daily"]
fn a_cocoa_pod_asks_the_log_it_hangs_on_for_its_face() {
    let f = prepared();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, log) = (state("minecraft:stone"), state("minecraft:jungle_log"));
    let cocoa = b
        .table
        .set_dir(state("minecraft:cocoa"), b.props.facing, Direction::East);
    let (mut level, mut ticks) = soils(f);
    let pos = BlockPos::new(1, 2, 1);
    let log_pos = BlockPos::new(2, 2, 1);
    level.set_raw(log_pos, log);
    assert!(b.can_survive(&mut level, &mut ticks, pos, cocoa));
    // The log east of the pod is asked for its west face, the one the pod hangs on.
    assert_eq!(
        level.asked.borrow().last().copied(),
        Some((b.block(cocoa), b.block(log), log_pos, Direction::West))
    );
    level.answers.push((b.block(log), false));
    assert!(!b.can_survive(&mut level, &mut ticks, pos, cocoa));
    level.set_raw(log_pos, stone);
    level.answers.clear();
    assert!(!b.can_survive(&mut level, &mut ticks, pos, cocoa));
    level.answers.push((b.block(stone), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, cocoa));
}

#[test]
#[ignore = "daily"]
fn a_soil_that_says_yes_keeps_wheat_and_a_pitcher_crop_in_the_dark() {
    let f = prepared();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let farmland = state("minecraft:farmland");
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    level.set_raw(ground, farmland);
    for crop in ["minecraft:wheat", "minecraft:pitcher_crop"] {
        let crop = state(crop);
        level.answers.clear();
        level.inner.sky_light = None;
        assert!(b.can_survive(&mut level, &mut ticks, pos, crop));
        // Too dark for vanilla: the crop falls unless its soil says yes.
        level.inner.sky_light = Some(0);
        assert!(!b.can_survive(&mut level, &mut ticks, pos, crop));
        level.answers.push((b.block(farmland), true));
        assert!(b.can_survive(&mut level, &mut ticks, pos, crop));
        // A soil that refuses it removes it in full light too.
        level.answers = vec![(b.block(farmland), false)];
        assert!(!b.can_survive(&mut level, &mut ticks, pos, crop));
        level.inner.sky_light = None;
        assert!(!b.can_survive(&mut level, &mut ticks, pos, crop));
    }
}

#[test]
#[ignore = "daily"]
fn bamboo_placed_on_a_soil_that_says_yes_starts_as_a_sapling() {
    let f = prepared();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, grass) = (state("minecraft:stone"), state("minecraft:grass_block"));
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    let place = |level: &mut Soils, ticks: &mut Ticks| {
        let ctx = PlaceContext {
            clicked_pos: ground,
            face: Direction::Up,
            hit: sunrise_core::geometry::Vec3::new(1.5, 2.0, 1.5),
            inside: false,
            source: PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: false,
            },
            item: "minecraft:bamboo".into(),
            can_use_game_master_blocks: false,
        };
        b.place_block(level, ticks, &ctx)
    };
    level.set_raw(ground, stone);
    assert_eq!(place(&mut level, &mut ticks), PlaceOutcome::Failed);
    level.answers.push((b.block(stone), true));
    assert!(matches!(
        place(&mut level, &mut ticks),
        PlaceOutcome::Placed { pos: p, .. } if p == pos
    ));
    assert_eq!(level.block_state(pos), state("minecraft:bamboo_sapling"));
    // A soil that refuses bamboo where vanilla plants it.
    level.set_raw(pos, b.air());
    level.set_raw(ground, grass);
    level.answers = vec![(b.block(grass), false)];
    assert_eq!(place(&mut level, &mut ticks), PlaceOutcome::Failed);
}

#[test]
#[ignore = "daily"]
fn a_chorus_plant_joins_down_to_a_soil_that_says_yes() {
    let f = prepared();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (stone, end_stone, plant) = (
        state("minecraft:stone"),
        state("minecraft:end_stone"),
        state("minecraft:chorus_plant"),
    );
    let down = |state: BlockStateId| b.table.bool(state, b.props.down);
    let (mut level, mut ticks) = soils(f);
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);

    // `getStateWithConnections`: only a yes adds the connection.
    level.set_raw(ground, stone);
    let joined = |level: &mut Soils, ticks: &mut Ticks| {
        down(
            b.sim(level, ticks)
                .chorus_plant_with_connections(pos, plant),
        )
    };
    assert!(!joined(&mut level, &mut ticks));
    level.answers.push((b.block(stone), true));
    assert!(joined(&mut level, &mut ticks));
    level.set_raw(ground, end_stone);
    level.answers = vec![(b.block(end_stone), false)];
    assert!(
        joined(&mut level, &mut ticks),
        "the tag still joins end stone"
    );

    // `updateShape` from below: the soil's answer decides either way. The plant leans on a
    // stalk beside it that stands on end stone, so it survives a refusal under it.
    level.set_raw(BlockPos::new(2, 2, 1), plant);
    level.set_raw(BlockPos::new(2, 1, 1), end_stone);
    level.set_raw(pos, plant);
    let shaped = |level: &mut Soils, ticks: &mut Ticks, below: BlockStateId| {
        down(
            b.sim(level, ticks)
                .update_shape(plant, pos, Direction::Down, ground, below),
        )
    };
    assert!(!shaped(&mut level, &mut ticks, end_stone));
    level.answers.clear();
    assert!(shaped(&mut level, &mut ticks, end_stone));
    level.set_raw(ground, stone);
    assert!(!shaped(&mut level, &mut ticks, stone));
    level.answers.push((b.block(stone), true));
    assert!(shaped(&mut level, &mut ticks, stone));
}

#[test]
#[ignore = "daily"]
fn a_soils_answer_decides_whether_it_counts_toward_a_crops_growth_speed() {
    let f = prepared();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (wheat, stone, farmland) = (
        state("minecraft:wheat"),
        state("minecraft:stone"),
        state("minecraft:farmland"),
    );
    let (mut level, mut ticks) = soils(f);
    let crop = BlockPos::new(0, 2, 0);
    let under = BlockPos::new(0, 1, 0);
    for x in -1..=1 {
        for z in -1..=1 {
            level.set_raw(under.offset(x, 0, z), stone);
        }
    }
    level.set_raw(crop, wheat);
    let speed =
        |level: &mut Soils, ticks: &mut Ticks| b.sim(level, ticks).crop_growth_speed(wheat, crop);
    // Stone under and around the wheat counts for nothing: speed 1.
    assert_eq!(speed(&mut level, &mut ticks), 1.0);
    // Every block under and around the crop is asked for the wheat, for its top face.
    assert!(level.asked.borrow().contains(&(
        b.block(wheat),
        b.block(stone),
        under.offset(1, 0, -1),
        Direction::Up
    )));
    // A stone that holds the crop counts as dry soil: 1 under it, a quarter around it.
    level.answers.push((b.block(stone), true));
    assert_eq!(speed(&mut level, &mut ticks), 1.0 + 1.0 + 8.0 * 0.25);
    // Dry farmland under the wheat counts 1, unless it refuses the crop.
    level.answers.clear();
    level.set_raw(under, farmland);
    assert_eq!(speed(&mut level, &mut ticks), 2.0);
    level.answers.push((b.block(farmland), false));
    assert_eq!(speed(&mut level, &mut ticks), 1.0);
}
