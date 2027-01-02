//! Large edit batches solve against immutable columns off the tick thread.
use super::{ChunkState, ChunkStreamer, Done, Job, LightJob};
use crate::chunk::{Chunk, Light};
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::light::{LightChanges, LightTables, LightWorld, relight};
use crate::world::{ChunkResend, World};
use std::sync::Arc;
use sunrise_protocol::chunk::SectionLight;

type Column = (i32, i32);
type Position = (i32, i32, i32);
pub(super) type LightUpdate = (i32, i32, usize, Light);

const INLINE_RELIGHT_MAX: usize = 4096;

pub(super) enum BulkLight {
    Queued(Box<BulkLightWork>),
    Running(u64),
}

impl BulkLight {
    pub(super) fn sequence(&self) -> u64 {
        match self {
            Self::Queued(work) => work.seq,
            Self::Running(seq) => *seq,
        }
    }
}

pub(super) struct BulkLightWork {
    seq: u64,
    // LOOKUP: the worker reads the resident sections by position.
    columns: FxHashMap<Column, Arc<Chunk>>,
    positions: Vec<Position>,
}

/// The worker reads a snapshot and returns the writes. The game thread applies
/// those writes in the same order, including the normal inherited-light refresh.
struct BulkLightSnapshot {
    columns: FxHashMap<Column, Arc<Chunk>>, // LOOKUP
    updates: Vec<LightUpdate>,
}

impl LightWorld for BulkLightSnapshot {
    fn section(&self, x: i32, s: usize, z: i32) -> Option<&Arc<crate::chunk::Section>> {
        self.columns.section(x, s, z)
    }

    fn set_section_light(
        &mut self,
        x: i32,
        s: usize,
        z: i32,
        light: Light,
        _changed: &mut LightChanges,
    ) {
        self.updates.push((x, z, s, light));
    }

    fn layout(&self) -> crate::chunk::ColumnLayout {
        self.columns.layout()
    }

    fn dynamic_emission(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        self.columns.dynamic_emission(x, y, z)
    }
}

impl BulkLightWork {
    pub(super) fn run(self, tables: &LightTables, sky: bool) -> Done {
        let mut snapshot = BulkLightSnapshot {
            columns: self.columns,
            updates: Vec::new(),
        };
        let mut changed = LightChanges::default();
        relight(
            &mut snapshot,
            tables,
            sky,
            &self.positions,
            false,
            &mut changed,
        );
        Done::BulkLit(self.seq, snapshot.updates, changed)
    }
}

impl ChunkState {
    /// Keep columns resident until the worker's light writes can be saved with
    /// their block changes.
    pub(super) fn bulk_light_holds(&self, key: Column) -> bool {
        self.bulk_light.as_ref().is_some_and(|batch| {
            self.lighting
                .get(&key)
                .is_some_and(|job| job.seq == batch.sequence())
        })
    }

