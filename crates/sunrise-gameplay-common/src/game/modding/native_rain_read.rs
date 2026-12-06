use crate::game::{Dim, mod_api_host_common::weather_for_level};
use mod_api::{LevelDimensionShape, LevelDimensionType, LevelRef};
use sunrise_core::{
    dimension::Dimension as LevelDimension, position::BlockPos, random::LegacyRandom,
};
use sunrise_level::world::World;
use sunrise_world::{level::LevelAccess, registry::BlockStateId};

pub fn weather_for_world(world: &World, is_end: bool) -> (f32, f32) {
    weather_for_level(world.shape, is_end, world.weather.levels(1.0))
}

pub use sunrise_level::world::weather_flags;

/// `Level.isRainingAt` over `world`, the column of the level in dimension `dim`.
pub fn rain_at(
    world: &World,
    facts: &sunrise_items::blocks::BlockFacts,
    biomes: &sunrise_level::biome::Biomes,
    biome_zoom: sunrise_core::biome::BiomeZoom,
    behaviours: &sunrise_world::level::Behaviours,
    dim: Dim,
    pos: BlockPos,
) -> bool {
    rain_at_with_fallback(
        world, facts, biomes, biome_zoom, behaviours, dim, pos, false,
    )
}

/// `Level.isRainingAt` over `world`, selecting client plains fallback when the zoomed column is absent.
pub fn rain_at_with_fallback(
    world: &World,
    facts: &sunrise_items::blocks::BlockFacts,
    biomes: &sunrise_level::biome::Biomes,
    biome_zoom: sunrise_core::biome::BiomeZoom,
    behaviours: &sunrise_world::level::Behaviours,
    dim: Dim,
    pos: BlockPos,
    client_plains_fallback: bool,
) -> bool {
    let view = RainView {
        world,
        facts,
        biomes,
        biome_zoom,
        client_plains_fallback,
        dimension: dim.level(),
        raining: weather_flags(weather_for_world(world, dim == Dim::End)).0,
        random: LegacyRandom::new(0),
    };
    behaviours.is_raining_at(&view, pos)
}

/// The biome `LevelReader.getBiome(pos)` selects, for a `pos` inside the build height whose column
/// is loaded (`Level.isLoaded`); None otherwise. A missing zoomed column falls back as
/// [`rain_at_with_fallback`] does. Never loads a chunk.
pub fn biome_info_at<'b>(
    world: &World,
    biomes: &'b sunrise_level::biome::Biomes,
    biome_zoom: sunrise_core::biome::BiomeZoom,
    pos: BlockPos,
    client_plains_fallback: bool,
) -> Option<&'b sunrise_level::biome::BiomeInfo> {
    if !world.is_loaded_at(pos.x, pos.y, pos.z) {
        return None;
    }
    let name = world.biome_name_at_loaded_or(
        biome_zoom,
        biomes,
        pos.x,
        pos.y,
        pos.z,
        client_plains_fallback,
    )?;
    Some(biomes.get(biomes.id(name)))
}

/// `Biome.getPrecipitationAt(pos, seaLevel)` of the biome at `pos` (see [`biome_info_at`]).
pub fn biome_precipitation_at(
    world: &World,
    biomes: &sunrise_level::biome::Biomes,
    biome_zoom: sunrise_core::biome::BiomeZoom,
    pos: BlockPos,
    sea_level: i32,
    client_plains_fallback: bool,
) -> Option<mod_api::Precipitation> {
    let biome = biome_info_at(world, biomes, biome_zoom, pos, client_plains_fallback)?;
    Some(match biome.snows_at(pos, sea_level) {
        None => mod_api::Precipitation::None,
        Some(false) => mod_api::Precipitation::Rain,
        Some(true) => mod_api::Precipitation::Snow,
    })
}

/// `Biome.getTemperature(pos)` of the biome at `pos` (see [`biome_info_at`]): the frozen modifier,
/// then the drop above `sea_level + 17`. The same code the server's snow and ice checks use.
pub fn biome_temperature_at(
    world: &World,
    biomes: &sunrise_level::biome::Biomes,
    biome_zoom: sunrise_core::biome::BiomeZoom,
    pos: BlockPos,
    sea_level: i32,
    client_plains_fallback: bool,
) -> Option<f32> {
    let biome = biome_info_at(world, biomes, biome_zoom, pos, client_plains_fallback)?;
    Some(biome.temperature_at(pos, sea_level))
}

