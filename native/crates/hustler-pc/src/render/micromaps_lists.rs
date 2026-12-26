//! The recorder's part of [`super::super::micromaps`]: what a frame's list does for them, behind the first list of instances it builds.
use super::super::micromaps::{HOLES_BYTES, PLACE, Todo};
use super::super::rays;
use super::*;

/// Cells of a mask's row and rows, in groups of a word a thread; and threads of a group that looks triangles up.
const HOLES_GROUPS: [u32; 2] = [1, 1024];
const PLACES_THREADS: u32 = 64;

impl Recorder {
    /// One step for the micromaps, if none was made in this frame.
    ///
    /// # Safety
    /// As [`Recorder::begin`]; a list is open, and what it built is through ([`rays::barrier`]).
    pub(super) unsafe fn micromaps(&mut self) {
        let r = self.shared();
        let Some(m) = r.rays.micromaps() else { return };
        // SAFETY: the caller's.
        if !unsafe { self.begin() } {
            return;
        }
        let Some(mut todo) = m.plan(r.rays.now(), &r.views, &r.space, r.rays.structures()) else { return };
        // SAFETY: the caller's, all the way down.
        unsafe {
            // (What was to be done is not: from here on nothing is right that counts on it.)
            if let Err(why) = self.work_on(&mut todo) {
                r.why(&why);
                m.give_up();
            }
        }
    }

    unsafe fn work_on(&mut self, todo: &mut Todo) -> Result<(), String> {
        let r = self.shared();
        let Some(m) = r.rays.micromaps() else { return Ok(()) };
        let whole = |bytes: u64| bytes.next_multiple_of(256);
        let answers: u64 = todo.holes.iter().map(|_| whole(HOLES_BYTES)).chain(todo.places.iter().map(|p| whole(PLACE * u64::from(p.triangles)))).sum();
        let of_links: u64 = todo.links.iter().map(|l| whole(l.notes.max(256))).sum();
        let builds: u64 = of_links + todo.doubles.iter().map(|d| d.notes.iter().map(|&n| whole(n.max(256))).sum::<u64>() + 256).sum::<u64>();
        // SAFETY: the caller's list; buffers that live as long as it runs; programs of ours, whose root signature has these parameters.
        unsafe {
            self.room_on_bench(answers + builds)?;
            let list = self.list();
            let back = m.back();
            let bench = self.bench_buffer();
            // From the bench, to the buffer the processor reads.
            let mut copies: Vec<(u64, u64, u64)> = Vec::new();
            if !todo.holes.is_empty() || !todo.places.is_empty() {
                self.mark(clock::STRUCTURES, || "leaves are looked at".into());
                list.SetComputeRootSignature(&m.signature);
                self.state = 0;
                self.sets[1] = Set::default();
                list.SetComputeRootUnorderedAccessView(1, bench.1);
            }
            if !todo.holes.is_empty() {
                list.SetPipelineState(&m.programs[0]);
            }
            for h in &todo.holes {
                let at = self.bench(HOLES_BYTES) - bench.1;
                let words = [h.texture, h.least.to_bits(), at as u32];
                list.SetComputeRoot32BitConstants(0, &words, 0);
                list.Dispatch(HOLES_GROUPS[0], HOLES_GROUPS[1], 1);
                copies.push((at, h.back, HOLES_BYTES));
            }
            if !todo.places.is_empty() {
                list.SetPipelineState(&m.programs[1]);
            }
            for p in &todo.places {
                let bytes = PLACE * u64::from(p.triangles);
                let at = self.bench(bytes) - bench.1;
                let shift = |slot| 4 * r.views.shift(slot);
                let mut words = vec![p.triangles, at as u32, p.of.numbers, shift(p.of.numbers), p.of.corners, shift(p.of.corners), p.of.turned.into(), 0];
                words.extend(p.of.fit.map(f32::to_bits));
                list.SetComputeRoot32BitConstants(0, &words, 0);
                list.Dispatch(p.triangles.div_ceil(PLACES_THREADS), 1, 1);
                copies.push((at, p.back, bytes));
            }

            let mut second = Vec::new();
            if !todo.doubles.is_empty() || !todo.links.is_empty() || !todo.smaller.is_empty() {
                self.mark(clock::STRUCTURES, || "structures with micromaps".into());
            }
            for d in todo.doubles.drain(..) {
                let [first, notes] = d.notes.map(|n| self.bench(n.max(256)));
                // (A tape may make the calls later than this. The card reads what it is made from later still.)
                r.rays.no_longer(d.memory());
                let d = Arc::new(d);
                let its = d.clone();
                list.tell(&[], move |list, _: &[u64]| its.build_micromaps(list, first), true);
                let moved: Vec<u64> = d
                    .moved
                    .iter()
                    .map(|rows| {
                        let Some(rows) = rows else { return 0 };
                        let (at, to) = self.room(48, 16);
                        to.cast::<[f32; 12]>().write_unaligned(*rows);
                        r.views.tables.va + at
                    })
                    .collect();
                second.push((d, moved, notes));
            }
            // (Their doubles are built when the engine moves them: `prepare`.)
            for l in todo.links.drain(..) {
                let notes = self.bench(l.notes.max(256));
                r.rays.no_longer(l.memory().clone());
                list.CopyBufferRegion(m.kept().resource(), l.to, l.memory(), l.from, l.bytes);
                list.tell(&[], move |list, _: &[u64]| l.build(list, notes), true);
            }
            for &(from, to) in &todo.smaller {
                list.CopyRaytracingAccelerationStructure(to, from, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT);
            }
            if !second.is_empty() {
                rays::barrier(&list);
            }
            for (d, moved, notes) in second {
                let (size, kept) = (self.bench(8), m.kept().va);
                copies.push((size - bench.1, d.size_back, 8));
                list.tell(&[], move |list, _: &[u64]| d.build(list, kept, &moved, notes, size), true);
            }
            rays::barrier(&list);
            for (from, to, bytes) in copies {
                list.CopyBufferRegion(&back, to, &bench.0, from, bytes);
            }
            let (seen, seen_back, bytes) = m.seen();
            list.CopyBufferRegion(seen_back, todo.seen, seen, 0, bytes);
            rays::barrier(&list);
        }
        self.worked = true;
        Ok(())
    }
}
