//! The optional clientbound data for one section: each cell's mod-published connection group and
//! appearance (`LevelRef::set_connection_group`, `LevelRef::set_appearance`). The associated
//! vanilla column or block update comes first in the same bundle. For a column these sections
//! describe its complete sparse map; for a block update an entry holding neither clears that cell.
use crate::{
    Error, Result,
    buf::{Codec, Reader, SectionPos},
};
use sunrise_core::vanilla_bytes::Writer;

pub const CHANNEL: &str = "sunrise:connection_groups";
pub const VERSION: &str = "3";
const CELLS: usize = 16 * 16 * 16;
const HAS_GROUP: u8 = 1;
const HAS_APPEARANCE: u8 = 2;

/// The 12-bit relative position in a `SectionBlocksUpdate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell(u16);

impl Cell {
    pub const fn of([x, y, z]: [i32; 3]) -> Self {
        Self(((x & 15) << 8 | (z & 15) << 4 | (y & 15)) as u16)
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }

    pub fn at(self, [x, y, z]: [i32; 3]) -> [i32; 3] {
        let cell = i32::from(self.0);
        [
            x << 4 | cell >> 8,
            y << 4 | cell & 15,
            z << 4 | (cell >> 4) & 15,
        ]
    }
}

/// What a cell presents to its neighbours' connected textures in place of its own state
/// (NeoForge's `IBlockExtension.getAppearance`), as published data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Appearance {
    /// The presented block state's numeric id.
    pub state: u32,
    /// The sides (`getAppearance`'s `side`) it is presented on: bit 0 down, 1 up, 2 north,
    /// 3 south, 4 west, 5 east. Never 0.
    pub faces: u8,
}

impl Appearance {
    /// Every side.
    pub const ALL_FACES: u8 = 0b11_1111;

    /// The state presented on `side` (a `Direction` index, down 0 to east 5), if `side` is one
    /// of [`Self::faces`].
    #[inline]
    pub const fn on(self, side: u8) -> Option<u32> {
        if side < 6 && self.faces & (1 << side) != 0 {
            Some(self.state)
        } else {
            None
        }
    }
}

/// The mod-published derived visual data of one cell. A cell holds an entry only while one of
/// the two is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Link {
    pub group: Option<u64>,
    pub appearance: Option<Appearance>,
}

impl Link {
    /// A cell with only a connection group.
    pub const fn of_group(group: u64) -> Self {
        Self {
            group: Some(group),
            appearance: None,
        }
    }

    /// The cell's entry, `None` when neither is set.
    pub const fn some(group: Option<u64>, appearance: Option<Appearance>) -> Option<Self> {
        if group.is_none() && appearance.is_none() {
            None
        } else {
            Some(Self { group, appearance })
        }
    }

    /// `old` with its group replaced, keeping its appearance.
    pub const fn with_group(old: Option<Self>, group: Option<u64>) -> Option<Self> {
        let appearance = match old {
            Some(link) => link.appearance,
            None => None,
        };
        Self::some(group, appearance)
    }

    /// `old` with its appearance replaced, keeping its group.
    pub const fn with_appearance(
        old: Option<Self>,
        appearance: Option<Appearance>,
    ) -> Option<Self> {
        let group = match old {
            Some(link) => link.group,
            None => None,
        };
        Self::some(group, appearance)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub cell: Cell,
    pub group: Option<u64>,
    pub appearance: Option<Appearance>,
}

impl Entry {
    /// The entry carrying `link`; `None` clears the cell.
    pub const fn new(cell: Cell, link: Option<Link>) -> Self {
        match link {
            Some(Link { group, appearance }) => Self {
                cell,
                group,
                appearance,
            },
            None => Self {
                cell,
                group: None,
                appearance: None,
            },
        }
    }

    /// What the cell holds after this entry, `None` for a clear.
    pub const fn link(&self) -> Option<Link> {
        Link::some(self.group, self.appearance)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub pos: [i32; 3],
    pub entries: Vec<Entry>,
}

impl Section {
    /// Worst case is 17 bytes per cell, well under the Play payload limit.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.entries.len() > CELLS {
            return Err(Error::new("connection groups: too many section entries"));
        }
        let mut w = Writer::new();
        SectionPos::write(&self.pos, &mut w);
        w.varint(self.entries.len() as i32);
        for entry in &self.entries {
            w.u16(entry.cell.0);
            let mut flags = 0;
            if entry.group.is_some() {
                flags |= HAS_GROUP;
            }
            if entry.appearance.is_some() {
                flags |= HAS_APPEARANCE;
            }
            w.u8(flags);
            if let Some(group) = entry.group {
                w.i64(group as i64);
            }
            if let Some(appearance) = entry.appearance {
                if appearance.faces == 0 || appearance.faces & !Appearance::ALL_FACES != 0 {
                    return Err(Error::new(
                        "connection groups: appearance faces out of range",
                    ));
                }
                w.varint(appearance.state as i32);
                w.u8(appearance.faces);
            }
        }
        Ok(w.data)
    }

