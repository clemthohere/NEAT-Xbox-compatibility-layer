//! The recorder's part of the path traced light ([`super::super::paths`]): programs of ours before and behind dispatches of the engine's.
use std::sync::PoisonError;

use super::*;
use crate::render::paths::passes::{self, Own, Program, Scenes, groups};
use crate::render::paths::{self, Role, World, told};
use crate::render::rays;

/// What this recorder has done of ours since its segment began.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Done {
    /// The lamps, the sun and the sky were taken over; the light of the frame was asked for.
    lit: bool,
    gathered: bool,
    /// What the engine's own rays of the sun read of the materials was taken over.
    noted: bool,
    /// What the engine's shadows of the sun, its glass and its water read was: ours is laid over theirs.
    sunlit: bool,
    glass: bool,
    water: bool,
}

/// A program of ours, and its groups.
type Step = (Program, [u32; 3]);

const ONCE: [u32; 3] = [1; 3];

fn every([w, h]: [u32; 2]) -> [u32; 3] {
    [w, h, 1]
}

impl Recorder {
    /// Before a dispatch of the engine's that ours has to do with, its tables being bound already.
    ///
    /// # Safety
    /// See [`Recorder::begin`]; a list is open.
    pub(super) unsafe fn before(&mut self, list: &List, pipe: Pipe, role: Role) {
        use Program::*;
        let Some((world, own)) = paths::there() else { return };
        let Some(picture) = paths::picture() else { return };
        self.ours();
        let full = every(groups(picture, 8));
        // SAFETY: the caller's, all the way down.
        unsafe {
            match role {
                Role::Probes => {
                    self.note_scenes(pipe);
                    self.beside_theirs(list, pipe, &world, own, &[(Records, ONCE)]);
                }
                Role::Lights if !std::mem::replace(&mut self.done.lit, true) => {
                    let steps = [(LampsBegin, ONCE), (LampsMask, [64, 1, 1]), (LampsCopy, [4, 1, 1]), (Sky, [4, 4, 1]), (Clouds, [32, 32, 1]), (SkyFine, [32, 32, 1])];
                    self.beside_theirs(list, pipe, &world, own, &steps);
                }
                // (Each time: the tables may move from frame to frame.)
                Role::Materials => _ = self.beside_theirs(list, pipe, &world, own, &[(Materials, ONCE)]),
                Role::Series => _ = self.beside_theirs(list, pipe, &world, own, &[(Series, ONCE)]),
                Role::SunRecords => _ = self.beside_theirs(list, pipe, &world, own, &[(SunRecords, ONCE)]),
                Role::SunRays(entry) => {
                    self.note_sun_scene(pipe, entry);
                    if !std::mem::replace(&mut self.done.noted, true) {
                        self.beside_theirs(list, pipe, &world, own, &[(SunRecords, ONCE)]);
                    }
                }
                Role::LampShadows => _ = self.beside_theirs(list, pipe, &world, own, &[(NightInputs, ONCE)]),
                Role::SunFirst if paths::running() => self.done.sunlit = self.beside_theirs(list, pipe, &world, own, &[(SunInputs, ONCE)]),
                Role::GatherA | Role::GatherB if !std::mem::replace(&mut self.done.gathered, true) => {
                    let Some(scenes) = self.scenes() else {
                        paths::rests();
                        return;
                    };
                    if !paths::begins() {
                        return;
                    }
                    // (The kinds of its last gather read the same things by other registers.)
                    let steps = if role == Role::GatherA {
                        [(PictureA, full), (LampsSameA, [4, 1, 1]), (BeginA, ONCE), (PaintA, full)]
                    } else {
                        [(PictureB, full), (LampsSameB, [4, 1, 1]), (BeginB, ONCE), (PaintB, full)]
                    };
                    if self.beside_theirs(list, pipe, &world, own, &steps) {
                        self.traced(list, &world, own, &scenes, picture, Frame::Light);
                    } else {
                        paths::rests();
                    }
                }
                Role::Glass if paths::running() => {
                    let Some(scenes) = self.scenes() else { return };
                    self.done.glass = self.beside_theirs(list, pipe, &world, own, &[(GlassInputs, full)]);
                    if self.done.glass {
                        self.traced(list, &world, own, &scenes, picture, Frame::Glass);
                    }
                }
                Role::Water if paths::running() => {
                    let Some(scenes) = self.scenes() else { return };
                    self.done.water = self.beside_theirs(list, pipe, &world, own, &[(WaterBegin, ONCE), (WaterInputs, full)]);
                    if self.done.water {
                        self.traced(list, &world, own, &scenes, picture, Frame::Water);
                    }
                }
                _ => {}
            }
        }
    }