/// A read-only view of one level's column for `Level.isRainingAt`.
struct RainView<'a> {
    world: &'a World,
    facts: &'a sunrise_items::blocks::BlockFacts,
    biomes: &'a sunrise_level::biome::Biomes,
    /// `BiomeManager`'s zoom of this level, for `LevelReader.getBiome`.
    biome_zoom: sunrise_core::biome::BiomeZoom,
    client_plains_fallback: bool,
    dimension: LevelDimension,
    raining: bool,
    /// `LevelAccess::random` asks for a generator; the read draws none.
    random: LegacyRandom,
}

impl sunrise_world::level::BlockEntityNeighbors for RainView<'_> {}

impl LevelAccess for RainView<'_> {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.world.block(pos.x, pos.y, pos.z)
    }
    fn set_raw(&mut self, _pos: BlockPos, _state: BlockStateId) -> Option<BlockStateId> {
        None
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.world.loaded(pos.x, pos.z)
    }
    fn random(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        self.world.game_time
    }
    fn min_y(&self) -> i32 {
        self.world.shape.min_y
    }
    fn max_y(&self) -> i32 {
        self.world.shape.max_y()
    }
    fn sky_light(&self, pos: BlockPos) -> i32 {
        i32::from(self.world.light(pos.x, pos.y, pos.z) >> 4)
    }
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.world.world_surface(x, z, |s| self.facts.is_air(s))
    }
    fn biome_name(&self, pos: BlockPos) -> Option<&str> {
        self.world.biome_name_at_loaded_or(
            self.biome_zoom,
            self.biomes,
            pos.x,
            pos.y,
            pos.z,
            self.client_plains_fallback,
        )
    }
    fn is_raining(&self) -> bool {
        self.raining
    }
    fn dimension(&self) -> LevelDimension {
        self.dimension
    }
}

