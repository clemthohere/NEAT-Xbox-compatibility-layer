//! The recorder's part of [`super::super::rays`]: structures are built, brought up to date, made smaller, and bound.
use super::super::micromaps::Moved;
use super::super::micromaps_bake::RECORD;
use super::super::rays::{self, ALLOW_COMPACTION, ALLOW_UPDATE, Built, Geometry, Inputs, NOWHERE, PACKED_HEAD, Program as Step, SMALL_HEAD, TOP};
use super::super::{records, tape};
use super::*;

/// Room for builds to work in, at first. A build that needs more gets it.
const BENCH: u64 = 32 << 20;
/// Threads of a group of our programs, and what one thread of the unpacking of triangles does.
const THREADS: u32 = 64;
const TRIANGLES_A_THREAD: u32 = 2;

/// Memory of the card's for what lies between the engine's data and a structure: unpacked triangles and corners, the builder's own notes, and
/// the sizes structures can be made smaller to. What one build wrote there is of no use to the next.
pub(super) struct Bench {
    buffer: ID3D12Resource,
    va: u64,
    bytes: u64,
    used: u64,
}

/// A structure the engine wants built.
struct Job {
    of: Inputs,
    to: u64,
    /// It is there already and its corners moved.
    again: bool,
    /// The engine's buffer that takes the size it can be made smaller to (0: none).
    size_to: usize,
    of_file: bool,
}

/// The words one of our programs is given.
#[derive(Clone, Copy)]
struct Given {
    all: [u32; 25],
    count: u32,
}

impl Given {
    fn new(words: &[&[u32]]) -> Given {
        let mut given = Given { all: [0; 25], count: 0 };
        for &w in words.iter().copied().flatten() {
            given.all[given.count as usize] = w;
            given.count += 1;
        }
        given
    }
}

/// One of our programs, with what it reads and writes.
struct Run {
    step: Step,
    words: Given,
    from: [u64; 2],
    to: u64,
    /// The second thing it writes, if it does.
    beside: u64,
    /// The materials' records, if it reads them.
    records: u64,
    groups: u32,
}

/// Geometry that is kept for later ([`super::super::micromaps`]): from where, to where in their memory, and how much.
struct Keep {
    from: ID3D12Resource,
    at: u64,
    to: u64,
    bytes: u64,
}

/// Builds that can run beside each other, and what has to run before them.
#[derive(Default)]
struct Batch {
    unpacking: Vec<Run>,
    /// What reads the same as the builds.
    beside: Vec<Run>,
    keeps: Vec<Keep>,
    builds: Vec<Build>,
    sizes: Vec<Size>,
}

/// Where a smaller size goes: into this buffer of the engine's, from the bench.
struct Size {
    buffer: ID3D12Resource,
    to: u64,
    bench: ID3D12Resource,
    from: u64,
}

struct Build {
    to: u64,
    of: Inputs,
    again: bool,
    /// Instances, where they are on the card.
    instances: u64,
    geometries: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    notes: u64,
    /// Where on the bench its smaller size goes, and the engine's buffer for that.
    size: Option<(u64, usize)>,
    /// Its double with micromaps moves along, or in its place; and what it works in.
    double: Option<(Moved, u64)>,
}

/// An address on the card as our programs take one: on 16 bytes, and what is left of it.
fn split(va: u64) -> (u64, u32) {
    (va & !15, (va & 15) as u32)
}