    /// Behind one, or where it would have been.
    ///
    /// # Safety
    /// As [`Self::before`].
    pub(super) unsafe fn behind(&mut self, list: &List, pipe: Pipe, role: Role) {
        use Program::*;
        let done = self.done;
        match role {
            Role::SunLast => self.done.sunlit = false,
            Role::Glass => self.done.glass = false,
            Role::Water => self.done.water = false,
            _ => {}
        }
        if !paths::running() {
            return;
        }
        let Some((world, own)) = paths::there() else { return };
        let Some(picture) = paths::picture() else { return };
        self.ours();
        let full = every(groups(picture, 8));
        let steps: &[Step] = match role {
            Role::SunLast if done.sunlit => {
                if let Some(scenes) = self.scenes() {
                    // SAFETY: the caller's.
                    unsafe { self.traced(list, &world, own, &scenes, picture, Frame::Sun) };
                }
                return;
            }
            Role::Haze => &[(FogLight, full), (AirKnown, ONCE)],
            Role::Light => &[(PutLight, full), (PutWaves, every(groups(picture, 16)))],
            Role::Matter => &[(Matter, full)],
            Role::Gleam => &[(PutGleam, full)],
            Role::GleamBlur => &[(PutGleamBlur, full)],
            Role::Cones => &[(WideCone, full)],
            Role::ProbePlaces if Role::OfProbes.skipped() => &[(NoProbes, [64, 32, 1])],
            Role::MirrorTiles if Role::OfMirrors.skipped() => &[(NoTiles, ONCE)],
            Role::Glass if done.glass => &[(GlassPut, full)],
            Role::Water if done.water => &[(WaterPut, full)],
            Role::LampTiles => &[(LampsNone, ONCE), (LampsKnown, [16, 1, 1]), (LampsTaken, every(groups(picture, 64)))],
            _ => return,
        };
        // SAFETY: the caller's.
        unsafe { self.beside_theirs(list, pipe, &world, own, steps) };
    }

    /// Runs programs of ours with the tables of the engine's dispatch. `false`: there are none.
    unsafe fn beside_theirs(&mut self, list: &List, pipe: Pipe, world: &World, own: &Own, steps: &[Step]) -> bool {
        // SAFETY: the caller's; every program runs with the root signature and the plan it was made with.
        unsafe {
            let Some(roots) = self.tables_now(pipe) else { return false };
            self.world = world.va;
            // (What the engine said waits says nothing of ours: they wait for everything, and what comes behind them does.)
            self.tracker.memory();
            self.tracker.emit(list);
            for &(program, [x, y, z]) in steps {
                let Some(given) = own.given(program) else { return false };
                self.mark(kind_of(program.name()), || format!("paths: {}", program.name()));
                let state = own.state(program);
                self.state = state.as_raw() as usize;
                list.SetPipelineState(state);
                self.inputs(list, pipe, &roots, &given.signature, &given.plan, 0);
                list.Dispatch(x, y, z);
                passes::seen(list);
            }
        }
        self.tracker.memory();
        self.worked = true;
        true
    }

