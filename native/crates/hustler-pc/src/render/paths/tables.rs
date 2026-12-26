//! What programs of ours read of the engine's, beside its own dispatches.
//!
//! A pass that runs next to one of the engine's reads the tables bound for that one. Which entry of which table stands for what is written down here for
//! each such place, in the same form as for the engine's own programs ([`Bindings`]): the recorder sets it the same way.
use crate::render::bindings::{Bindings, Constants, RawBuffer, StaticSampler};
use crate::render::desc::Stage;
use crate::render::plan::{Source, TableView};

/// `u247, space1`: our buffer ([`super::World`]). No root parameter of the engine's has that number.
pub(crate) const WORLD: u8 = 247;

/// The places, each with the inputs its programs share. Named for what is read there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kit {
    Records,
    SunRecords,
    SunInputs,
    NightInputs,
    Materials,
    Series,
    Lights,
    GatherA,
    GatherB,
    GlassInputs,
    WaterInputs,
    Light,
    Matter,
    Gleam,
    GleamBlur,
    Cones,
    ProbePlaces,
    MirrorTiles,
    LampTiles,
    Haze,
    GlassPut,
}

/// Shapes of views as the programs' data numbers them.
const LINE: u8 = 1;
const PLANE: u8 = 2;
const SPACE: u8 = 4;
const CUBE: u8 = 5;
const TEXELS: u8 = 10;
const RAW: u8 = 11;

/// An entry of the engine's tables: the table by its root parameter, and the entry.
type Entry = (u8, u32);

/// A raw buffer, whose bits of the shifts' word are at twice `shift`.
const fn raw(register: u8, (slot, entry): Entry, shift: u8) -> (u8, TableView) {
    (register, TableView { shift_index: shift, slot, entry, shape: RAW })
}

const fn view(register: u8, (slot, entry): Entry, shape: u8) -> (u8, TableView) {
    (register, TableView { shift_index: 0xff, slot, entry, shape })
}

/// What differs from one place to the next.
#[derive(Default)]
struct Reads<'a> {
    /// The words of `b0`, of which so many are declared.
    words: Vec<(u32, Source)>,
    count: u32,
    /// Constants from b128 on, raw buffers from t128 on: register, entry.
    constants: &'a [(u8, Entry)],
    raws: &'a [(u8, Entry)],
    views: Vec<(u8, TableView)>,
    writes: Vec<(u8, TableView)>,
    /// Entries whose view it takes by its number.
    numbers: &'a [Entry],
    /// It reads the tables' words itself.
    lists: bool,
    sampler: bool,
}

const FIRST: (u32, Source) = (4, Source::Table { slot: 0, packed: false });
const SECOND: (u32, Source) = (5, Source::Table { slot: 1, packed: false });
const fn shifts(word: u32) -> (u32, Source) {
    (word, Source::RawShifts)
}

impl Kit {
    pub(crate) const ALL: &[Kit] = {
        use Kit::*;
        &[
            Records,
            SunRecords,
            SunInputs,
            NightInputs,
            Materials,
            Series,
            Lights,
            GatherA,
            GatherB,
            GlassInputs,
            WaterInputs,
            Light,
            Matter,
            Gleam,
            GleamBlur,
            Cones,
            ProbePlaces,
            MirrorTiles,
            LampTiles,
            Haze,
            GlassPut,
        ]
    };