impl Recorder {
    /// The engine builds structures: for each its record (its sizes, the buffer for its smaller size, what it is made of), where it goes, and
    /// whether it is there already (empty: none of them).
    ///
    /// # Safety
    /// As [`Recorder::begin`]; records of the engine's.
    pub(crate) unsafe fn build(&mut self, records: &[usize], to: &[u64], again: &[u8]) {
        let job = |(i, (&record, &to)): (usize, (&usize, &u64))| {
            let again = again.get(i).is_some_and(|&a| a != 0);
            // SAFETY: the caller's.
            let (of, size_to) = unsafe { (get::<Inputs>(record + 0x28), get::<usize>(record + 0x20)) };
            let small = !again && of.kind != TOP && of.flags & ALLOW_COMPACTION != 0;
            Job { of, to, again, size_to: if small { size_to } else { 0 }, of_file: false }
        };
        let jobs: Vec<Job> = records.iter().zip(to).enumerate().map(job).collect();
        // SAFETY: the caller's.
        unsafe { self.structures(&jobs) };
    }

    /// The engine unpacks structures of the game's files: they are built out of the geometry that came with them.
    ///
    /// # Safety
    /// As [`Self::build`].
    pub(crate) unsafe fn unpack(&mut self, to: &[u64], records: &[usize]) {
        let known = records.iter().zip(to).filter(|(record, to)| **record != 0 && **to != 0);
        // SAFETY: the caller's.
        let jobs: Vec<Job> =
            known.map(|(&record, &to)| Job { of: unsafe { get(record + 0x28) }, to, again: false, size_to: 0, of_file: true }).collect();
        // SAFETY: the caller's.
        unsafe { self.structures(&jobs) };
    }