    /// Snapshot only columns the batch can reach. An overlapping whole-column
    /// job still uses the inline path and its existing edit replay.
    pub(super) fn queue_bulk_light(
        &mut self,
        world: &World,
        positions: &mut Vec<Position>,
    ) -> bool {
        if positions.len() <= INLINE_RELIGHT_MAX {
            return false;
        }
        // LOOKUP: edits may share a column; collect each halo only once.
        let owners: FxHashSet<Column> = positions
            .iter()
            .map(|&(x, _, z)| (x >> 4, z >> 4))
            .collect();
        let mut columns = FxHashMap::default(); // LOOKUP
        for (x, z) in owners {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let key = (x + dx, z + dz);
                    if columns.contains_key(&key) {
                        continue;
                    }
                    if self.lighting.contains_key(&key) || world.dirty_light.contains(&key) {
                        return false;
                    }
                    if let Some(chunk) = world.chunks.resident_get(&key).filter(|chunk| chunk.lit) {
                        columns.insert(key, Arc::clone(chunk));
                    }
                }
            }
        }
        if columns.is_empty() {
            return false;
        }

        self.sequence += 1;
        let seq = self.sequence;
        // ORDER-FREE: the result retires these entries together.
        for &key in columns.keys() {
            self.lighting.insert(
                key,
                LightJob {
                    seq,
                    snapshot: Some(self.light_edit_sequence),
                },
            );
        }
        self.bulk_light = Some(BulkLight::Queued(Box::new(BulkLightWork {
            seq,
            columns,
            positions: std::mem::take(positions),
        })));
        true
    }

    pub(super) fn receive_bulk_light(
        &mut self,
        world: &mut World,
        seq: u64,
        updates: Vec<LightUpdate>,
        mut changed: LightChanges,
    ) {
        if !matches!(self.bulk_light, Some(BulkLight::Running(current)) if current == seq) {
            return;
        }
        self.bulk_light = None;
        let packet_layers = std::mem::take(&mut self.bulk_packet_layers);
        let mut resident = FxHashSet::default(); // LOOKUP
        // ORDER-FREE: all columns in the finished batch retire together.
        self.lighting.retain(|&key, job| {
            if job.seq != seq {
                return true;
            }
            if job.snapshot.is_some() {
                resident.insert(key);
            }
            false
        });
        changed.retain_layers(|(x, section, z)| {
            let key = (x, z);
            resident.contains(&key).then(|| {
                packet_layers.get(&key).map_or([true; 2], |layers| {
                    layers.map(|mask| !mask.contains((section + 1) as usize))
                })
            })
        });
        for (x, z, section, light) in updates {
            let key = (x, z);
            if !resident.contains(&key) {
                continue;
            }
            let light = if packet_layers.contains_key(&key) {
                let written = changed.written_layers_at((x, section as i32, z));
                let mask = match written {
                    [false, false] => continue,
                    [true, true] => 0xff,
                    [true, false] => 0xf0,
                    [false, true] => 0x0f,
                };
                if mask == 0xff {
                    light
                } else {
                    let Some(chunk) = world.chunks.resident_get(&key) else {
                        continue;
                    };
                    let previous = &chunk.sections[section].light;
                    let mut combined = light.to_array();
                    for (index, cell) in combined.iter_mut().enumerate() {
                        *cell = (*cell & mask) | (previous.get(index) & !mask);
                    }
                    Light::packed(combined)
                }
            } else {
                light
            };
            world
                .chunks
                .set_section_light(x, section, z, light, &mut changed);
        }
        Self::mark_light_changes(world, &changed);
        let missing = Self::light_jobs_beside_unlit(world, &changed);
        world.dirty_light.extend(missing);
        for key in resident {
            if matches!(world.chunk_resends.get(&key), Some(ChunkResend::WaitingLight { from_seq }) if seq >= *from_seq)
                && !world.dirty_light.contains(&key)
            {
                world.chunk_resends.insert(key, ChunkResend::Ready);
            }
        }
        self.prune_light_log();
        self.relight_edits(world);
    }
}

impl<A: super::AuxiliaryJobs> ChunkStreamer<A> {
    /// Apply a server light packet to a resident column. Any pending bulk
    /// result may still publish the light layers the packet did not supply.
    pub fn apply_remote_light_layers(
        &mut self,
        world: &mut World,
        key: (i32, i32),
        layers: &[SectionLight],
        sky: bool,
    ) -> Option<Vec<usize>> {
        let chunk = world.chunks.resident_get_mut(&key)?;
        if let Some(batch) = &self.state.bulk_light
            && let Some(job) = self.state.lighting.get(&key)
            && job.seq == batch.sequence()
            && job.snapshot.is_some()
        {
            let received = self.state.bulk_packet_layers.entry(key).or_default();
            for (section, (sky_layer, block_layer)) in
                layers.iter().take(chunk.sections.len() + 2).enumerate()
            {
                if sky && sky_layer.is_some() {
                    received[0].insert(section);
                }
                if block_layer.is_some() {
                    received[1].insert(section);
                }
            }
        }
        Some(crate::light::update_light_layers(
            Arc::make_mut(chunk),
            layers,
            sky,
        ))
    }

    pub(super) fn schedule_bulk_light(&mut self) {
        match self.state.bulk_light.take() {
            Some(BulkLight::Queued(work)) => {
                self.state.bulk_light = Some(BulkLight::Running(work.seq));
                // No single column unload owns the lifetime of this batch.
                self.submit(None, 0, Job::BulkLight(work, self.state.sky_light));
            }
            state => self.state.bulk_light = state,
        }
    }
}