    pub(crate) fn bindings(self) -> Bindings {
        let none = Reads::default;
        match self {
            Kit::Records => Reads { words: vec![FIRST], count: 8, numbers: &[(0, 19)], lists: true, ..none() },
            Kit::SunRecords => Reads { words: vec![FIRST], count: 8, numbers: &[(0, 1), (0, 8), (0, 21)], lists: true, ..none() },
            Kit::SunInputs => Reads { words: vec![FIRST, SECOND], count: 8, numbers: &[(0, 42), (0, 52), (0, 62), (0, 63), (1, 0), (1, 4)], lists: true, ..none() },
            Kit::NightInputs => Reads { words: vec![FIRST, SECOND], count: 12, numbers: &[(0, 110), (0, 146), (1, 4)], lists: true, ..none() },
            Kit::Materials => Reads { words: vec![FIRST], count: 16, numbers: &[(0, 93)], lists: true, ..none() },
            Kit::Series => Reads { words: vec![SECOND], count: 16, lists: true, ..none() },
            Kit::Lights => Reads {
                words: vec![shifts(9)],
                count: 12,
                constants: &[(129, (0, 94)), (130, (1, 14)), (134, (1, 15))],
                raws: &[(128, (0, 17)), (130, (0, 26)), (131, (1, 1))],
                views: vec![
                    raw(0, (0, 25), 15),
                    raw(2, (0, 20), 13),
                    raw(3, (0, 27), 12),
                    view(10, (0, 31), TEXELS),
                    view(19, (0, 68), PLANE),
                    view(20, (0, 67), PLANE),
                    view(21, (0, 83), LINE),
                    view(33, (0, 90), CUBE),
                ],
                sampler: true,
                ..none()
            },
            Kit::GatherA | Kit::GatherB => Reads {
                words: vec![shifts(7)],
                count: 8,
                constants: &[(128, (1, 18)), (129, (0, 123)), (130, (1, 17))],
                raws: &[(128, (1, 3)), (129, (0, 28)), (130, (0, 31)), (131, (0, 23))],
                views: if self == Kit::GatherA {
                    vec![
                        view(3, (0, 86), PLANE),
                        view(5, (0, 94), PLANE),
                        view(6, (1, 5), PLANE),
                        view(7, (0, 58), PLANE),
                        view(11, (0, 100), PLANE),
                        view(14, (1, 8), PLANE),
                        view(16, (1, 10), PLANE),
                    ]
                } else {
                    vec![
                        view(4, (0, 86), PLANE),
                        view(6, (0, 94), PLANE),
                        view(7, (0, 58), PLANE),
                        view(12, (1, 5), PLANE),
                        view(16, (0, 100), PLANE),
                        view(20, (1, 8), PLANE),
                        view(22, (1, 10), PLANE),
                    ]
                },
                ..none()
            },
            Kit::GlassInputs => Reads {
                words: vec![shifts(11)],
                count: 12,
                constants: &[(128, (0, 129)), (129, (1, 20))],
                raws: &[(128, (0, 22)), (129, (1, 1))],
                views: vec![view(6, (0, 117), PLANE)],
                ..none()
            },
            Kit::WaterInputs => Reads {
                words: vec![SECOND, shifts(11)],
                count: 12,
                constants: &[(128, (0, 129)), (129, (1, 19))],
                raws: &[(128, (0, 22)), (129, (1, 1))],
                views: vec![view(5, (1, 4), PLANE), view(6, (1, 12), PLANE)],
                lists: true,
                ..none()
            },
            Kit::Light => Reads {
                count: 12,
                constants: &[(128, (1, 28)), (129, (0, 123)), (131, (0, 120))],
                views: vec![view(5, (0, 58), PLANE), view(12, (1, 8), PLANE)],
                writes: vec![view(4, (1, 20), PLANE), view(5, (1, 21), PLANE), view(6, (1, 22), PLANE), view(7, (1, 23), PLANE), view(10, (1, 26), PLANE)],
                ..none()
            },
            Kit::Matter => Reads {
                views: vec![view(6, (0, 73), PLANE), view(10, (0, 146), PLANE), view(11, (0, 94), PLANE), view(13, (0, 125), PLANE), view(14, (0, 158), PLANE)],
                ..none()
            },
            // (The last pass over what is mirrored and the last over the water: both name what they write by its number.)
            Kit::Gleam => Reads { words: vec![SECOND], count: 12, constants: &[(128, (0, 129))], numbers: &[(1, 16), (1, 18)], lists: true, ..none() },
            Kit::GleamBlur => Reads { count: 12, constants: &[(128, (0, 129))], writes: vec![view(0, (1, 5), PLANE), view(1, (1, 6), PLANE)], ..none() },
            Kit::Cones => Reads { writes: vec![view(0, (1, 7), PLANE)], ..none() },
            Kit::ProbePlaces => Reads { words: vec![shifts(6)], count: 12, constants: &[(129, (1, 8))], writes: vec![raw(0, (1, 5), 11)], ..none() },
            Kit::MirrorTiles => Reads { words: vec![shifts(10)], count: 12, writes: vec![raw(0, (1, 4), 15), raw(1, (1, 10), 14)], ..none() },
            Kit::LampTiles => Reads { words: vec![SECOND, shifts(7)], count: 12, views: vec![raw(0, (0, 27), 15)], numbers: &[(1, 1)], lists: true, ..none() },
            Kit::Haze => Reads {
                words: vec![shifts(8)],
                count: 12,
                constants: &[(128, (0, 101))],
                raws: &[(128, (0, 8))],
                views: vec![view(9, (1, 3), SPACE), view(15, (1, 4), PLANE), view(18, (1, 7), PLANE)],
                writes: vec![view(1, (1, 10), PLANE), view(2, (1, 12), PLANE)],
                ..none()
            },
            Kit::GlassPut => Reads { count: 12, constants: &[(128, (0, 129))], writes: vec![view(0, (1, 17), PLANE), view(1, (1, 19), PLANE)], ..none() },
        }
        .bindings()
    }
}