    /// Runs the programs that trace, on their own root signature.
    unsafe fn traced(&mut self, list: &List, world: &World, own: &Own, scenes: &Scenes, picture: [u32; 2], what: Frame) {
        let r = self.shared();
        let words = match what {
            Frame::Sun => paths::sun_words(scenes.near),
            Frame::Light => paths::words(scenes.near),
            Frame::Glass => paths::pane_words(scenes.near, false),
            Frame::Water => paths::pane_words(scenes.near, true),
        };
        let Some(words) = words else { return };
        let sun = match what {
            Frame::Sun => std::mem::take(&mut *paths::SUN_SCENE.lock().unwrap_or_else(PoisonError::into_inner)),
            _ => 0,
        };
        let sun = self.scene_at(sun);
        self.tracker.emit(list);
        rays::barrier(list);
        // SAFETY: the caller's; the buffers of a frame outlive it ([`paths::frame`]), and what the programs read was taken over just before.
        unsafe {
            let unsorted = matches!(what, Frame::Light) && paths::others_turn();
            let mut mark = |name: &'static str| {
                self.mark(kind_of(name) | u64::from(unsorted) << 61, || if unsorted { format!("{name} (unsorted)") } else { name.to_owned() });
            };
            let run = passes::Run::new(list, own, world, &r.signatures[2], scenes, r.views.shifts_at(), &words, picture, unsorted, &mut mark);
            match what {
                Frame::Light => {
                    let run = run.light(&words);
                    if let Some(to) = told::due(&r.device, crate::render::frames::now()) {
                        run.notes(to);
                        told::fetch(list);
                    }
                }
                Frame::Sun => run.sun(sun),
                Frame::Glass => run.panes(false, &words),
                Frame::Water => run.panes(true, &words),
            }
        }
        rays::barrier(list);
        // The list has another root signature and pipeline now than this recorder set.
        self.state = 0;
        self.sets[1] = Set::default();
        self.worked = true;
    }

    /// The engine's probes are traced next: through these structures.
    unsafe fn note_scenes(&mut self, pipe: Pipe) {
        // Buildings and ground at entry 1 of the second table, everything else near at 3.
        // SAFETY: the caller's.
        let at = unsafe {
            let Some(roots) = self.tables_now(pipe) else { return };
            let Some(i) = roots.table_at(1) else { return };
            [1, 3].map(|entry| self.structure_named(1, i, entry).unwrap_or(0))
        };
        *paths::SCENES.lock().unwrap_or_else(PoisonError::into_inner) = at;
    }

    /// And the near things for its sun.
    unsafe fn note_sun_scene(&mut self, pipe: Pipe, entry: u32) {
        // SAFETY: the caller's.
        let at = unsafe {
            let Some(roots) = self.tables_now(pipe) else { return };
            let Some(i) = roots.table_at(1) else { return };
            self.structure_named(1, i, entry).unwrap_or(0)
        };
        *paths::SUN_SCENE.lock().unwrap_or_else(PoisonError::into_inner) = at;
    }

    /// A structure of instances and where in the pool their triangles are, if it is built.
    fn scene_at(&self, at: u64) -> Option<(u64, u64)> {
        let r = self.shared();
        let there = at != 0 && r.rays.at(at).is_some_and(|(_, built)| built.is_some());
        there.then(|| (at, r.rays.beside(at).map_or(r.nothing.va, |place| r.rays.pool() + place)))
    }

    fn scenes(&self) -> Option<Scenes> {
        let r = self.shared();
        let [first, second] = *paths::SCENES.lock().unwrap_or_else(PoisonError::into_inner);
        let far = self.scene_at(first)?;
        let near = self.scene_at(second);
        let other = near.unwrap_or(far);
        Some(Scenes { scenes: [far.0, other.0], places: [far.1, other.1], pool: r.rays.pool(), near: near.is_some() })
    }
}

/// What the programs that trace are asked for.
#[derive(Clone, Copy)]
enum Frame {
    Light,
    Sun,
    Glass,
    Water,
}

/// A kind of work for the card's clock, by its name (one of ours is always the same string).
fn kind_of(name: &'static str) -> u64 {
    name.as_ptr() as u64 | 1 << 62
}