    /// The engine makes structures smaller: from where, to where.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(crate) unsafe fn make_small(&mut self, from: &[u64], to: &[u64]) {
        // SAFETY: the caller's, all the way down.
        unsafe {
            if from.is_empty() || !self.shared().rays.on() || !self.begin() {
                return;
            }
            self.barriers();
            self.traces();
            let r = self.shared();
            let list = self.list();
            self.mark(clock::STRUCTURES, || "structures for rays".into());
            self.tracker.memory();
            self.tracker.emit(&list);
            for (&from, &to) in from.iter().zip(to) {
                let (Some((_, Some(source))), Some((room, _))) = (r.rays.at(from), r.rays.found(to)) else {
                    r.why("a structure to be made smaller that was never built, or has no memory of ours");
                    continue;
                };
                if source.flags & ALLOW_COMPACTION == 0 || source.small {
                    r.why("a structure to be made smaller that was not built for it");
                    self.structures(&[Job { of: Inputs::of_nothing(), to, again: false, size_to: 0, of_file: false }]);
                    continue;
                }
                debug_assert!(room != 0);
                list.CopyRaytracingAccelerationStructure(to, from, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT);
                r.rays.made_small(from, to);
                r.rays.counts.made_small.fetch_add(1, Relaxed);
            }
            rays::barrier(&list);
            self.tracker.memory();
            self.worked = true;
        }
    }

    /// What the open list does reads or changes structures ([`super::recorder::Open::traces`]).
    fn traces(&mut self) {
        if let Some(open) = &mut self.open {
            open.traces = true;
        }
    }

    /// The structure an entry of a table names. One that was never built is one with nothing in it.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(super) unsafe fn structure_of(&mut self, n: usize, i: usize, entry: u32) -> u64 {
        self.traces();
        let r = self.shared();
        // SAFETY: the caller's.
        match unsafe { self.structure_named(n, i, entry) } {
            Some(at) if r.rays.at(at).is_some_and(|(_, built)| built.is_some()) => at,
            // (Nothing is shown there, or nobody built it.)
            other => {
                if let Some(at) = other
                    && r.rays.on()
                {
                    r.why_of("a structure for rays that was not built", || format!("{at:#x}"));
                }
                r.rays.nothing
            }
        }
    }

    /// The address in the record there, whether something is built at it or not.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(super) unsafe fn structure_named(&mut self, n: usize, i: usize, entry: u32) -> Option<u64> {
        // SAFETY: the caller's; a record of ours has eight words.
        let at = unsafe {
            let record = self.cell(n, i, entry).record;
            if record == 0 { None } else { records::structure_of(&get::<records::Words>(record as usize)) }
        };
        at.filter(|&at| at != 0)
    }

    unsafe fn structures(&mut self, jobs: &[Job]) {
        // SAFETY: the caller's, all the way down.
        unsafe {
            if jobs.is_empty() || !self.shared().rays.on() || !self.begin() {
                return;
            }
            self.barriers();
            self.traces();
            let r = self.shared();
            let mut batch = Batch::default();
            let since = Instant::now();
            for job in jobs {
                if let Err(why) = self.prepare(&mut batch, job) {
                    r.why(&why);
                    // Rays may come to it nevertheless: then there is nothing in it.
                    if let Some((room, None)) = r.rays.at(job.to)
                        && room >= r.rays.least
                        && job.of.count != 0
                    {
                        let _ = self.prepare(&mut batch, &Job { of: Inputs::of_nothing(), to: job.to, again: false, size_to: 0, of_file: false });
                    }
                }
            }
            self.finish(&mut batch);
            if jobs.iter().any(|j| j.of.kind == TOP) {
                self.micromaps();
            }
            r.rays.counts.recording.fetch_add(since.elapsed().as_nanos() as u64, Relaxed);
            if listing::scene() {
                for job in jobs.iter().filter(|j| j.of.kind == TOP) {
                    let mut instances = vec![0u8; 64 * job.of.count as usize];
                    if r.space.read(r.space.title_address(job.of.at), instances.as_mut_ptr(), instances.len() as u64) {
                        listing::lay(format!("-top-{:x}.bin", job.to), instances);
                    }
                }
            }
            if listing::on() {
                let pipe = if self.compute_queue { Pipe::Async } else { Pipe::Compute };
                let what: Vec<String> = jobs.iter().map(|j| format!("{:#x}{} of {}", j.to, if j.again { " again" } else { "" }, j.of.count)).collect();
                self.write_down(pipe, &format!("structures {}", what.join(", ")), None, None, None);
            }
        }
    }

    /// Keeps all that rays can hit for files beside the frame's list, if it is wanted ([`listing::rays`]).
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(crate) unsafe fn keep_rays(&mut self) {
        // SAFETY: the caller's; buffers that live as long as the renderer.
        unsafe {
            if !listing::scene() || !self.begin() {
                return;
            }
            listing::lay("-structures.txt".into(), self.shared().rays.text().into_bytes());
            if !listing::rays() {
                return;
            }
            self.barriers();
            self.traces();
            let (list, r) = (self.list(), self.shared());
            self.tracker.memory();
            self.tracker.emit(&list);
            for (end, buffer, bytes) in r.rays.all() {
                listing::keep(&list, &r.device, end.into(), buffer, 0, bytes);
            }
            listing::lay("-past.txt".into(), r.rays.past().into_bytes());
            self.tracker.memory();
            self.worked = true;
        }
    }

    /// The card's address of bytes of the engine's (0: they are nowhere).
    fn on_card(&mut self, address: u64, len: u64) -> u64 {
        let space = &self.shared().space;
        let address = space.title_address(address);
        self.reach("a ray structure's input", address, len);
        self.reads_at(address, len);
        space.va(address)
    }

    /// Sees to it that the empty bench has room for so much.
    pub(super) unsafe fn room_on_bench(&mut self, bytes: u64) -> Result<(), String> {
        // SAFETY: the caller's.
        unsafe { self.make_room(&mut Batch::default(), bytes, 0) }
    }
    pub(super) fn bench_buffer(&self) -> (ID3D12Resource, u64) {
        let b = self.bench.as_ref().expect("a bench");
        (b.buffer.clone(), b.va)
    }

    /// Room on the bench, which was seen to have it.
    pub(super) fn bench(&mut self, bytes: u64) -> u64 {
        let b = self.bench.as_mut().expect("a bench");
        let at = b.used;
        b.used = (at + bytes).next_multiple_of(256);
        debug_assert!(b.used <= b.bytes);
        b.va + at
    }

    /// Adds a job to those that can run beside each other. What is in the way of it runs first.
    unsafe fn prepare(&mut self, batch: &mut Batch, job: &Job) -> Result<(), String> {
        let r = self.shared();
        let all = &r.rays;
        let top = job.of.kind == TOP;
        // SAFETY: the caller's: geometry the engine has described.
        let geometries = unsafe { job.of.geometries() };
        let (room, before) = all.found(job.to).ok_or_else(|| {
            const WHY: &str = "a structure without memory of ours";
            r.example(WHY, 12, || {
                let triangles: u32 = geometries.iter().map(Geometry::triangles).sum();
                let kind = if top { "instances" } else { "geometries" };
                let how = if job.of_file { "of a file" } else if job.again { "brought up to date" } else { "built" };
                format!("{:#x}, {how}, of {} {kind} with {triangles} triangles, flags {:#x}: {}", job.to, job.of.count, job.of.flags, all.whereabouts(job.to))
            });
            WHY
        })?;
        let sum = job.of.sum(&geometries);
        let again = job.again && before.is_some_and(|b| b.sum == sum && b.flags & ALLOW_UPDATE != 0);
        let sizes = match before {
            // (With the same sum it is made of the same: the driver says the same, too.)
            Some(b) if again && tape::on() => b.sizes,
            // (Asked now: what the engine was told once may have been for fewer instances.)
            _ => all.sizes(&job.of, &geometries),
        };
        if !again && sizes[0] > room {
            return Err("a structure that takes more than its memory".into());
        }
        let notes = sizes[if again { 2 } else { 1 }].max(256).next_multiple_of(256);

        // Where everything is, before anything is written down of it.
        let instances = if top { self.on_card(job.of.at, 64 * u64::from(job.of.count)) } else { 0 };
        if top && job.of.count != 0 && instances == 0 {
            return Err("a structure whose instances are nowhere".into());
        }
        let mut places = Vec::with_capacity(geometries.len());
        for g in &geometries {
            let [numbers, corners] = g.bytes();
            let numbers_at = if g.counts().0 != 0 { self.on_card(g.numbers_at(), numbers) } else { 0 };
            // (What says how to read small corners lies in front of them.)
            let head = if g.small() { SMALL_HEAD } else { 0 };
            let corners_at = match if corners != 0 { self.on_card(g.corners_at() - head, head + corners) } else { 0 } {
                0 => 0,
                at => at + head,
            };
            if numbers != 0 && g.counts().0 != 0 && numbers_at == 0 || corners != 0 && corners_at == 0 {
                return Err("a structure whose triangles are nowhere".into());
            }
            places.push([numbers_at, corners_at]);
        }

        if top && crash::on() {
            // SAFETY: the caller's.
            unsafe { self.look_at(job) };
        }
        // (An entry with the micromaps that is there already: the structure moves, or is built anew in its place.)
        let stays = |entry: &u32| again || before.is_some_and(|b| b.sum == sum) && all.micromaps().is_some_and(|m| m.stays(*entry, &geometries));
        let moves = if top { None } else { all.leaf_of(job.to).filter(stays) };
        let of_double = moves.zip(all.micromaps()).map_or(0, |(entry, m)| m.notes(entry).next_multiple_of(256));
        let descriptions = if top { 64 * u64::from(job.of.count) } else { 0 };
        let needs = notes + of_double + 512 + descriptions + geometries.iter().map(|g| g.unpacked().iter().sum::<u64>()).sum::<u64>();
        // SAFETY: the caller's.
        unsafe { self.make_room(batch, needs, job.to) }?;
        let mut build = Build { to: job.to, of: job.of, again, instances, geometries: Vec::with_capacity(geometries.len()), notes: 0, size: None, double: None };
        let triangles: u32 = geometries.iter().map(Geometry::triangles).sum();
        // (The word behind the triangles is the entry of the leaves.)
        let kept = if top { 4 * u64::from(job.of.count) } else { 4 * (geometries.len() as u64 + 3) + 4 * u64::from(triangles) };
        let leafy = geometries.iter().filter(|g| !g.solid()).map(Geometry::triangles).sum();
        let is = Built { flags: job.of.wanted(), sum, sizes, small: again && before.is_some_and(|b| b.small), of: [job.of.count, triangles, leafy], file: job.of_file };
        // SAFETY: the caller's.
        let leaf = all.micromaps().filter(|_| !top && !again && moves.is_none()).and_then(|m| unsafe { m.wants(&job.of, &geometries) });
        let entry = moves.or(leaf.as_ref().map(|l| l.entry));
        let place = all.built(job.to, is, kept, top, entry);
        let double = moves.zip(all.micromaps()).and_then(|(entry, m)| m.moves(entry, !again, all.now()));

        let mut first = 0;
        for (i, (g, &[mut numbers_at, mut corners_at])) in geometries.iter().zip(&places).enumerate() {
            let [numbers, corners] = g.unpacked();
            if numbers != 0 {
                let to = self.bench(numbers);
                let (from, at) = split(numbers_at);
                let end = self.end_of(g.numbers_at(), at);
                let words = Given::new(&[&[g.triangles(), at, end, g.counts().1, u32::from(g.turned())]]);
                batch.unpacking.push(Run { step: Step::Triangles, words, from: [from; 2], to, beside: 0, records: 0, groups: g.triangles().div_ceil(THREADS * TRIANGLES_A_THREAD) });
                numbers_at = to;
            } else if g.turned() {
                r.why("a geometry whose triangles are turned and not packed");
            }
            if corners != 0 {
                let to = self.bench(corners);
                let (from, at) = split(corners_at - SMALL_HEAD);
                let end = self.end_of(g.corners_at() - SMALL_HEAD, at);
                let words = Given::new(&[&[g.counts().1, at, end, g.stride() as u32, 0]]);
                batch.unpacking.push(Run { step: Step::Corners, words, from: [from; 2], to, beside: 0, records: 0, groups: g.counts().1.div_ceil(THREADS) });
                corners_at = to;
            }
            // (Rows of four floats, in the record itself.)
            let rows = match g.transform() {
                0 => [1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                // SAFETY: the caller's.
                at => unsafe { get(at as usize) },
            };
            let moved = if g.transform() == 0 {
                0
            } else {
                let (at, to) = self.room(48, 16);
                // SAFETY: room for them.
                unsafe { to.cast::<[f32; 12]>().write_unaligned(rows) };
                r.views.tables.va + at
            };
            build.geometries.push(g.for_card([moved, numbers_at, corners_at]));
            if let Some(leaf) = leaf.as_ref().filter(|l| place != NOWHERE && !l.places.is_empty()) {
                let unpacked = [numbers != 0, corners != 0];
                let plain = [g.numbers_at(), g.corners_at()];
                for (part, at) in [numbers_at, corners_at].into_iter().enumerate().filter(|p| p.1 != 0) {
                    let bytes = if unpacked[part] { g.unpacked()[part] } else { g.bytes()[part] };
                    let from = if unpacked[part] {
                        self.bench.as_ref().map(|b| (b.buffer.clone(), at - b.va))
                    } else {
                        let address = r.space.title_address(plain[part]);
                        r.space.place(address).filter(|_| r.space.room(address) >= bytes).map(|(buffer, at)| (buffer.clone(), at))
                    };
                    match from {
                        Some((from, at)) => batch.keeps.push(Keep { from, at, to: leaf.places[i][part], bytes }),
                        None => {
                            r.why("leaves whose geometry lies in two buffers");
                            all.micromaps().inspect(|m| m.without(leaf.entry));
                        }
                    }
                }
            }
            if place != NOWHERE {
                let ((from, at), (others, numbers_from)) = (split(corners_at), split(numbers_at));
                let here = if g.counts().1 == 0 { 0 } else { g.triangles() };
                let words = Given::new(&[
                    &rows.map(f32::to_bits),
                    &[here, first, i as u32, geometries.len() as u32],
                    &[g.corners_format(), if g.small() { 12 } else { g.stride() as u32 }, at, g.counts().1],
                    &[g.number_bytes(), numbers_from, place, triangles, entry.unwrap_or(NOWHERE)],
                ]);
                let of_nothing = r.nothing.va;
                let from = [if from == 0 { of_nothing } else { from }, if others == 0 { of_nothing } else { others }];
                batch.beside.push(Run { step: Step::Positions, words, from, to: all.pool(), beside: 0, records: 0, groups: here.div_ceil(THREADS).max(1) });
            }
            first += g.triangles();
        }
        if top && job.of.count != 0 {
            let (table, [low, high, entries]) = all.places();
            let (from, at) = split(instances);
            // (For the leaves: where the records of the materials are.)
            let (address, bytes) = r.views.records().map_or((0, 0), |(address, count)| (address, RECORD * count));
            let (records, records_at) = split(if address != 0 && all.micromaps().is_some() { self.on_card(address, bytes) } else { 0 });
            let bytes = if records != 0 { bytes.min(r.space.room(r.space.title_address(address))) as u32 } else { 0 };
            let leaves = all.micromaps().map_or(0, |m| m.list().1);
            let words = Given::new(&[&[job.of.count, at, place, low, high, entries], &[leaves, records_at, records_at + bytes]]);
            let beside = self.bench(descriptions);
            build.instances = beside;
            batch.unpacking.push(Run { step: Step::Instances, words, from: [from, table], to: all.pool(), beside, records, groups: job.of.count.div_ceil(THREADS) });
        }
        build.notes = self.bench(notes);
        build.double = double.map(|d| (d, self.bench(of_double)));
        if job.size_to != 0 {
            build.size = Some((self.bench(8), job.size_to));
        }
        batch.builds.push(build);

        let c = &all.counts;
        if top {
            c.of_instances.fetch_add(1, Relaxed);
            c.instances.fetch_add(job.of.count.into(), Relaxed);
        } else {
            if again { &c.updated } else { &c.built }.fetch_add(1, Relaxed);
            c.anew.fetch_add(u64::from(job.again && !again), Relaxed);
            c.of_files.fetch_add(u64::from(job.of_file), Relaxed);
            c.triangles.fetch_add(triangles.into(), Relaxed);
        }
        Ok(())
    }

    /// What the instances of a structure name that the builder must not see ([`crash`]): read from the card's memory, slowly.
    unsafe fn look_at(&self, job: &Job) {
        let r = self.shared();
        for i in 0..job.of.count {
            let mut d = [0u32; 16];
            // SAFETY: our own words; memory that was seen to be there.
            if !unsafe { r.space.read(r.space.title_address(job.of.at + 64 * u64::from(i)), d.as_mut_ptr().cast(), 64) } {
                r.why("instances that cannot be read");
                return;
            }
            let at = u64::from(d[14]) | u64::from(d[15]) << 32;
            let bad = match r.rays.at(at) {
                Some((_, Some(built))) if built.flags & !0x3f == 0 => None,
                Some((_, Some(_))) => Some("an instance of a structure with odd flags"),
                Some((_, None)) => Some("an instance of a structure nobody built"),
                None if at == 0 => Some("an instance of no structure"),
                None if r.rays.holds(at) => Some("an instance of a structure that was given back or never taken"),
                None => Some("an instance of a structure that is not ours"),
            };
            if let Some(why) = bad {
                r.why_of(why, || format!("{i} of {} for {:#x}: {d:x?}", job.of.count, job.to));
            }
            if d[..12].iter().any(|f| f & 0x7f80_0000 == 0x7f80_0000) {
                r.why_of("an instance that lies nowhere", || format!("{i} of {} for {:#x}: {d:x?}", job.of.count, job.to));
            }
        }
    }

    /// How far a program of ours may read from an address of the engine's on, counted from the 16 bytes it lies in (`at` behind them).
    fn end_of(&self, address: u64, at: u32) -> u32 {
        let space = &self.shared().space;
        (space.room(space.title_address(address)) + u64::from(at)).min(0xffff_fff0) as u32 & !3
    }

    /// Sees to it that the bench has room for a build. (`to`: what is built there twice is built one after the other.)
    unsafe fn make_room(&mut self, batch: &mut Batch, bytes: u64, to: u64) -> Result<(), String> {
        let full = self.bench.as_ref().is_none_or(|b| b.used + bytes > b.bytes);
        if full || batch.builds.iter().any(|b| b.to == to) {
            // SAFETY: the caller's.
            unsafe { self.finish(batch) };
        }
        if self.bench.as_ref().is_none_or(|b| bytes > b.bytes) {
            let r = self.shared();
            let bytes = bytes.next_power_of_two().max(BENCH);
            let buffer = rays::own_buffer(&r.device, bytes)?;
            // SAFETY: a plain query.
            let va = unsafe { buffer.GetGPUVirtualAddress() };
            if let Some(old) = self.bench.replace(Bench { buffer, va, bytes, used: 0 }) {
                r.rays.no_longer(old.buffer);
            }
        }
        Ok(())
    }

    /// Records everything of a batch.
    unsafe fn finish(&mut self, batch: &mut Batch) {
        let mut batch = std::mem::take(batch);
        if let Some(b) = &mut self.bench {
            b.used = 0;
        }
        if batch.builds.is_empty() {
            return;
        }
        let r = self.shared();
        // The engine's processor reads the sizes some frames from now. Until then they say nothing.
        for (at, object) in batch.builds.iter().filter_map(|b| b.size) {
            // SAFETY: the caller's: a buffer of the engine's, whose memory is there.
            unsafe {
                let address = r.space.title_address(self.arguments_in(object, 0));
                self.reach("a ray structure's size", address, 8);
                if let Some(p) = r.space.pointer(address) {
                    p.cast::<u64>().write_unaligned(0);
                }
                let (Some((buffer, to)), Some(bench)) = (r.space.place(address), &self.bench) else {
                    r.why("a structure's smaller size has nowhere to go");
                    continue;
                };
                batch.sizes.push(Size { buffer: buffer.clone(), to, bench: bench.buffer.clone(), from: at - bench.va });
            }
        }
        // SAFETY: the caller's.
        if !unsafe { self.begin() } {
            return;
        }
        let list = self.list();
        self.mark(clock::STRUCTURES, || "structures for rays".into());
        self.tracker.memory();
        self.tracker.emit(&list);
        if batch.programs() {
            self.state = 0;
            self.sets[1] = Set::default();
        }
        let crumb = |b: &Build| {
            self.crumb(|| format!("build {:#x} kind {} of {} flags {:#x}{}", b.to, b.of.kind, b.of.count, b.of.wanted(), if b.again { " again" } else { "" }));
        };
        // SAFETY: the caller's list.
        unsafe { batch.write(&r.rays, &list, crumb) };
        self.tracker.memory();
        self.worked = true;
    }
}

