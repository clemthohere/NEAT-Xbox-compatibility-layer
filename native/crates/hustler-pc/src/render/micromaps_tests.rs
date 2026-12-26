//! Leaves with micromaps on the card: rays hit what they hit without, and the program is asked less often.
use super::super::super::super::micromaps;
use super::super::super::super::testgpu::committed;
use super::*;

/// 64 by 64 rays through the unit square. Each candidate is looked up in the picture ([`there`]) by where it is. For each ray: how far away it hit,
/// and what (geometry and triangle, from one) with how often the program was asked in the upper half.
const LOOKS: &str = "
    RaytracingAccelerationStructure scene : register(t248, space1);
    RWByteAddressBuffer o : register(u4, space1);
    bool there(float2 at) {
        int2 d = int2(floor(frac(at) * 256)) - int2(115, 140);
        return dot(d, d) < 8100;
    }
    [numthreads(8, 8, 1)] void main(uint2 n : SV_DispatchThreadID) {
        RayDesc ray;
        ray.Origin = float3((n + 0.5) / 64.0, 0);
        ray.Direction = float3(0, 0, 1);
        ray.TMin = 0;
        ray.TMax = 1000;
        RayQuery<RAY_FLAG_NONE> q;
        q.TraceRayInline(scene, 0, 0xff, ray);
        uint asked = 0;
        while (q.Proceed()) {
            ++asked;
            uint leaf = q.CandidatePrimitiveIndex() / 2;
            if (there(ray.Origin.xy * (1 + leaf) + 0.21 * leaf)) q.CommitNonOpaqueTriangleHit();
        }
        uint2 hit = 0;
        if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
            hit = uint2(asuint(q.CommittedRayT()), 1 + 100 * q.CommittedGeometryIndex() + q.CommittedPrimitiveIndex());
        o.Store2(8 * (64 * n.y + n.x), uint2(hit.x, hit.y | asked << 16));
    }";
/// The same picture: a round leaf, not in the middle.
fn there(x: u32, y: u32) -> bool {
    let (x, y) = (x as i32 - 115, y as i32 - 140);
    x * x + y * y < 8100
}

const SIDE: u32 = 256;
/// Persistent places of the engine's: a texture, the corners' numbers, their places in the texture, the materials' records.
const TEXTURE: u32 = 4001;
const NUMBERS: u32 = 4002;
const STREAMS: u32 = 4003;
const RECORDS: u32 = 4004;
/// Where they and the geometry lie.
const PLACES: u64 = HIGH + 0x100;
const INDICES: u64 = HIGH + 0x400;
const NUMBERS_AT: u64 = HIGH + 0x800;
const STREAMS_AT: u64 = HIGH + 0x1000;
const RECORDS_AT: u64 = HIGH + 0x2000;

impl Scene {
    fn looks(&mut self) -> (Vec<[u32; 2]>, u32) {
        // SAFETY: the context is as the engine leaves it before a dispatch, and this is its thread.
        unsafe { self.d.rec.dispatch([8, 8, 1], None) };
        let got = self.d.results(2 * 64 * 64);
        (got.chunks(2).map(|w| [w[0], w[1] & 0xffff]).collect(), got.chunks(2).map(|w| w[1] >> 16).sum())
    }

    /// A raw view of `words` words that begins `shift` bytes behind `address`.
    fn view(&self, slot: u32, address: u64, words: u32, shift: u32, stride: u32) {
        assert!(self.d.r.views.buffer(slot, &BufferView { unordered: false, form: Form::Raw, address, count: words, shift, stride }));
    }
}

/// Whoever records the builds makes the calls, and then a tape's player does.
#[test]
fn rays_hit_the_same_leaves_with_micromaps() {
    hit_the_same_leaves(false);
    tape::begin(true).unwrap();
    hit_the_same_leaves(false);
    tape::over();
}

/// The engine brings their structure up to date in every frame.
#[test]
fn rays_hit_the_same_leaves_with_micromaps_while_they_move() {
    hit_the_same_leaves(true);
    tape::begin(true).unwrap();
    hit_the_same_leaves(true);
    tape::over();
}