pub trait NativeRainReadGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `Level.getSkyDarken` for an active or parked level, without switching dimensions.
    fn level_get_sky_darken(&self, level: LevelRef) -> Option<i32> {
        let world = self.native_level_read_world(level)?;
        if level.dimension() == self.native_level_key() {
            return Some(self.sky_darken());
        }
        Some(self.sky_darken_in(world, Dim::from_id(level.dimension_id())))
    }

    /// Dimension shape of a loaded server level, including parked levels.
    fn level_dimension_shape(&self, level: LevelRef) -> Option<LevelDimensionShape> {
        let shape = self.native_level_world(level)?.shape;
        Some(LevelDimensionShape::new(
            shape.min_y,
            shape.height,
            shape.logical_height,
            shape.sky_light,
            shape.has_ceiling,
        ))
    }

    /// The level's dimension type with its gameplay attributes, from the facts the game uses.
    fn level_dimension_type<'a>(&'a self, level: LevelRef) -> Option<LevelDimensionType<'a>>
    where
        '__sg: 'a,
    {
        use crate::game::side_ops::world::SideOps as _;
        use sunrise_world::dimension_type::DimensionFacts;
        use sunrise_world::dimension_type::{CardinalLight, Skybox};
        use sunrise_world::worldgen::value_provider::IntProvider;
        let key = sunrise_core::LevelKey::parse(level.dimension_id()).ok()?;
        let facts =
            if let Some(pending) = self.side_state().side_constructing_dimension_facts(level) {
                pending.unwrap_or_else(|| DimensionFacts::of_builtin_level(key))
            } else {
                self.native_level_read_world(level)?;
                self.dimension_facts_for(key)
            };
        Some(LevelDimensionType {
            id: &facts.id,
            min_y: facts.height.min_y,
            height: facts.height.height,
            logical_height: facts.height.logical_height,
            has_skylight: facts.height.has_skylight,
            has_ceiling: facts.height.has_ceiling,
            has_fixed_time: facts.has_fixed_time,
            has_ender_dragon_fight: facts.has_ender_dragon_fight,
            coordinate_scale: facts.coordinate_scale,
            ambient_light: facts.ambient_light,
            infiniburn: &facts.infiniburn,
            monster_spawn_light_level: match facts.monster_spawn_light_level {
                IntProvider::Constant(n) => Some((n, n)),
                IntProvider::Uniform { min, max } => Some((min, max)),
                _ => None,
            },
            monster_spawn_block_light_limit: facts.monster_spawn_block_light_limit,
            skybox: match facts.skybox {
                Skybox::None => "none",
                Skybox::Overworld => "overworld",
                Skybox::End => "end",
            },
            cardinal_light: match facts.cardinal_light {
                CardinalLight::Default => "default",
                CardinalLight::Nether => "nether",
            },
            water_evaporates: facts.water_evaporates,
            fast_lava: facts.fast_lava,
            respawn_anchor_works: facts.respawn_anchor_works,
            nether_portal_spawns_piglin: facts.nether_portal_spawns_piglin,
            piglins_zombify: facts.piglins_zombify,
            snow_golem_melts: facts.snow_golem_melts,
            can_start_raid: facts.can_start_raid,
            sky_light_level: facts.sky_light_level,
            timelines: &facts.timelines,
            default_clock: facts.default_clock.as_deref(),
            bed_can_sleep: facts.bed_rule.can_sleep.name(),
            bed_can_set_spawn: facts.bed_rule.can_set_spawn.name(),
            bed_destroy_on_use: facts.bed_rule.destroy_on_use,
            bed_destroy_on_leave: facts.bed_rule.destroy_on_leave,
            straw_bed_can_sleep: facts.straw_bed_rule.can_sleep.name(),
            straw_bed_can_set_spawn: facts.straw_bed_rule.can_set_spawn.name(),
            straw_bed_destroy_on_use: facts.straw_bed_rule.destroy_on_use,
            straw_bed_destroy_on_leave: facts.straw_bed_rule.destroy_on_leave,
        })
    }

    fn level_read_is_raining(&self, level: LevelRef) -> Option<bool> {
        Some(weather_flags(self.level_weather(level)?).0)
    }

    /// The rain and thunder levels, each 0.0 to 1.0 (`Level.getRainLevel`,
    /// `getThunderLevel` at partial tick 1.0): both 0 in a level with no weather.
    /// Reads any open server level or the client's current synchronized level;
    /// None for a stale handle, an unavailable level or a client not logged in.
    fn level_weather(&self, level: LevelRef) -> Option<(f32, f32)> {
        let world = self.native_level_read_world(level)?;
        Some(weather_for_world(
            world,
            level.dimension() == Dim::End.key(),
        ))
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeRainReadGameExt1<'__sg> for G {}

use crate::game::GameGameExt1 as _;
use crate::game::weather::WeatherGameExt as _;

use crate::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use crate::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;
    use sunrise_core::biome::{BiomeZoom, obfuscate_seed};
    use sunrise_items::blocks::BlockFacts;
    use sunrise_level::biome::Biomes;
    use sunrise_level::chunk::Chunk;

    #[test]
    fn rain_view_biome_name_follows_the_biome_zoom() {
        let mut world = World::new(BlockStateId(0), 12345);
        for (cx, biome) in [(0, 0), (1, 1)] {
            let mut chunk = Chunk::empty(cx, 0);
            for qy in 0..chunk.sections.len() as i32 * 4 {
                for qz in 0..4 {
                    for qx in 0..4 {
                        chunk.set_biome_cell(qx, qy, qz, biome);
                    }
                }
            }
            world.chunks.insert((cx, 0), Arc::new(chunk));
        }
        let biomes = Biomes::from_jsons(&[
            ("minecraft:plains", json!({})),
            ("minecraft:desert", json!({})),
        ]);
        let facts = BlockFacts {
            states: Vec::new(),
            air: BlockStateId(0),
            woods: HashMap::new(),
            sign_texts: HashMap::new(),
        };
        let view = RainView {
            world: &world,
            facts: &facts,
            biomes: &biomes,
            biome_zoom: BiomeZoom::new(obfuscate_seed(12345)),
            client_plains_fallback: true,
            dimension: LevelDimension::Overworld,
            raining: true,
            random: LegacyRandom::new(0),
        };
        // Block (16, 64, 8) lies in chunk (1, 0) (desert), but zoom picks chunk (0, 0) (plains).
        assert_eq!(world.noise_biome(16, 64, 8), Some(1));
        assert_eq!(
            view.biome_name(BlockPos::new(16, 64, 8)),
            Some("minecraft:plains")
        );
        assert_eq!(
            view.biome_name(BlockPos::new(17, 64, 8)),
            Some("minecraft:desert")
        );
        assert_eq!(view.biome_name(BlockPos::new(40, 64, 8)), None);
        // With winning chunk (0, 0) absent and queried chunk (1, 0) loaded, client falls back to plains.
        world.chunks.remove(&(0, 0));
        let client_view = RainView {
            world: &world,
            facts: &facts,
            biomes: &biomes,
            biome_zoom: BiomeZoom::new(obfuscate_seed(12345)),
            client_plains_fallback: true,
            dimension: LevelDimension::Overworld,
            raining: true,
            random: LegacyRandom::new(0),
        };
        assert_eq!(
            client_view.biome_name(BlockPos::new(16, 64, 8)),
            Some("minecraft:plains")
        );
    }

    /// A world of one chunk, `(0, 0)`, whose every biome cell is biome 0.
    fn one_biome_world(seed: i64) -> World {
        let mut world = World::new(BlockStateId(0), seed);
        let mut chunk = Chunk::empty(0, 0);
        for qy in 0..chunk.sections.len() as i32 * 4 {
            for qz in 0..4 {
                for qx in 0..4 {
                    chunk.set_biome_cell(qx, qy, qz, 0);
                }
            }
        }
        world.chunks.insert((0, 0), Arc::new(chunk));
        world
    }

    fn climate_biome(biome: &str, temperature: f32, precipitation: bool, frozen: bool) -> Biomes {
        let mut file = json!({
            "temperature": temperature,
            "downfall": 0.5,
            "has_precipitation": precipitation,
        });
        if frozen {
            file["temperature_modifier"] = json!("frozen");
        }
        Biomes::from_jsons(&[(biome, file)])
    }

    const POS: [i32; 2] = [7, 9];

    fn read(
        world: &World,
        biomes: &Biomes,
        y: i32,
    ) -> (Option<mod_api::Precipitation>, Option<f32>) {
        let zoom = BiomeZoom::new(obfuscate_seed(12345));
        let pos = BlockPos::new(POS[0], y, POS[1]);
        (
            biome_precipitation_at(world, biomes, zoom, pos, 63, false),
            biome_temperature_at(world, biomes, zoom, pos, 63, false),
        )
    }

    /// Vanilla's `Biome.getHeightAdjustedTemperature`, written out from its source: the noise is the
    /// legacy-random simplex noise seeded 1234, sampled at `x / 8.0F` and `z / 8.0F` as floats.
    fn vanilla_height_adjusted(base: f32, x: i32, y: i32, z: i32, sea_level: i32) -> f32 {
        let noise = sunrise_core::noise::SimplexNoise::with_skipped_offsets(
            &mut LegacyRandom::new(1234),
            true,
        );
        let start = (sea_level + 17) as f32;
        if (y as f32) > start {
            let variation = noise.get2(f64::from(x as f32 / 8.0), f64::from(z as f32 / 8.0)) * 8.0;
            base - ((variation + y as f32 - start) * 0.05 / 40.0)
        } else {
            base
        }
    }

    #[test]
    fn a_warm_biome_at_sea_level_rains_at_its_own_temperature() {
        let world = one_biome_world(12345);
        let biomes = climate_biome("minecraft:plains", 0.8, true, false);
        // Up to sea level + 17 the base temperature is untouched, bit for bit.
        for y in [-64, 0, 63, 80] {
            let (precipitation, temperature) = read(&world, &biomes, y);
            assert_eq!(precipitation, Some(mod_api::Precipitation::Rain), "y={y}");
            assert_eq!(
                temperature.map(f32::to_bits),
                Some(0.8f32.to_bits()),
                "y={y}"
            );
        }
    }

    #[test]
    fn the_same_biome_high_up_turns_to_snow() {
        let world = one_biome_world(12345);
        // The taiga's 0.25: rain at sea level (above vanilla's 0.15), snow high on a mountain.
        let biomes = climate_biome("minecraft:taiga", 0.25, true, false);
        assert_eq!(
            read(&world, &biomes, 64),
            (Some(mod_api::Precipitation::Rain), Some(0.25))
        );
        let (precipitation, temperature) = read(&world, &biomes, 250);
        assert_eq!(precipitation, Some(mod_api::Precipitation::Snow));
        // Exactly vanilla's float arithmetic at this column: (variation + 170) * 0.05 / 40 below 0.25.
        let want = vanilla_height_adjusted(0.25, POS[0], 250, POS[1], 63);
        assert_eq!(temperature.map(f32::to_bits), Some(want.to_bits()));
        assert!((0.0..0.15).contains(&want), "{want}");
        // 0.00125 per block above y=80: 100 blocks higher is 0.125 colder, give or take the
        // noise's wobble of (at most) 8 * 0.00125.
        let (_, low) = read(&world, &biomes, 150);
        let (_, high) = read(&world, &biomes, 250);
        let drop = low.unwrap() - high.unwrap();
        assert!((drop - 0.125).abs() < 0.01 + f32::EPSILON, "{drop}");
    }

    #[test]
    fn the_frozen_modifier_cools_a_warm_biome_where_its_noise_says_so() {
        let world = one_biome_world(12345);
        let frozen = climate_biome("minecraft:frozen_ocean", 0.5, true, true);
        let plain = climate_biome("minecraft:ocean", 0.5, true, false);
        let zoom = BiomeZoom::new(obfuscate_seed(12345));
        let (mut cooled, mut kept) = (0, 0);
        for x in 0..16 {
            for z in 0..16 {
                let pos = BlockPos::new(x, 64, z);
                let t = biome_temperature_at(&world, &frozen, zoom, pos, 63, false).unwrap();
                let p = biome_precipitation_at(&world, &frozen, zoom, pos, 63, false).unwrap();
                // `FROZEN` sets 0.2 where its noise is low, else leaves the base 0.5.
                if t.to_bits() == 0.2f32.to_bits() {
                    cooled += 1;
                    assert_eq!(p, mod_api::Precipitation::Rain, "0.2 is above 0.15");
                } else {
                    kept += 1;
                    assert_eq!(t.to_bits(), 0.5f32.to_bits());
                }
                let unmodified = biome_temperature_at(&world, &plain, zoom, pos, 63, false);
                assert_eq!(unmodified.map(f32::to_bits), Some(0.5f32.to_bits()));
            }
        }
        assert!(cooled > 0 && kept > 0, "cooled {cooled}, kept {kept}");
    }

    #[test]
    fn a_frozen_biome_with_a_cold_base_snows_and_a_dry_one_never_does() {
        let world = one_biome_world(12345);
        let frozen = climate_biome("minecraft:frozen_ocean", 0.0, true, true);
        // 0.0 base, or 0.2 where the modifier warms it: both are decided by vanilla's 0.15 line.
        let zoom = BiomeZoom::new(obfuscate_seed(12345));
        let mut seen = [false; 2];
        for x in 0..16 {
            for z in 0..16 {
                let pos = BlockPos::new(x, 64, z);
                let t = biome_temperature_at(&world, &frozen, zoom, pos, 63, false).unwrap();
                let p = biome_precipitation_at(&world, &frozen, zoom, pos, 63, false).unwrap();
                let snows = t < 0.15;
                assert_eq!(p == mod_api::Precipitation::Snow, snows, "{x},{z}: {t}");
                seen[usize::from(snows)] = true;
            }
        }
        assert_eq!(seen, [true, true]);
    }

    #[test]
    fn a_biome_without_precipitation_has_none_whatever_the_temperature() {
        let world = one_biome_world(12345);
        let desert = climate_biome("minecraft:desert", 2.0, false, false);
        assert_eq!(
            read(&world, &desert, 64),
            (Some(mod_api::Precipitation::None), Some(2.0))
        );
        // Cold from height as well: still no precipitation, but the temperature falls.
        let cold_dry = climate_biome("minecraft:cold_dry", 0.0, false, false);
        let (precipitation, temperature) = read(&world, &cold_dry, 300);
        assert_eq!(precipitation, Some(mod_api::Precipitation::None));
        assert!(temperature.unwrap() < 0.0);
    }

    #[test]
    fn nothing_is_read_where_the_column_is_unloaded_or_out_of_height() {
        let world = one_biome_world(12345);
        let biomes = climate_biome("minecraft:plains", 0.8, true, false);
        let zoom = BiomeZoom::new(obfuscate_seed(12345));
        for pos in [
            BlockPos::new(100, 64, 100),
            BlockPos::new(POS[0], 4000, POS[1]),
            BlockPos::new(POS[0], -4000, POS[1]),
        ] {
            assert_eq!(
                biome_precipitation_at(&world, &biomes, zoom, pos, 63, false),
                None
            );
            assert_eq!(
                biome_temperature_at(&world, &biomes, zoom, pos, 63, false),
                None
            );
        }
    }

    #[test]
    fn the_sea_level_moves_the_snow_line() {
        let world = one_biome_world(12345);
        let biomes = climate_biome("minecraft:taiga", 0.25, true, false);
        let zoom = BiomeZoom::new(obfuscate_seed(12345));
        let pos = BlockPos::new(POS[0], 150, POS[1]);
        for sea_level in [32, 63, 96] {
            let got = biome_temperature_at(&world, &biomes, zoom, pos, sea_level, false).unwrap();
            let want = vanilla_height_adjusted(0.25, POS[0], 150, POS[1], sea_level);
            assert_eq!(got.to_bits(), want.to_bits(), "sea level {sea_level}");
        }
    }
}