impl Batch {
    /// Programs of ours run for it.
    fn programs(&self) -> bool {
        !self.unpacking.is_empty() || !self.beside.is_empty()
    }

    /// Writes all of it into a list that whatever it reads was waited for in. `says` is told of each build before that is written.
    ///
    /// # Safety
    /// A list that is open, on the thread that has it; buffers and structures that are there until the card is through with it.
    unsafe fn write(&self, rays: &Rays, list: &List, mut says: impl FnMut(&Build)) {
        let since = Instant::now();
        // SAFETY: the caller's; programs of ours, whose root signature has these parameters.
        unsafe {
            // (The three that only the last program uses are always something.)
            let (nothing, _) = rays.places();
            let (leaves, _, seen) = rays.micromaps().map_or((nothing, 0, rays.pool()), |m| m.list());
            let run = |runs: &[Run]| {
                if runs.is_empty() {
                    return;
                }
                let mut last = None;
                list.SetComputeRootShaderResourceView(5, leaves);
                list.SetComputeRootUnorderedAccessView(7, seen);
                for step in runs {
                    if last != Some(step.step) {
                        last = Some(step.step);
                        list.SetPipelineState(rays.program(step.step));
                    }
                    list.SetComputeRoot32BitConstants(0, &step.words.all[..step.words.count as usize], 0);
                    list.SetComputeRootShaderResourceView(1, step.from[0]);
                    list.SetComputeRootShaderResourceView(2, step.from[1]);
                    list.SetComputeRootUnorderedAccessView(3, step.to);
                    list.SetComputeRootUnorderedAccessView(4, if step.beside != 0 { step.beside } else { step.to });
                    list.SetComputeRootShaderResourceView(6, if step.records != 0 { step.records } else { nothing });
                    list.Dispatch(step.groups, 1, 1);
                }
            };
            if self.programs() {
                list.SetComputeRootSignature(&rays.signature);
            }
            if !self.unpacking.is_empty() {
                run(&self.unpacking);
                rays::barrier(list);
                rays.counts.unpacked.fetch_add(self.unpacking.iter().filter(|r| r.step != Step::Instances).count() as u64, Relaxed);
            }
            run(&self.beside);
            if let Some(m) = rays.micromaps() {
                for k in &self.keeps {
                    list.CopyBufferRegion(m.kept().resource(), k.to, &k.from, k.at, k.bytes);
                }
            }
            for b in &self.builds {
                says(b);
                let flags = if b.again { rays.again(b.of.wanted()) } else { b.of.wanted() };
                let count = if b.of.kind == TOP { b.of.count } else { b.geometries.len() as u32 };
                let (to, kind, instances, source, notes) = (b.to, b.of.kind, b.instances, if b.again { b.to } else { 0 }, b.notes);
                let size = b.size.map(|(at, _)| D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                    DestBuffer: at,
                    InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
                });
                let build = move |list: &ID3D12GraphicsCommandList7, geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC]| {
                    let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                        DestAccelerationStructureData: to,
                        Inputs: rays::inputs(kind, flags, count, instances, geometries),
                        SourceAccelerationStructureData: source,
                        ScratchAccelerationStructureData: notes,
                    };
                    list.BuildRaytracingAccelerationStructure(&desc, size.as_ref().map(std::slice::from_ref));
                };
                if b.double.as_ref().is_none_or(|(d, _)| !d.alone) {
                    list.tell(&b.geometries, build, true);
                }
                if let Some((Moved { link, whole, .. }, notes)) = &b.double {
                    let (link, whole, notes) = (link.clone(), *whole, *notes);
                    let flags = if whole { link.flags() } else { rays.again(link.flags()) };
                    list.tell(&b.geometries, move |list, geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC]| link.build(list, geometries, whole, flags, notes), true);
                }
            }
            rays::barrier(list);
            for s in &self.sizes {
                list.CopyBufferRegion(&s.buffer, s.to, &s.bench, s.from, 8);
            }
            if !self.sizes.is_empty() {
                rays::barrier(list);
            }
        }
        rays.counts.writing.fetch_add(since.elapsed().as_nanos() as u64, Relaxed);
    }
}

/// (The least a packed buffer is, for a source that says nothing.)
const _: () = assert!(PACKED_HEAD == 12 && NOWHERE == u32::MAX);