impl Reads<'_> {
    fn bindings(self) -> Bindings {
        // Trilinear between pixels, the nearest picture, held at the edges.
        let sampler = StaticSampler { filter: 20, address: [3; 3], lod_bias: 0.0, max_anisotropy: 1, comparison: 8, border: 0, min_lod: 0.0, max_lod: f32::MAX };
        let mut words = self.words;
        if self.count > 0 && words.iter().all(|w| w.0 != self.count - 1) {
            words.push((self.count - 1, Source::Zero));
        }
        Bindings {
            stage: Stage::Compute,
            words,
            static_samplers: vec![sampler; if self.sampler { 3 } else { 0 }],
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: vec![WORLD],
            system: self.lists,
            cbvs: self.constants.iter().map(|&(register, (slot, entry))| Constants { register, slot, entry }).collect(),
            raw_srvs: self.raws.iter().map(|&(register, (slot, entry))| RawBuffer { register, slot, entry, max_bytes: 0 }).collect(),
            structures: Vec::new(),
            srvs: self.views,
            bundle: 0,
            uavs: self.writes,
            samplers: Vec::new(),
            halves: Vec::new(),
            slot_entries: self.numbers.to_vec(),
            named: false,
            only_reads: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::rootsig;

    #[test]
    fn every_place_has_a_root_signature() {
        for (n, &kit) in Kit::ALL.iter().enumerate() {
            assert_eq!(kit as usize, n);
            let b = kit.bindings();
            assert!(b.srvs.windows(2).all(|w| w[0].0 < w[1].0) && b.uavs.windows(2).all(|w| w[0].0 < w[1].0), "{kit:?}: registers rise");
            assert!(b.slot_entries.is_sorted() && b.cbvs.is_sorted_by_key(|c| c.register) && b.raw_srvs.is_sorted_by_key(|r| r.register), "{kit:?}");
            // Two raw views never share their bits of the shifts' word.
            let mut bits: Vec<u8> = b.raw_srvs.iter().map(|r| r.register - 128).chain(b.srvs.iter().chain(&b.uavs).map(|v| v.1.shift_index).filter(|&s| s != 0xff)).collect();
            bits.sort_unstable();
            assert!(bits.windows(2).all(|w| w[0] < w[1]), "{kit:?}: {bits:?}");
            assert_eq!(bits.is_empty(), b.words.iter().all(|w| w.1 != Source::RawShifts), "{kit:?}");
            let made = rootsig::build(&[(Stage::Compute, &b)], false).unwrap_or_else(|why| panic!("{kit:?}: {why}"));
            assert_eq!(made.plan.stages.len(), 1);
        }
    }
}
