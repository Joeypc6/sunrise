use super::*;

#[test]
#[ignore = "daily"]
fn restored_proto_keeps_saved_biomes_when_saved_again_and_finished() {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES").expect("prepared resources"),
    );
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Biomes::load(&sunrise_assets::resource_source::ResourceRoot::directory(
        root.clone(),
    ))
    .expect("biomes");
    let item_data = crate::test_resources::item_data(
        &root,
        sunrise_world::native_load_context::DataLoadOrigin::ServerDataLoad,
    )
    .expect("item data");
    let terrain = VanillaTerrain::new(
        TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        },
        12345,
    )
    .expect("terrain");
    let mut worker = terrain.worker();
    let mut proto = terrain.proto(&mut worker, 0, 0).unwrap();
    let mut saved = terrain.saved_proto(&proto).expect("generated proto");
    let missing = biomes.saved_id("missing:proto_biome");
    let forest = biomes.id("minecraft:forest");
    for (i, section) in saved.column.sections.iter_mut().enumerate() {
        let section = Arc::make_mut(section);
        section.biomes = PalettedContainer::new(BIOME_STRATEGY, u32::from(missing));
        section.biomes.set(i % 64, u32::from(forest));
    }
    let expected = saved.column.clone();
    terrain.restore_proto(&mut proto, saved);
    let resaved = terrain.saved_proto(&proto).expect("restored proto");
    let finished = terrain.finish(proto);
    for column in [&resaved.column, &finished] {
        for y in (expected.min_y()..expected.max_y()).step_by(4) {
            for z in (0..16).step_by(4) {
                for x in (0..16).step_by(4) {
                    assert_eq!(column.biome(x, y, z), expected.biome(x, y, z));
                }
            }
        }
    }
    assert_eq!(
        biomes.saved_name(finished.biome(4, expected.min_y(), 0)),
        "missing:proto_biome"
    );
}

#[test]
#[ignore = "daily"]
fn restored_proto_keeps_stored_air_variants_in_an_air_only_section() {
    let root = crate::prepared_test_root::prepared_root(&[]);
    let assets = crate::assets::Assets::load(&root).expect("assets");
    let biomes = Biomes::load(&sunrise_assets::resource_source::ResourceRoot::directory(
        root.clone(),
    ))
    .expect("biomes");
    let item_data = crate::test_resources::item_data(
        &root,
        sunrise_world::native_load_context::DataLoadOrigin::ServerDataLoad,
    )
    .expect("item data");
    let terrain = VanillaTerrain::new(
        TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        },
        12345,
    )
    .expect("terrain");
    let mut worker = terrain.worker();
    let mut proto = terrain.proto(&mut worker, 0, 0).unwrap();
    let mut saved = terrain.saved_proto(&proto).expect("generated proto");
    let y = saved.column.max_y() - 8;
    let airs = ["minecraft:cave_air", "minecraft:void_air"]
        .map(|name| assets.registry.default_state(name).unwrap().0);
    for (x, state) in (1..).zip(airs) {
        saved.column.set(x, y, 1, state);
    }
    let snapshot = saved.column.clone();
    terrain.restore_proto(&mut proto, saved);
    let mut beside = terrain
        .proto_beside_final(&mut worker, &snapshot)
        .expect("proto beside final");
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    // A proto reads an all-air section as plain air, so a block must join it first.
    for proto in [&mut proto, &mut beside] {
        let Some(VanillaProto::Ready(chunk)) = proto.downcast_mut::<VanillaProto>() else {
            panic!("vanilla proto");
        };
        chunk.terrain.set_block_raw(3, y, 1, stone).unwrap();
        for (x, state) in (1..).zip(airs) {
            assert_eq!(chunk.block(x, y, 1).0, state);
        }
    }
    let writes = terrain.final_writes(&snapshot, &beside);
    assert!(writes.contains(&([3, y, 1], stone.0)));
    for x in 1..=2 {
        assert!(writes.iter().all(|(pos, _)| *pos != [x, y, 1]));
    }
}