    pub fn decode(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        let pos = SectionPos::read(&mut r)?;
        let count = r.count(CELLS)?;
        let mut entries = Vec::with_capacity(count.min(r.remaining() / 3));
        let mut seen = [0_u64; CELLS / 64];
        for _ in 0..count {
            let cell = r.u16()?;
            let index = usize::from(cell);
            let Some(word) = seen.get_mut(index / 64) else {
                return Err(Error::new("connection groups: cell outside section"));
            };
            let bit = 1 << (index % 64);
            if *word & bit != 0 {
                return Err(Error::new("connection groups: repeated cell"));
            }
            *word |= bit;
            let flags = r.u8()?;
            if flags & !(HAS_GROUP | HAS_APPEARANCE) != 0 {
                return Err(Error::new("connection groups: unknown entry flags"));
            }
            let group = if flags & HAS_GROUP != 0 {
                Some(r.i64()? as u64)
            } else {
                None
            };
            let appearance = if flags & HAS_APPEARANCE != 0 {
                let state = r.varint()?;
                let faces = r.u8()?;
                if state < 0 || faces == 0 || faces & !Appearance::ALL_FACES != 0 {
                    return Err(Error::new("connection groups: invalid appearance"));
                }
                Some(Appearance {
                    state: state as u32,
                    faces,
                })
            } else {
                None
            };
            entries.push(Entry {
                cell: Cell(cell),
                group,
                appearance,
            });
        }
        if r.remaining() != 0 {
            return Err(Error::new("connection groups: trailing section bytes"));
        }
        Ok(Self { pos, entries })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_preserves_zero_and_clears_and_rejects_repeated_cells() {
        let pos = [-1, -4, 2];
        let mut section = Section {
            pos,
            entries: vec![
                Entry::new(Cell::of([-1, -64, 47]), Some(Link::of_group(0))),
                Entry::new(Cell::of([-16, -49, 32]), None),
            ],
        };
        let decoded = Section::decode(&section.encode().unwrap()).unwrap();
        assert_eq!(decoded, section);
        assert_eq!(decoded.entries[0].cell.at(pos), [-1, -64, 47]);
        assert_eq!(decoded.entries[1].cell.at(pos), [-16, -49, 32]);
        assert_eq!(decoded.entries[1].link(), None);
        section.entries.push(section.entries[0]);
        assert!(Section::decode(&section.encode().unwrap()).is_err());
    }

    #[test]
    fn an_entry_carries_its_appearance_beside_or_without_a_group() {
        let grass = Appearance {
            state: 9,
            faces: 1 << 1,
        };
        let section = Section {
            pos: [0, 4, 0],
            entries: vec![
                Entry::new(Cell::of([1, 64, 1]), Link::some(None, Some(grass))),
                Entry::new(Cell::of([2, 64, 1]), Link::some(Some(5), Some(grass))),
            ],
        };
        let bytes = section.encode().unwrap();
        let decoded = Section::decode(&bytes).unwrap();
        assert_eq!(decoded, section);
        assert_eq!(
            decoded.entries[0].link(),
            Some(Link {
                group: None,
                appearance: Some(grass)
            })
        );
        assert_eq!(decoded.entries[1].link().unwrap().group, Some(5));

        // An appearance on no side, or on a seventh, is refused on both ends.
        let mut empty = section.clone();
        empty.entries[0].appearance = Some(Appearance { state: 9, faces: 0 });
        assert!(empty.encode().is_err());
        // A lone appearance entry ends with its flags, state and faces bytes.
        let one = Section {
            pos: [0, 4, 0],
            entries: vec![section.entries[0]],
        }
        .encode()
        .unwrap();
        let faces = one.len() - 1;
        assert_eq!(one[faces], 1 << 1);
        assert!(Section::decode(&one).is_ok());
        let mut seventh = one.clone();
        seventh[faces] = 1 << 6;
        assert!(Section::decode(&seventh).is_err());
        let mut flags = one;
        flags[faces - 2] = 4;
        assert!(Section::decode(&flags).is_err());
    }

    #[test]
    fn a_link_keeps_the_other_half_and_empties_to_none() {
        let grass = Appearance {
            state: 9,
            faces: Appearance::ALL_FACES,
        };
        let grouped = Some(Link::of_group(3));
        let both = Link::with_appearance(grouped, Some(grass));
        assert_eq!(
            both,
            Some(Link {
                group: Some(3),
                appearance: Some(grass)
            })
        );
        assert_eq!(
            Link::with_group(both, None).unwrap().appearance,
            Some(grass)
        );
        assert_eq!(Link::with_appearance(both, None), grouped);
        assert_eq!(Link::with_group(grouped, None), None);
        assert_eq!(grass.on(1), Some(9));
        assert_eq!(
            Appearance {
                state: 9,
                faces: 1 << 2
            }
            .on(1),
            None
        );
        assert_eq!(grass.on(6), None);
    }
}