fn hit_the_same_leaves(moves: bool) {
    let Some(mut s) = Scene::new("leaves", LOOKS) else { return };
    if !micromaps::usable(&s.d.gpu.device) {
        eprintln!("skipped: no micromaps here (Direct3D {}; HUSTLER_D3D12 names the folder of a newer one)", micromaps::runtime());
        return;
    }
    // Four leaves behind one another, the picture smaller and shifted on each (and going round), and a solid wall behind the left half.
    let leaves = 4u32;
    let mut places: Vec<f32> = Vec::new();
    for i in 0..leaves {
        places.extend([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]].iter().flat_map(|c| [c[0], c[1], 5.0 + i as f32]));
    }
    places.extend([0.0, 0.0, 20.0, 0.5, 0.0, 20.0, 0.0, 2.0, 20.0]);
    // (All of it goes away from the rays and comes back, a step a frame.)
    let far = |frame: u32| if moves { (frame % 8) as f32 * 0.25 } else { 0.0 };
    let lie = |s: &mut Scene, frame: u32| {
        let at: Vec<u32> = places.iter().enumerate().map(|(i, f)| (f + if i % 3 == 2 { far(frame) } else { 0.0 }).to_bits()).collect();
        s.d.write(PLACES, &at);
    };
    lie(&mut s, 0);
    let numbers: Vec<u32> = (0..leaves).flat_map(|i| [0, 1, 2, 2, 1, 3].map(|c| 4 * i + c)).collect();
    s.d.write(INDICES, &numbers.chunks(2).map(|n| n[0] | n[1] << 16).collect::<Vec<_>>());

    // The same numbers as the title's programs find them: one cluster, which begins at the first number; and the corners' streams.
    let shift = 8;
    let mut clusters = vec![1, 2 * leaves, 0, 0, 0, 0, 0];
    clusters.extend(numbers.chunks(3).map(|t| t[0] | t[1] << 7 | t[2] << 14));
    clusters.extend((0..2 * leaves).map(|i| 2 * i | (2 * i + 1) << 16));
    s.d.write(NUMBERS_AT + shift, &clusters);
    let mut streams = vec![0u32; 32];
    streams[3] = 2 | 8 << 3 | 128 << 7;
    for i in 0..leaves {
        let at = |c: f32| (c * (1.0 + i as f32) + 0.21 * i as f32).to_bits();
        streams.extend([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]].iter().flat_map(|c| [at(c[0]), at(c[1])]));
    }
    s.d.write(STREAMS_AT, &streams);
    s.view(NUMBERS, NUMBERS_AT, clusters.len() as u32 + 2, shift as u32, 1);
    s.view(STREAMS, STREAMS_AT, streams.len() as u32, 0, 1);

    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: SIDE.into(),
        Height: SIDE,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation.
    unsafe { s.d.gpu.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut texture) }.expect("a texture");
    let texture = texture.unwrap();
    let rows: Vec<u32> = (0..SIDE * SIDE).map(|i| if there(i % SIDE, i / SIDE) { 0xffff_ffff } else { 0x00ff_ffff }).collect();
    let from = committed(&s.d.gpu.device, D3D12_HEAP_TYPE_DEFAULT, 4 * rows.len() as u64, D3D12_RESOURCE_FLAG_NONE);
    s.d.gpu.write_buffer(&from, 0, &words(&rows));
    let end = |r: &ID3D12Resource, kind, what| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer nobody releases.
        pResource: unsafe { std::mem::transmute_copy(r) },
        Type: kind,
        Anonymous: what,
    };
    let footprint = D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R8G8B8A8_UNORM, Width: SIDE, Height: SIDE, Depth: 1, RowPitch: 4 * SIDE };
    let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: 0, Footprint: footprint };
    let to = end(&texture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 });
    let of = end(&from, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint });
    // SAFETY: all of the buffer's rows into all of the texture, run before either goes.
    s.d.gpu.run(|l| unsafe { l.CopyTextureRegion(&to, 0, 0, 0, &of, None) });
    s.d.r.views.shows(TEXTURE, &texture);

    // The leaves' material; the wall's says nothing.
    let mut record = [0u32; 29];
    (record[0], record[3], record[4], record[13]) = (3, NUMBERS, STREAMS, TEXTURE);
    (record[17], record[18], record[21]) = (1f32.to_bits(), 1f32.to_bits(), 0.5f32.to_bits());
    s.d.write(RECORDS_AT, &[record, [0; 29]].concat());
    s.view(RECORDS, RECORDS_AT, 2 * 29, 0, 116);

    let mut leafy = s.geometry([57, 6], [6 * leaves, 4 * leaves], 0, INDICES, PLACES, 12);
    leafy[0] = 0;
    let wall = s.geometry([0, 6], [0, 3], 0, 0, PLACES + 48 * u64::from(leaves), 12);
    let flags = if moves { 7 } else { 4 };
    let (a, a_at) = s.record(flags, &[leafy, wall], 0);
    // SAFETY: records of the test's.
    unsafe { s.d.rec.build(&[a], &[a_at], &[0]) };
    s.top(&[(0.0, 1, a_at)]);
    let (want, asked) = s.looks();
    let hits = |of: std::ops::Range<u32>| want.iter().filter(|h| of.contains(&h[1])).count();
    assert!(hits(1..9) > 1000 && hits(101..102) > 100 && hits(0..1) > 100, "the leaves, the wall behind them and nothing are all hit");

    // Whatever is there by now, rays hit the same in every frame.
    let hit = |[t, what]: [u32; 2], frame: u32| (if what == 0 { 0.0 } else { f32::from_bits(t) - far(frame) }, what);
    let mut frame = 0;
    let mut run = |s: &mut Scene, (a, a_at): (usize, u64), whole: bool, until: &str| {
        for _ in 0..600 {
            s.d.r.frame();
            frame += 1;
            if moves {
                lie(s, frame);
                // SAFETY: records of the test's.
                unsafe { s.d.rec.build(&[a], &[a_at], &[u8::from(!whole)]) };
            }
            s.top(&[(0.0, 1, a_at)]);
            let (got, asked) = s.looks();
            let same = |(&a, &b): (&[u32; 2], &[u32; 2])| if moves { (hit(a, frame).0 - hit(b, 0).0).abs() < 1e-3 && a[1] == b[1] } else { a == b };
            let other = got.iter().zip(&want).position(|both| !same(both));
            assert!(other.is_none(), "ray {other:?}: {}", s.d.r.rays.line());
            if s.d.r.rays.line().contains(until) {
                return asked;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("never {until:?}: {}", s.d.r.rays.line());
    };
    let fewer = run(&mut s, (a, a_at), false, "in the last lists 1 got theirs, 0 had other");
    eprintln!("the program was asked {asked} times without micromaps, {fewer} times with: {}", s.d.r.rays.line());
    assert!(3 * fewer < 2 * asked, "asked {fewer} times, not much less than {asked}");
    if moves {
        // Only the double moves by now. The engine may build the structure anew in its place: it keeps its micromaps.
        assert!(!s.d.r.rays.line().contains("doubles moved 0 times"), "{}", s.d.r.rays.line());
        for whole in [true, false, true, true, false] {
            let again = run(&mut s, (a, a_at), whole, "since the start 1 structures");
            assert!(3 * again < 2 * asked, "asked {again} times, not much less than {asked}: {}", s.d.r.rays.line());
        }
    }

    // Another structure of the same leaves gets the same micromaps, and keeps them when the first one goes.
    let b = s.record(flags, &[leafy, wall], 0);
    // SAFETY: records of the test's.
    unsafe { s.d.rec.build(&[b.0], &[b.1], &[0]) };
    let alike = run(&mut s, b, false, "in the last lists 2 got theirs, 0 had other");
    assert!(3 * alike < 2 * asked && s.d.r.rays.line().contains("2 made (1 like another"), "asked {alike} times: {}", s.d.r.rays.line());
    assert!(s.d.r.rays.given_back(a_at, ""));
    for _ in 0..20 {
        let alike = run(&mut s, b, false, "structures: ");
        assert!(3 * alike < 2 * asked, "asked {alike} times, not much less than {asked}: {}", s.d.r.rays.line());
    }

    // A material that changed: the double is not taken for it (or without its micromaps), and after a while there is one that fits again.
    record[21] = 0.05f32.to_bits();
    s.d.write(RECORDS_AT, &record);
    let without = run(&mut s, b, false, "in the last lists 0 got theirs, 1 had other");
    // (Another structure is gone through in another order: not quite as often.)
    assert!(4 * without > 3 * asked, "{without} of {asked}");
    run(&mut s, b, false, " 1 made again");
    let again = run(&mut s, b, false, "in the last lists 1 got theirs, 0 had other");
    assert!(if moves { 3 * again < 2 * asked } else { again == fewer }, "asked {again} times, and {fewer} before");

    // The engine gives it back: nothing is left of it.
    assert!(s.d.r.rays.given_back(b.1, ""));
    (0..20).for_each(|_| s.d.r.frame());
    let line = s.d.r.rays.line();
    for none in ["now 0 wait for their materials", " 0 in the making, 0 until they move, 0 with micromaps", " 0 without ("] {
        assert!(line.contains(none), "{none}: {line}");
    }
    s.d.rec.segment();
    s.d.quiet();
}
