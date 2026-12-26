//! `pack-builder`: make Hustler's finished-program pack from the game itself.
//!
//! The renderer (`crates/hustler-pc/src/render/pack.rs`) runs only on a pack of
//! already-translated DXIL programs beside it: `render.pack`, with the engine's
//! pipeline list `render.pipelines` beside it (`render/start.rs`: `Places`).
//! This tool makes that pack on the user's machine from their own Xbox Series
//! copy of the game, in the same way `larp-more-better` and VODKA translate a
//! game's shaders at prepare time: scan the game, translate every console
//! shader program once offline, and write the results down in pack format.
//! Nothing is translated while the game runs.
//!
//! # How a pack is put together (what the in-tree code says)
//!
//! * Pack format: `HUSTLER2` header, 56-byte entries sorted by rising key
//!   `(hash, stage, form)`, then each program's binding data and DXIL code
//!   (`crates/hustler-pc/src/render/pack.rs:1-14,32-35`). The 16 fingerprint
//!   bytes and 8 check bytes of the 24 in each entry (`pack.rs:4-5`,
//!   `crates/larp-gpu/src/native_pack.rs:18-22`) are ignored by this renderer.
//! * The key is a hash of the console program: the first eight bytes of the
//!   BLAKE3 of the whole console container, read big-endian
//!   (`render/created.rs:40-43`; the same hash in `native_pack.rs`'s pack test,
//!   which is how the entry list of a pack was matched to containers).
//! * Binding data is the `VSH5` encoding of a translation's host interface
//!   (`crates/larp-gpu/src/shader_cache.rs`, `encode`): user-data words,
//!   samplers, static samplers, root views, promoted table bindings and the
//!   trailing digest. The PC renderer reads every field of it
//!   (`render/bindings.rs`) but not the digest, which is keyed by the
//!   translator build in the shader cache. This tool therefore writes the same
//!   field layout with a plain BLAKE3 digest; `Bindings::read` is the arbiter
//!   and every entry written here is checked against it.
//! * The format's writer named in this tree is a tool outside it
//!   (`geometry/pack.py`, `native_pack.rs:22`), from DXIL files listed by
//!   hash/stage/form/fingerprint and, where the list gave a containers file,
//!   with binding faces made by the translator (`native_pack.rs` test
//!   `the_listed_programs_are_packed`). Two further steps of that tooling are
//!   named in `docs/PC_RENDER.md`: `rt_pack.py` puts ray-structure rows into
//!   the binding data (`PC_RENDER.md:491`), and `table_reads.py` names the
//!   table entries a hand-written program reads as a view number alone
//!   (`PC_RENDER.md:498`). This tool translates every program it packs itself,
//!   through the translator above, so no other DXIL source is needed.
//! * Source material in a game copy: `shaders.rpf` is an `SGD5` archive - one
//!   deflate-packed console container per record
//!   (`crates/larp-game/src/sgd5.rs`) - and the executable carries a few raw
//!   containers. That is exactly what `apps/larp`'s `shader` survey and its
//!   offline `translate`/`prepare` walk (`apps/larp/src/shader.rs`,
//!   `translate/prepare.rs`, `translate/discovery.rs`): SGD5 records plus raw
//!   `DXBC` containers found by their magic, in files up to 2 GiB.
//! * Joined mesh forms: a mesh program that hands on more values than a mesh
//!   stage can emit gets a second form per pixel program it pairs with, keyed
//!   by the mesh hash xor `larp_shader::emit::link_key` of the pair
//!   (`render/joined.rs`, `emit::link_mesh`/`link_pixel`). The pixel half keeps
//!   the pixel program's hash. Both halves stand in the pack with form 2 and
//!   no binding data of their own.
//!
//! # What this tool does
//!
//! 1. Walks the game folder (or one file, e.g. `shaders.rpf`), reads files of
//!    at most `--max-file-mb` (default 2048 MiB, the in-tree survey's limit;
//!    larger files are counted and skipped), unpacks SGD5 records and takes
//!    raw DXBC containers, and deduplicates by the full BLAKE3 of the
//!    container - the hash above.
//! 2. Probes the host card the way the layer does before translating
//!    (`larp-gpu`'s `host.rs`/`descriptor/host.rs`): vendor, wave lane max and
//!    native fp16, because they change translations. `--no-probe` keeps the
//!    translator's defaults instead. `LARP_HOST_MAX_WAVE` and
//!    `LARP_HOST_NVIDIA` override the probe, as in `apps/larp translate`.
//!    It also tells the translator the PC renderer's view-heap layout
//!    (`render/views.rs`: 1,000,000 slots, the title's 606,782, the null slot
//!    at their end), because the clamp constants are built into the DXIL.
//!    Any `LARP_*` switch the translator reads (`larp_shader::SWITCHES`) is
//!    passed through from the environment and named in the output: set none
//!    for a plain build.
//! 3. Translates each vertex/pixel/compute/mesh program with
//!    `larp_shader::emit::translate` (the in-tree translator; no new
//!    DXBC->DXIL code here), pixel programs also with
//!    `translate_quad_masked` for the pack's Quad stage. The listed
//!    (non-direct) table form is forced with `with_direct_tables(false)`,
//!    since the PC renderer's binding reader refuses the direct form's flag.
//! 4. Converts the one interface the PC renderer cannot take as-is: a ray
//!    program's structure views stand in its translation as user-data words
//!    of kind `USER_RTAS + k` naming a table entry, with `t248+k` among the
//!    root SRVs. The pack's binding format puts rows for them among the
//!    promoted raw buffers instead (`PC_RENDER.md:491`); this tool does the
//!    same (entry = dword/8, `places` when the program also reads the
//!    instances' places through `u<register>` and the pool `u254`).
//!    Programs the translator can only express through the layer's
//!    memory-by-address directory (the root UAV `u253` faults sink), that it
//!    does not translate, or whose binding data the renderer's reader refuses
//!    (a root-indexed view, a table entry read at a computed place) are left
//!    out and counted under `refused`; a pipeline that wants one then does not
//!    draw. In this game those are a few dozen compute programs around ray
//!    tracing and structure building -- except where a program written by
//!    hand stands in for one, in `shaders/replace` here as in
//!    LarpSandwich_Native's pack tool (`tools/pack` there, whose
//!    `larp_gpu::pack_piece` this tool follows): those are compiled with
//!    dxc at pack-build time, never at game run time, and taken over the
//!    translation where the program traces rays, shares an atlas with one
//!    that does, or does not translate at all (`shader_replace` in
//!    `crates/larp-gpu`).
//! 5. Writes `render.pack` sorted by key, then reopens it with the renderer's
//!    own `Pack` and asks for every usual program, so the printed counts are
//!    of programs the renderer can actually read.
//! 6. Joined forms: from the pipeline pairs in `--pipelines` when given, else
//!    by finding, for each mesh hash in `render/joined.rs`'s list, the pixel
//!    programs whose `link_key` gives one of its listed joined keys. Joined
//!    halves are only kept when their bindings are the usual program's.
//! 7. Mesh programs that wait less (`meshes.rs`): the pairs of `--pipelines` whose groups take so much of the card's room that it holds
//!    few at a time stand in the pack a second time with two 16-bit values to a word, where that makes it hold more; and beside the
//!    translation of a few mesh programs stands one written by hand (`shaders/replace/meshes`).
//!
//! # `render.pipelines` is not made here
//!
//! The listing (`VICPSOS1`, `render/created.rs`) is every pipeline the engine
//! was *seen to create*, with its graphics state: blend, rasterizer, targets,
//! input layout. None of that is in the shader containers, so it cannot be
//! derived from the game files. It comes from recorded runs: a recorded
//! listing held across many runs is the union over those runs
//! (`PC_RENDER.md`, "Pipelines before play"), and a PC accumulates its own at
//! `pipelines/pc/` in its cache folder (`render/met.rs`,
//! `render/start.rs:known`), which the renderer uses alongside the file
//! beside the pack. So: pass `--pipelines <file>` to have it copied beside
//! the built pack (and to get coverage numbers against it), or leave it out
//! and let this PC learn its own list - the game then compiles pipelines at
//! first use instead of before play. The pack itself does not need the list.
//!
//! # Usage
//!
//! ```text
//! pack-builder <game-dir> --out <dir> [--pipelines <render.pipelines>]
//!              [--jobs N] [--max-file-mb N] [--no-probe] [--no-view-limits]
//! pack-builder <game-dir> --scan-only            list containers found
//! pack-builder <shaders.rpf> --only-hash <hash>[,<hash>]   translate a few, print their marks
//! ```
//!
//! `<game-dir>` may be a single file. `--out` receives `render.pack` (and
//! `render.pipelines` when `--pipelines` is given); point the game at them
//! with `LARP_PC_RENDER_PACK=<out>/render.pack` or put both in `bin\`.
//! `--only-hash` parses each hash as 16 hex digits in the pack's key form.
//!
//! Builds with `cargo build --release -p pack-builder`. It is a workspace
//! member only so its path dependencies on the excluded translator crates
//! resolve; `cargo build --release --locked -p hustler-game` does not build it.

mod meshes;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use hustler_pc::render::bindings::Bindings;
use hustler_pc::render::desc::Stage as PackStage;
use hustler_pc::render::plan::Source;
use hustler_pc::render::joined;
use hustler_pc::render::pack::Pack;
use larp_game::sgd5;
use larp_shader::emit::sites::{RTAS_VIEWS, SLOT_RTAS, SLOT_RT_COUNTS, USER_RTAS};
use larp_shader::emit::{self, HostShader, SLOT_TABLES};
use larp_shader::{Container, FourCC, HwStage, RootType};

/// The HDR words the joined programs read are the renderer's (`render::hdr::FIRST`, Sandwich
/// 165078c): the pack tool and the game must agree on the code or the words go nowhere.
const _: () = assert!(larp_shader::emit::USER_HDR == hustler_pc::render::hdr::FIRST);

/// Pack stage numbers, in the order of `render/pack.rs`'s `STAGES`.
const STAGE_QUAD: u8 = 0;
const STAGE_VERTEX: u8 = 1;
const STAGE_PIXEL: u8 = 2;
const STAGE_COMPUTE: u8 = 3;
const STAGE_MESH: u8 = 4;
/// The pack forms the PC renderer uses (`render/pack.rs`).
const FORM_USUAL: u8 = 0;
const FORM_JOINED: u8 = 2;
/// The other code of a hand-written shadow program, for while Ray Reconstruction upscales (`render/raw_shadows.rs`): code alone, bound
/// as the usual form is.
const FORM_RAW: u8 = 3;
/// One half of a mesh and pixel pair with two of its 16-bit values to a word, and a mesh program written by hand in the terms of its translation,
/// as the usual one and as the packed one is ([`meshes`]): code alone, bound as the usual form is.
const FORM_PACKED: u8 = 4;
const FORM_WRITTEN: u8 = 5;
const FORM_WRITTEN_PACKED: u8 = 6;
/// Of a program there is a translation of and one written by hand: the one that is not the usual form, with bindings of its own.
const FORM_OTHER: u8 = 7;
/// One half of a mesh and pixel pair whose values go from one to the other through the card's memory (`render/through.rs`): code alone, bound as the
/// usual form is, and to that memory.
const FORM_MEMORY: u8 = 8;
/// The PC renderer's view heap (`render/views.rs`: `SLOTS`, `TITLE`/`NULL`).
const VIEW_SLOTS: u32 = 1_000_000;
const VIEW_TITLE: u32 = 606_782;
/// Files above this are not read whole into memory (the survey's limit,
/// `apps/larp/src/shader.rs`).
const DEFAULT_MAX_FILE_MB: u64 = 2048;

#[derive(Default)]
struct Args {
    root: PathBuf,
    out: Option<PathBuf>,
    pipelines: Option<PathBuf>,
    jobs: Option<usize>,
    max_file_mb: u64,
    scan_only: bool,
    only_hash: Vec<u64>,
    compile_replacements: bool,
    no_probe: bool,
    no_view_limits: bool,
}

fn usage() -> ! {
    eprintln!(
        "usage: pack-builder <game-dir|file> --out <dir> [--pipelines <file>] [--jobs N] \
         [--max-file-mb N] [--no-probe] [--no-view-limits]\n\
         \x20      pack-builder <game-dir|file> --scan-only\n\
         \x20      pack-builder <game-dir|file> --only-hash <hash>[,<hash>] [--out <dir>]\n\
         \x20      pack-builder --compile-replacements  (compile the hand-written replacements beside this tool)"
    );
    std::process::exit(2);
}

fn parse_args() -> Args {
    let mut a = Args {
        max_file_mb: DEFAULT_MAX_FILE_MB,
        ..Default::default()
    };
    let mut it = std::env::args().skip(1).peekable();
    fn take<I: Iterator<Item = String>>(name: &str, it: &mut I) -> String {
        it.next().unwrap_or_else(|| {
            eprintln!("pack-builder: {name} needs a value");
            usage()
        })
    }
    macro_rules! value {
        ($name:literal) => {
            take($name, &mut it)
        };
    }
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--out" => a.out = Some(PathBuf::from(value!("--out"))),
            "--pipelines" => a.pipelines = Some(PathBuf::from(value!("--pipelines"))),
            "--jobs" => {
                a.jobs = value!("--jobs").parse().ok().filter(|n: &usize| *n > 0);
                if a.jobs.is_none() {
                    eprintln!("pack-builder: --jobs needs a positive number");
                    usage();
                }
            }
            "--max-file-mb" => {
                a.max_file_mb = value!("--max-file-mb").parse().unwrap_or_else(|_| {
                    eprintln!("pack-builder: --max-file-mb needs a number");
                    usage()
                });
            }
            "--scan-only" => a.scan_only = true,
            "--compile-replacements" => a.compile_replacements = true,
            "--no-probe" => a.no_probe = true,
            "--no-view-limits" => a.no_view_limits = true,
            "--only-hash" => {
                for part in value!("--only-hash").split(',') {
                    let part = part.trim().strip_prefix("0x").unwrap_or(part.trim());
                    a.only_hash
                        .push(u64::from_str_radix(part, 16).unwrap_or_else(|_| {
                            eprintln!("pack-builder: {part:?} is no 16-digit hash");
                            usage()
                        }));
                }
            }
            "-h" | "--help" => usage(),
            other if other.starts_with('-') => {
                eprintln!("pack-builder: unknown argument {other}");
                usage();
            }
            other if a.root.as_os_str().is_empty() => a.root = PathBuf::from(other),
            other => {
                eprintln!("pack-builder: unexpected argument {other}");
                usage();
            }
        }
    }
    if a.root.as_os_str().is_empty() && !a.compile_replacements {
        usage();
    }
    a
}

/// A console shader container found in the game, by the hash a pack names it by.
struct Found {
    hash: u64,
    bytes: Vec<u8>,
    stage: Option<HwStage>,
}

fn pack_hash(bytes: &[u8]) -> u64 {
    u64::from_be_bytes(
        *blake3::hash(bytes)
            .as_bytes()
            .first_chunk()
            .expect("32 bytes"),
    )
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) {
    if root.is_file() {
        out.push(root.to_path_buf());
        return;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for p in paths {
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                out.push(p);
            }
        }
    }
    out.sort();
}

/// Every container of one file's bytes: SGD5 records first, then raw DXBC
/// containers, as `apps/larp`'s survey takes them (`shader::sources`).
fn sources(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if sgd5::is_sgd5(data) {
        for record in sgd5::records(data) {
            if let Some(bytes) = record.unpack() {
                out.push(bytes);
            }
        }
    }
    for at in memchr::memmem::find_iter(data, b"DXBC") {
        if let Ok(c) = Container::parse(&data[at..]) {
            out.push(data[at..at + c.size].to_vec());
        }
    }
    out
}

struct Scan {
    found: Vec<Found>,
    files: usize,
    skipped_large: usize,
    records: usize,
    duplicates: usize,
    unreadable: usize,
}

fn scan(root: &Path, max_file_mb: u64) -> Scan {
    let mut files = Vec::new();
    collect_files(root, &mut files);
    let max = (max_file_mb > 0).then(|| max_file_mb.saturating_mul(1024 * 1024));
    let (mut by_hash, mut found, mut records, mut duplicates, mut unreadable, mut skipped) =
        (HashMap::new(), Vec::new(), 0usize, 0usize, 0usize, 0usize);
    let mut read_files = 0usize;
    for file in &files {
        let Ok(meta) = std::fs::metadata(file) else {
            unreadable += 1;
            continue;
        };
        if max.is_some_and(|m| meta.len() > m) {
            skipped += 1;
            continue;
        }
        let Ok(data) = std::fs::read(file) else {
            unreadable += 1;
            continue;
        };
        read_files += 1;
        for bytes in sources(&data) {
            records += 1;
            let digest = *blake3::hash(&bytes).as_bytes();
            if by_hash.contains_key(&digest) {
                duplicates += 1;
                continue;
            }
            by_hash.insert(digest, ());
            found.push(Found {
                hash: pack_hash(&bytes),
                bytes,
                stage: None,
            });
        }
    }
    Scan {
        found,
        files: read_files,
        skipped_large: skipped,
        records,
        duplicates,
        unreadable,
    }
}

/// The stage of the program a container holds, as `emit::translate` finds it:
/// its first vertex, pixel, compute or mesh native program.
fn classify(found: &mut [Found], tally: &mut BTreeMap<String, usize>) {
    for f in found.iter_mut() {
        let bump =
            |tally: &mut BTreeMap<String, usize>, why: String| *tally.entry(why).or_default() += 1;
        let Ok(c) = Container::parse(&f.bytes) else {
            bump(tally, "not a DXBC container".into());
            continue;
        };
        let Some(dxil) = c.part(FourCC::DXIL) else {
            bump(tally, "no DXIL part".into());
            continue;
        };
        match larp_shader::native_programs(dxil.data) {
            Ok(programs) => {
                f.stage = programs
                    .iter()
                    .find(|p| {
                        matches!(
                            p.stage,
                            HwStage::Vs | HwStage::Ps | HwStage::Cs | HwStage::Ms
                        )
                    })
                    .map(|p| p.stage);
                if f.stage.is_none() {
                    let first = programs
                        .first()
                        .map_or("none".into(), |p| format!("{:?}", p.stage));
                    bump(tally, format!("native program of stage {first} only"));
                }
            }
            Err(e) => bump(tally, format!("native: {e}")),
        }
    }
}

fn pack_stage(stage: HwStage) -> u8 {
    match stage {
        HwStage::Vs => STAGE_VERTEX,
        HwStage::Ps => STAGE_PIXEL,
        HwStage::Cs => STAGE_COMPUTE,
        HwStage::Ms => STAGE_MESH,
        _ => unreachable!("classified stages only"),
    }
}

/// The pack stage a binding blob of a translation must declare.
fn bindings_stage(pack_stage: u8) -> PackStage {
    match pack_stage {
        STAGE_QUAD | STAGE_PIXEL => PackStage::Pixel,
        STAGE_VERTEX => PackStage::Vertex,
        STAGE_COMPUTE => PackStage::Compute,
        _ => PackStage::Mesh,
    }
}

/// What a finished program of the pack is made of.
struct EntryOut {
    hash: u64,
    stage: u8,
    form: u8,
    mark: [u8; 16],
    bindings: Vec<u8>,
    code: Vec<u8>,
}

impl EntryOut {
    fn check(&self) -> [u8; 8] {
        blake3::hash(&self.code).as_bytes()[..8]
            .try_into()
            .expect("8 bytes")
    }
}

/// The fingerprint of a translation's bindings, as `shader_replace::fingerprint`
/// writes it: BLAKE3 of the `Debug` text of the host shader with no code.
fn fingerprint(host: &HostShader) -> [u8; 16] {
    let mut bare = host.clone();
    bare.dxil = Vec::new();
    let text = format!("{bare:?}").replace(", direct_tables: false", "");
    blake3::hash(text.as_bytes()).as_bytes()[..16]
        .try_into()
        .expect("16 bytes")
}

fn root_code(root: RootType) -> u32 {
    match root {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

/// The `VSH5` binding data of a translation, as the shader cache encodes it
/// (`larp-gpu`'s `shader_cache::encode`) with the code left out: the pack
/// carries the code behind the bindings, and the renderer's reader takes
/// the dxil list to be empty. The digest at the end is a plain BLAKE3 of
/// the body; the cache's is keyed by its translation key, which this
/// renderer does not check (`render/bindings.rs` strips 32 bytes).
///
/// `named`: every view the program reads is one of its tables' or a root view, so that the
/// renderer knows from what is bound what the program can touch (bit 2 of the flags, which only
/// Hustler's packs have: without it nothing is known).
///
/// `only_reads`: a program written by hand that writes nowhere ([`only_reads`]; bit 3).
fn encode_bindings(host: &HostShader, named: bool, only_reads: bool) -> Vec<u8> {
    const STAGES: [HwStage; 8] = [
        HwStage::Ls,
        HwStage::Hs,
        HwStage::Es,
        HwStage::Gs,
        HwStage::Vs,
        HwStage::Ps,
        HwStage::Ms,
        HwStage::Cs,
    ];
    let mut out = b"VSH5".to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    word(
        &mut out,
        STAGES.iter().position(|&x| x == host.stage).unwrap_or(0) as u32,
    );
    word(&mut out, 0); // the dxil: none, it stands behind the bindings in the pack
    word(&mut out, host.user_data.len() as u32);
    for u in &host.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, host.samplers.len() as u32);
    for s in &host.samplers {
        for v in s {
            word(&mut out, *v);
        }
    }
    word(&mut out, host.static_samplers.len() as u32);
    for s in &host.static_samplers {
        let [u, v, w] = s.address;
        for x in [
            s.filter,
            u,
            v,
            w,
            s.mip_lod_bias.to_bits(),
            s.max_anisotropy,
            s.comparison,
            s.border,
            s.min_lod.to_bits(),
            s.max_lod.to_bits(),
        ] {
            word(&mut out, x);
        }
    }
    for slots in [&host.root_cbvs, &host.root_srvs, &host.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, host.root_indexed_views.len() as u32);
    for v in &host.root_indexed_views {
        for x in [
            u32::from(v.table_slot),
            u32::from(v.constant_slot),
            v.constant_dword,
            v.byte_offset,
            u32::from(v.shift),
        ] {
            word(&mut out, x);
        }
    }
    word(&mut out, host.half_views.len() as u32);
    for &(slot, dword) in &host.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, host.half_accesses);
    for n in host.lds_meetings {
        word(&mut out, n);
    }
    word(&mut out, host.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &host.constant_reads {
        for x in [u32::from(slot), dword, end, computed] {
            word(&mut out, x);
        }
    }
    word(&mut out, host.slot_views.len() as u32);
    for &(slot, entry) in &host.slot_views {
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    word(&mut out, host.promoted_cbvs.len() as u32);
    for &(reg, slot, entry) in &host.promoted_cbvs {
        for x in [u32::from(reg), u32::from(slot), entry] {
            word(&mut out, x);
        }
    }
    word(&mut out, host.promoted_srvs.len() as u32);
    for &(reg, slot, entry, max_bytes) in &host.promoted_srvs {
        for x in [u32::from(reg), u32::from(slot), entry, max_bytes] {
            word(&mut out, x);
        }
    }
    word(&mut out, host.promoted_table_srvs.len() as u32);
    for &(reg, slot, entry, shape) in &host.promoted_table_srvs {
        for x in [u32::from(reg), u32::from(slot), entry, u32::from(shape)] {
            word(&mut out, x);
        }
    }
    word(&mut out, u32::from(host.promoted_bundle));
    word(&mut out, host.promoted_samplers.len() as u32);
    for &(reg, slot, first, count) in &host.promoted_samplers {
        for x in [u32::from(reg), u32::from(slot), first, u32::from(count)] {
            word(&mut out, x);
        }
    }
    word(&mut out, host.promoted_table_uavs.len() as u32);
    for &(reg, slot, entry, shape) in &host.promoted_table_uavs {
        for x in [u32::from(reg), u32::from(slot), entry, u32::from(shape)] {
            word(&mut out, x);
        }
    }
    word(
        &mut out,
        u32::from(host.packed_shifts) | u32::from(host.direct_tables) << 1 | u32::from(named) << 2 | u32::from(only_reads) << 3,
    );
    word(&mut out, u32::from(host.raw_uav_shift_base));
    let digest = blake3::hash(&out);
    out.extend(digest.as_bytes());
    out
}

/// The interface as the PC renderer reads it, of a translation: its ray
/// structure views moved from user-data words of kind `USER_RTAS + k` into
/// promoted raw-buffer rows at `t248+k`, as the pack format expects
/// (`docs/PC_RENDER.md:491`). A structure whose places the program looks up
/// (`u<register>` among its root UAVs) is marked so, and the pool `u254` is
/// then among them too, as the renderer's reader expects the pair.
fn hustler_host(mut host: HostShader) -> HostShader {
    let is_rtas = |u: &larp_shader::emit::UserData| match u.root {
        RootType::Other(c) => (USER_RTAS..USER_RTAS + 4).contains(&c),
        _ => false,
    };
    let rtas: Vec<(u8, u8, u32)> = host
        .user_data
        .iter()
        .filter(|u| is_rtas(u))
        .map(|u| {
            let RootType::Other(c) = u.root else {
                unreachable!()
            };
            (248 + (c - USER_RTAS) as u8, u.slot, u.dword)
        })
        .collect();
    if rtas.is_empty() || rtas.iter().any(|&(_, _, dword)| dword % 8 != 0) {
        return host;
    }
    host.user_data.retain(|u| !is_rtas(u));
    let mut any_places = false;
    for &(reg, slot, dword) in &rtas {
        let places = host.root_uavs.contains(&reg);
        any_places |= places;
        host.promoted_srvs
            .push((reg, slot, dword / 8, u32::from(places)));
        if !host.root_srvs.contains(&reg) {
            host.root_srvs.push(reg);
        }
    }
    host.promoted_srvs.sort_unstable();
    host.root_srvs.sort_unstable();
    host.root_srvs.dedup();
    if any_places {
        if !host.root_uavs.contains(&254) {
            host.root_uavs.push(254);
        }
        host.root_uavs.sort_unstable();
        host.root_uavs.dedup();
    }
    host
}

/// Whether a program that finds its views in the heap writes to none of them. Its code names every
/// function of DXIL it calls, in six bits a letter at any bit of the stream; that it calls the one
/// that opens a view of the heap shows that the names are there to be found.
fn only_reads(dxil: &[u8]) -> bool {
    const LETTERS: &[u8; 64] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._";
    const WRITERS: [&str; 6] = ["BufferStor", "bufferStor", "textureSto", "op.atomic", "bufferUpda", "writeSampl"];
    let calls = |name: &str| {
        let six = |c: u8| LETTERS.iter().position(|l| *l == c).expect("a letter of theirs") as u64;
        let want = name.bytes().rev().fold(0, |all, c| all << 6 | six(c));
        let all = (1u64 << (6 * name.len())) - 1;
        (0..dxil.len()).any(|at| {
            let mut next = [0; 16];
            let n = (dxil.len() - at).min(16);
            next[..n].copy_from_slice(&dxil[at..at + n]);
            let next = u128::from_le_bytes(next);
            (0..8).any(|bit| (next >> bit) as u64 & all == want)
        })
    };
    calls("FromHeap") && !WRITERS.iter().any(|name| calls(name))
}

/// One finished program of a translation, if the renderer's binding reader
/// takes its binding data as a program of `pack_stage`. `ours`: a program
/// written by hand stands in place of the translation's code, and keeps only
/// the roots that code binds (`shader_replace::bound`, as `pack_piece`'s
/// finishing does in LarpSandwich_Native's `larp-gpu`).
/// (`raw`: the other code that runs with the same roots, [`FORM_RAW`]; `named` as in
/// [`encode_bindings`], which is not known of a program written by hand.)
fn finished(hash: u64, pack_stage: u8, mut host: HostShader, ours: bool, raw: Option<&[u8]>, named: bool) -> Result<EntryOut, String> {
    if ours {
        let (mut read, mut written) = (
            larp_gpu::shader_replace::bound(&host.dxil, 't')?,
            larp_gpu::shader_replace::bound(&host.dxil, 'u')?,
        );
        if let Some(raw) = raw {
            read.extend(larp_gpu::shader_replace::bound(raw, 't')?);
            written.extend(larp_gpu::shader_replace::bound(raw, 'u')?);
        }
        host.root_srvs.retain(|&t| read.contains(&u32::from(t)));
        host.root_uavs.retain(|&u| written.contains(&u32::from(u)));
        // (It takes no word of a table then, so none needs to be made for it.)
        if !host.root_srvs.contains(&SLOT_TABLES) {
            host.slot_views.clear();
        }
    }
    if host.root_uavs.contains(&SLOT_RT_COUNTS) {
        return Err("it counts its rays, for which there is no buffer".into());
    }
    host = hustler_host(host);
    let mark = fingerprint(&host);
    let only_reads = ours && only_reads(&host.dxil) && raw.is_none_or(only_reads);
    let bindings = encode_bindings(&host, named && !ours, only_reads);
    let read = Bindings::read(&bindings)?;
    if read.stage != bindings_stage(pack_stage) {
        return Err(format!(
            "bindings are of a {:?} program, not stage {pack_stage}",
            read.stage
        ));
    }
    Ok(EntryOut {
        hash,
        stage: pack_stage,
        form: FORM_USUAL,
        mark,
        bindings,
        code: std::mem::take(&mut host.dxil),
    })
}

/// Whether the hand-written replacements were opened (`prepare_replacements`):
/// the translation of a program with one is then not taken where the
/// replacement is, as `larp_gpu::pack_piece::usual` takes it in
/// LarpSandwich_Native's pack tool.
static REPLACEMENTS: AtomicBool = AtomicBool::new(false);

/// The folder in `shaders/replace` with the raw versions of shadow programs ([`FORM_RAW`]).
const RAW_FOLDER: &str = "raw";

/// dxc's target profile of a replacement named `<16 hex>.<stage>`.
fn replacement_profile(name: &str) -> Option<&'static str> {
    let (_, stage) = name.split_once('.')?;
    Some(match stage {
        "compute" => "cs_6_6",
        "pixel" => "ps_6_6",
        "vertex" => "vs_6_6",
        "mesh" => "ms_6_6",
        _ => return None,
    })
}

/// The newest modification time of an include (`*.hlsli`, `*.h`) under `dir`.
fn newest_include(dir: &Path, newest: &mut Option<std::time::SystemTime>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            newest_include(&path, newest);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("hlsli" | "h")) {
            if let Ok(made) = path.metadata().and_then(|m| m.modified()) {
                *newest = (*newest).max(Some(made));
            }
        }
    }
}

/// The compiler `apps/larp`'s build script uses for the replacements: the
/// `DXC` env var's, else the newest Windows Kits dxc, else `dxc` on the path.
fn dxc_path() -> PathBuf {
    if let Some(named) = std::env::var_os("DXC").filter(|d| !d.is_empty()) {
        return named.into();
    }
    #[cfg(windows)]
    {
        let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let mut found: Vec<PathBuf> = std::fs::read_dir(kits)
            .into_iter()
            .flatten()
            .flatten()
            .map(|version| version.path().join("x64").join("dxc.exe"))
            .filter(|exe| exe.is_file())
            .collect();
        found.sort();
        if let Some(newest) = found.pop() {
            return newest;
        }
    }
    "dxc".into()
}

/// Whether `dir` holds replacement sources (`<16 hex>.<stage>.hlsl`).
fn has_replacement_sources(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let path = e.path();
            path.extension().is_some_and(|x| x == "hlsl")
                && path.file_stem().is_some_and(|s| replacement_profile(&s.to_string_lossy()).is_some())
        })
    })
}

/// Whether `dir` can be created and written to (the compiled replacements' home).
fn writable_dir(dir: &Path) -> bool {
    std::fs::create_dir_all(dir).is_ok() && {
        let probe = dir.join(".pack-builder-probe");
        std::fs::write(&probe, b"").is_ok() && std::fs::remove_file(&probe).is_ok()
    }
}

/// A source to compile: where to, for which stage, and what is defined for it.
struct Compile {
    from: PathBuf,
    to: PathBuf,
    profile: &'static str,
    with: Option<&'static str>,
}

/// Compiles the replacement sources in `sources` into `out` beside their
/// declarations, what is stale only, with dxc as `apps/larp`'s build script
/// compiles them (`-O3`, validated, reflection stripped): at pack-build
/// time, so the game itself never compiles anything. Returns a line for the
/// log; a source that fails to compile is left out with its reason.
fn compile_replacements(sources: &Path, out: &Path, jobs: usize) -> Result<String, String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut include = None;
    if let Some(shaders) = sources.parent() {
        newest_include(shaders, &mut include);
    }
    let modified = |path: &Path| path.metadata().and_then(|m| m.modified()).ok();
    let mut stale: Vec<Compile> = Vec::new();
    let (mut made, mut total) = (0usize, 0usize);
    // The folders beside the replacements, each into one of its name; and what can be compiled with two halves to a word, once more so.
    let mut folders = vec![(sources.to_path_buf(), out.to_path_buf())];
    folders.extend([RAW_FOLDER, meshes::FOLDER].map(|of| (sources.join(of), out.join(of))).into_iter().filter(|(from, _)| from.is_dir()));
    for (from, to) in &folders {
        let packed = to.join(meshes::PACKED_FOLDER);
        std::fs::create_dir_all(&packed).map_err(|e| format!("{}: {e}", packed.display()))?;
        let listed = std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?;
        for path in listed.flatten().map(|e| e.path()) {
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            if path.extension().is_none_or(|x| x != "hlsl") {
                continue;
            }
            let Some(profile) = replacement_profile(name) else { continue };
            // (Those written for both have it from a file they share.)
            let both = from.ends_with(meshes::FOLDER) || std::fs::read_to_string(&path).is_ok_and(|text| text.contains(meshes::ASKS));
            for (to, with) in [(to, None), (&packed, Some(meshes::ASKS))].into_iter().take(1 + usize::from(both)) {
                total += 1;
                let to = to.join(format!("{name}.dxil"));
                let fresh = modified(&to).is_some_and(|made| Some(made) >= modified(&path) && Some(made) >= include);
                if fresh {
                    made += 1;
                } else {
                    stale.push(Compile { from: path.clone(), to, profile, with });
                }
            }
        }
    }
    let compiler = dxc_path();
    let failures: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let queue: Mutex<std::collections::VecDeque<Compile>> = Mutex::new(stale.into_iter().collect());
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(4).max(1) {
            scope.spawn(|| loop {
                let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                let Some(Compile { from, to, profile, with }) = next else { break };
                let part = to.with_extension("dxil.part");
                let run = std::process::Command::new(&compiler)
                    .args(["-nologo", "-T", profile, "-E", "main", "-HV", "2021", "-O3", "-Qstrip_reflect"])
                    .args(with.map(|with| ["-D".to_owned(), format!("{with}=1")]).into_iter().flatten())
                    .arg(&from)
                    .arg("-Fo")
                    .arg(&part)
                    .output();
                let why = match run {
                    Ok(run) if run.status.success() => std::fs::rename(&part, &to).err().map(|e| e.to_string()),
                    Ok(run) => Some(format!("{}:\n{}", from.display(), String::from_utf8_lossy(&run.stderr))),
                    Err(e) => Some(format!("dxc ({}) did not start: {e}; name the compiler in DXC", compiler.display())),
                };
                if let Some(why) = why {
                    failures.lock().unwrap_or_else(|e| e.into_inner()).push(why);
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap_or_else(|e| e.into_inner());
    if failures.len() == total {
        return Err(failures.join("\n"));
    }
    made += total - failures.len() - made;
    for entry in std::fs::read_dir(sources).map_err(|e| format!("{}: {e}", sources.display()))?.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|x| ["views", "interface", "cbvs", "srvs", "tsrvs", "tuavs", "like"].contains(&x.to_str().unwrap_or_default())) {
            let to = out.join(path.file_name().expect("a file name"));
            if std::fs::copy(&path, &to).is_err() {
                return Err(format!("{}: could not copy the declaration beside the replacement", to.display()));
            }
        }
    }
    let mut line = format!("compiled {made} of {total} hand-written replacements in {}", out.display());
    if !failures.is_empty() {
        line.push_str(&format!("; {} refused:\n{}", failures.len(), failures.join("\n")));
    }
    Ok(line)
}

/// Finds the hand-written replacements, compiles them where only their
/// sources are there, and opens the folder (`larp_gpu::shader_replace`),
/// as LarpSandwich_Native's pack tool opens its folder at its start. The
/// sources are the folder `$LARP_SHADER_REPLACE` names when it holds `.hlsl`
/// files, else this tree's `shaders/replace` (two folders above the built
/// tool, or under the working folder). A line for the log; no folder at all
/// leaves the tool translating as it did, with the programs only a
/// replacement can make counted under `refused` as before.
/// Where the hand-written replacement sources are: the folder
/// `$LARP_SHADER_REPLACE` names when it holds `.hlsl` files, else this
/// tree's `shaders/replace` (two folders above the built tool, or under
/// the working folder).
fn replacement_sources(exe_dir: &Path) -> Option<PathBuf> {
    let env_dir = std::env::var_os("LARP_SHADER_REPLACE").map(PathBuf::from);
    match &env_dir {
        Some(dir) if has_replacement_sources(dir) => Some(dir.clone()),
        Some(_) => None,
        None => {
            let repo = exe_dir.join("../../shaders/replace");
            let here = PathBuf::from("shaders/replace");
            [repo, here].into_iter().find(|d| has_replacement_sources(d))
        }
    }
}

fn prepare_replacements(jobs: usize) -> String {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let sources = replacement_sources(&exe_dir);
    if let Some(sources) = &sources {
        let beside = exe_dir.join("shader-replace");
        let out = if writable_dir(&beside) {
            beside.clone()
        } else {
            std::env::temp_dir().join("larp-pack-shader-replace")
        };
        if out != beside {
            // SAFETY: before any worker thread runs, and the value is read at once by
            // `shader_replace::open` below (which then keeps the folder it read).
            unsafe { std::env::set_var("LARP_SHADER_REPLACE", &out) };
        }
        match compile_replacements(sources, &out, jobs) {
            Ok(line) => {
                return match larp_gpu::shader_replace::open() {
                    Ok(()) => {
                        REPLACEMENTS.store(true, Ordering::Relaxed);
                        format!("{line}; opened")
                    }
                    Err(why) => format!("{line}; none opened ({why})"),
                };
            }
            Err(why) => return format!("refused: {why}"),
        }
    }
    match larp_gpu::shader_replace::open() {
        Ok(()) => {
            REPLACEMENTS.store(true, Ordering::Relaxed);
            "opened: hand-written programs over translations, where one is written".into()
        }
        Err(why) => format!(
            "replacements none opened ({why}); programs only a replacement can make will be left out"
        ),
    }
}

/// Which hand-written programs are taken where there is a translation too (`LARP_PACK_REPLACE`): `rt`, only those that trace rays or share
/// an atlas with one that does; else every compute and pixel program.
fn only_tracing() -> bool {
    static ONLY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ONLY.get_or_init(|| std::env::var("LARP_PACK_REPLACE").is_ok_and(|v| v.trim().eq_ignore_ascii_case("rt")))
}

/// Whether program `hash` keeps its translation although one is written by hand: where the translation does something for this renderer that
/// the hand-written one does not (the player's HDR settings), and where the layer draws the hand-written one another way than this renderer
/// (rectangles without a geometry stage, mesh programs with limits of their own).
fn translated_here(hash: u64, stage: HwStage) -> bool {
    !matches!(stage, HwStage::Cs | HwStage::Ps) || emit::hdr_join::ALL.contains(&hash)
}

/// The raw version of shadow program `hex`, bound as `host` is.
fn raw_version(hex: &str, host: &HostShader) -> Result<Option<Vec<u8>>, String> {
    let Some(folder) = larp_gpu::shader_replace::place() else { return Ok(None) };
    let file = folder.join(RAW_FOLDER).join(format!("{hex}.compute.dxil"));
    if !file.is_file() {
        return Ok(None);
    }
    larp_gpu::shader_replace::code_for(&file, host).map(Some)
}

/// The sun shadow's tile programs: the depth pass and the classifier. With promoted bindings NVIDIA's RTX 40 cards take whole tiles of
/// 16 x 16 lit pixels for shadowed ones (VODKA 0.7.3; its guard is `pipeline::host`'s, which nothing made from a pack comes through).
/// (As `larp_gpu::pack_piece::SUN_TILES`, from LarpSandwich_Native b6d1064; this tool's inlined copy of `usual` follows it.)
const SUN_TILES: [u64; 2] = [0x2f03_a2df_1050_3cef, 0x9991_e29f_eaa2_6e3e];

/// The filters of the traced local shadows' atlas. They trace no rays, but what is written by hand for the programs that do fills the atlas
/// with bytes of another layout than the console's (`by_hash/code.rs`, issue #2806), and a translation of these would read them wrongly.
/// (As `larp_gpu::pack_piece::ATLAS_FILTERS`, from LarpSandwich_Native b6d1064.)
const ATLAS_FILTERS: [u64; 2] = [0xb1eb_5db3_61c1_0621, 0xc078_2359_1d4c_66c0];

fn one_of(hash: &str, all: &[u64]) -> bool {
    u64::from_str_radix(hash, 16).is_ok_and(|h| all.contains(&h))
}

/// Whether a program is translated with nothing promoted.
fn lean(hash: &str, nvidia: bool) -> bool {
    nvidia && one_of(hash, &SUN_TILES)
}

struct Done {
    index: usize,
    entries: Vec<EntryOut>,
    info: Option<String>,
    failures: Vec<String>,
    /// What is worth a word and no failure.
    notes: Vec<String>,
    /// The translation of a pixel program that is taken as written by hand: what stands beside a joined form of it.
    spare: Option<EntryOut>,
    by_hand: bool,
}

fn translate_one(index: usize, f: &Found, only: bool) -> Done {
    let (mut entries, mut failures, mut notes) = (Vec::new(), Vec::new(), Vec::new());
    let (mut info, mut raw, mut spare, mut by_hand_here) = (None, None, None, false);
    let Some(stage) = f.stage else {
        return Done {
            index,
            entries,
            info,
            failures,
            notes,
            spare,
            by_hand: false,
        };
    };
    let stage_byte = pack_stage(stage);
    // (The wrapper `pack_piece`'s `plain` uses in LarpSandwich_Native's `larp-gpu`, with the
    // postfx strips at their default; `unpromoted` is its hand-written programs' translation,
    // with nothing taken out of the tables.)
    let run = |quad_form: bool, unpromoted: bool| -> Result<HostShader, String> {
        emit::with_direct_tables(false, || {
            emit::with_postfx_strips(emit::Strips::default(), || {
                let make = || {
                    if quad_form {
                        emit::translate_quad_masked(&f.bytes)
                    } else {
                        emit::translate(&f.bytes)
                    }
                };
                if unpromoted {
                    emit::with_promote_cbvs_disabled(make)
                } else {
                    make()
                }
            })
        })
        .map_err(|e| e.to_string())
    };
    let plain_fp = |host: &HostShader| {
        let mut b = host.clone();
        b.dxil = Vec::new();
        let text = format!("{b:?}").replace(", direct_tables: false", "");
        blake3::hash(text.as_bytes()).to_hex()[..32].to_owned()
    };
    // A program written by hand stands in place of the translation's code where
    // `pack_piece::usual` (LarpSandwich_Native's `larp-gpu`) takes it: where the
    // program traces rays, shares an atlas with one that does, or does not translate
    // at all. The interface a replacement binds is the unpromoted translation's, or
    // the one its `.interface` file makes from the console layout.
    let hex = format!("{:016x}", f.hash);
    let ready = REPLACEMENTS.load(Ordering::Relaxed);
    let written = ready
        && ["vertex", "pixel", "compute", "mesh"]
            .iter()
            .any(|s| larp_gpu::shader_replace::has(&hex, s));
    // (What the thread's last program left behind is not this one's.)
    emit::reads_views_by_number();
    let made = run(false, lean(&hex, emit::host_nvidia()));
    let named = !emit::reads_views_by_number();
    let made = match made {
        Ok(host) => Some((host, None)),
        Err(why) => {
            let by_hand = ready.then(|| {
                let container = Container::parse(&f.bytes).ok()?;
                let part = container.part(FourCC::DXIL)?;
                larp_shader::native_programs(part.data).ok()?.into_iter().find_map(|n| {
                    let stage_name = larp_gpu::shader_replace::stage_name(n.stage)?;
                    larp_gpu::shader_replace::without_translation(&hex, stage_name, &n)
                })
            }).flatten();
            match by_hand {
                Some(host) => Some((host, Some(why))),
                None => {
                    failures.push(format!("{:016x} {:?}: {why}", f.hash, stage));
                    None
                }
            }
        }
    };
    if let Some((host, untranslated)) = made {
        let mut by_hand = host.clone();
        let mut refused: Option<String> = None;
        if written && untranslated.is_none() {
            match run(false, true) {
                Ok(unpromoted) => by_hand = unpromoted,
                Err(why) => refused = Some(why),
            }
        }
        let mut ours = refused.is_none()
            && larp_gpu::shader_replace::stage_name(by_hand.stage)
                .is_some_and(|s| larp_gpu::shader_replace::apply(&hex, s, &mut by_hand).is_some());
        let traces = one_of(&hex, &ATLAS_FILTERS)
            || (SLOT_RTAS..SLOT_RTAS + RTAS_VIEWS).any(|t| by_hand.root_srvs.contains(&t));
        let fits = ours;
        ours = ours && (untranslated.is_some() || traces || !(only_tracing() || translated_here(f.hash, stage)));
        // (Where the two may stand for each other: a filter of the shadows' atlas reads what one kind alone wrote.)
        let mut other = if untranslated.is_some() || traces || !matches!(stage, HwStage::Cs | HwStage::Ps) {
            None
        } else if ours {
            Some(finished(f.hash, stage_byte, host.clone(), false, None, named))
        } else if fits && emit::hdr_join::ALL.contains(&f.hash) {
            Some(finished(f.hash, stage_byte, by_hand.clone(), true, None, false))
        } else {
            None
        };
        // What the renderer cannot bind is no reason to go without the program where there is a translation of it.
        if ours
            && untranslated.is_none()
            && let Err(why) = finished(f.hash, stage_byte, by_hand.clone(), true, None, false)
        {
            notes.push(format!("{hex}: the hand-written program is not taken: {why}"));
            ours = false;
        }
        if ours {
            match raw_version(&hex, &by_hand) {
                Ok(None) => {}
                Ok(Some(code)) => raw = Some(code),
                Err(why) => notes.push(format!("{hex}: no raw version: {why}")),
            }
            if raw.is_some() {
                other = None;
            }
            if stage == HwStage::Ps && untranslated.is_none() {
                spare = finished(f.hash, stage_byte, host.clone(), false, None, named).ok();
            }
        }
        let host = if ours {
            by_hand
        } else if let Some(why) = &refused {
            failures.push(format!("{:016x} {:?}: {why}", f.hash, stage));
            host
        } else if let Some(why) = &untranslated {
            failures.push(format!("{:016x} {:?}: {why}", f.hash, stage));
            host
        } else {
            host
        };
        let usable = ours || (refused.is_none() && untranslated.is_none());
        if only {
            let rtas = host
                .user_data
                .iter()
                .filter(|u| matches!(u.root, RootType::Other(c) if (USER_RTAS..USER_RTAS + 4).contains(&c)))
                .count();
            info = Some(format!(
                "{:016x} {:?} dxil={} dxil_b3={} fp_plain={} fp={} rtas={} indexed={} every_slot={} \
                 root_uavs={:?} root_srvs={:?}",
                f.hash,
                stage,
                host.dxil.len(),
                &blake3::hash(&host.dxil).to_hex()[..16],
                plain_fp(&host),
                fingerprint(&hustler_host(host.clone()))
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
                rtas,
                host.root_indexed_views.len(),
                host.slot_views
                    .iter()
                    .filter(|&&(_, e)| e == u32::MAX)
                    .count(),
                host.root_uavs,
                host.root_srvs,
            ));
        }
        if usable {
            // (A mesh program in the terms of its translation: written and measured for NVIDIA's cards.)
            let written = if stage == HwStage::Ms && !ours && emit::host_nvidia() {
                meshes::written(f.hash, &host, &host.dxil, false).unwrap_or_else(|why| {
                    notes.push(format!("{hex}: the hand-written mesh program is not taken: {why}"));
                    None
                })
            } else {
                None
            };
            match finished(f.hash, stage_byte, host, ours, raw.as_deref(), named) {
                Ok(e) => {
                    if only {
                        if let Some(text) = &mut info {
                            text.push_str(" bind=ok");
                            if ours {
                                text.push_str(" replaced=1");
                            }
                        }
                    }
                    if let Some(code) = raw {
                        let (hash, stage, mark) = (e.hash, e.stage, e.mark);
                        entries.push(EntryOut { hash, stage, form: FORM_RAW, mark, bindings: Vec::new(), code });
                    }
                    if let Some(code) = written {
                        let (hash, stage, mark) = (e.hash, e.stage, e.mark);
                        entries.push(EntryOut { hash, stage, form: FORM_WRITTEN, mark, bindings: Vec::new(), code });
                    }
                    by_hand_here = ours;
                    entries.push(e);
                    match other {
                        Some(Ok(e)) => entries.push(EntryOut { form: FORM_OTHER, ..e }),
                        Some(Err(why)) => notes.push(format!("{hex}: no second version: {why}")),
                        None => {}
                    }
                }
                Err(why) => {
                    failures.push(format!("{:016x} {:?}: {why}", f.hash, stage));
                    if only {
                        if let Some(text) = &mut info {
                            text.push_str(&format!(" bind=refused:{why}"));
                        }
                    }
                }
            }
        }
    }
    if stage == HwStage::Ps {
        emit::reads_views_by_number();
        match run(true, false) {
            Ok(host) => match finished(f.hash, STAGE_QUAD, host, false, None, !emit::reads_views_by_number()) {
                Ok(e) => entries.push(e),
                Err(why) => failures.push(format!("{:016x} quad: {why}", f.hash)),
            },
            Err(why) => failures.push(format!("{:016x} quad: {why}", f.hash)),
        }
    }
    Done {
        index,
        entries,
        info,
        failures,
        notes,
        spare,
        by_hand: by_hand_here,
    }
}

/// How the usual form of a program is translated here ([`translate_one`]).
fn as_usual<T>(make: impl FnOnce() -> T) -> T {
    emit::with_direct_tables(false, || emit::with_postfx_strips(emit::Strips::default(), make))
}

/// The code of program `f` with two of its 16-bit values to a word, for `stage`, that is bound as `usual` is; `by_hand`: that one is written by
/// hand. None where there is no such value, or no such code.
fn packed_one(f: &Found, stage: u8, usual: &EntryOut, by_hand: bool) -> Option<Vec<u8>> {
    let e = if by_hand && stage == STAGE_PIXEL {
        let hex = format!("{:016x}", f.hash);
        let mut host = as_usual(|| emit::with_promote_cbvs_disabled(|| emit::translate(&f.bytes))).ok()?;
        larp_gpu::shader_replace::apply(&hex, "pixel", &mut host)?;
        let file = larp_gpu::shader_replace::place()?.join(meshes::PACKED_FOLDER).join(format!("{hex}.pixel.dxil"));
        host.dxil = file.is_file().then(|| larp_gpu::shader_replace::code_for(&file, &host))?.ok()?;
        finished(f.hash, stage, host, true, None, false)
    } else {
        emit::reads_views_by_number();
        let host = as_usual(|| emit::translate_packed(&f.bytes, stage == STAGE_QUAD, false)).ok()??;
        finished(f.hash, stage, host, false, None, !emit::reads_views_by_number())
    };
    e.ok().filter(|e| e.bindings == usual.bindings).map(|e| e.code)
}

/// The code of program `f` as half of a pair whose values go through the card's memory, for `stage`, that is bound as `usual` is but for that memory.
/// An error, with the reason, where a program cannot be one: it has no such values, writes memory, or is written by hand.
fn memory_one(f: &Found, stage: u8, usual: &EntryOut) -> Result<Vec<u8>, String> {
    emit::reads_views_by_number();
    let make = || if stage == STAGE_QUAD { emit::translate_quad_masked_through_memory(&f.bytes) } else { emit::translate_through_memory(&f.bytes) };
    let mut host = as_usual(make).map_err(|e| e.to_string())?;
    let views = if stage == STAGE_MESH { &mut host.root_uavs } else { &mut host.root_srvs };
    let before = views.len();
    views.retain(|&register| register != emit::SLOT_RING);
    if views.len() + 1 != before {
        return Err("it does not use the memory for the values".into());
    }
    let e = finished(f.hash, stage, host, false, None, !emit::reads_views_by_number())?;
    if e.bindings != usual.bindings {
        return Err("it is bound otherwise than the usual form".into());
    }
    Ok(e.code)
}

/// Every program of `list`, as `(stage number in the list, hash)` pairs.
fn parse_pipelines(data: &[u8]) -> Result<Vec<Vec<(u8, u64)>>, String> {
    let mut r = data
        .strip_prefix(b"VICPSOS1")
        .ok_or("not a list of pipelines (no VICPSOS1 tag)")?;
    let mut out = Vec::new();
    while !r.is_empty() {
        if r.len() < 4 {
            break;
        }
        let len = u32::from_le_bytes(r[..4].try_into().unwrap()) as usize;
        let Some(record) = r.get(4..4 + len) else {
            break;
        };
        r = &r[4 + len..];
        let mut programs = Vec::new();
        let mut p = record;
        if p.is_empty() {
            continue;
        }
        let count = p[0] as usize;
        p = &p[1..];
        for _ in 0..count {
            if p.len() < 9 {
                return Err("a pipeline record ends inside its programs".into());
            }
            programs.push((p[0], u64::from_le_bytes(p[1..9].try_into().unwrap())));
            p = &p[9..];
        }
        out.push(programs);
    }
    Ok(out)
}

/// The mesh and pixel programs of a list that are drawn with together.
fn pairs_of(pipes: &[Vec<(u8, u64)>]) -> BTreeSet<(u64, u64)> {
    let of = |pipe: &[(u8, u64)], stage: u8| pipe.iter().find(|p| p.0 == stage).map(|p| p.1);
    pipes.iter().filter_map(|pipe| Some((of(pipe, 7)?, of(pipe, 1)?))).collect()
}

/// The list stage numbers of `render/created.rs` at the pack's stages.
fn list_stage(stage: u8) -> Option<u8> {
    match stage {
        0 => Some(STAGE_VERTEX),
        1 => Some(STAGE_PIXEL),
        5 => Some(STAGE_COMPUTE),
        7 => Some(STAGE_MESH),
        _ => None,
    }
}

fn coverage(pipes: &[Vec<(u8, u64)>], readable: &HashSet<(u64, u8)>) {
    let mut need = HashSet::new();
    let mut need_quad = HashSet::new();
    for pipe in pipes {
        for &(stage, hash) in pipe {
            let Some(s) = list_stage(stage) else { continue };
            need.insert((hash, s));
            need_quad.insert((hash, s));
            if stage == 1 {
                need_quad.insert((hash, STAGE_QUAD));
            }
        }
    }
    let held = |set: &HashSet<(u64, u8)>| set.iter().filter(|k| readable.contains(*k)).count();
    let missing: Vec<String> = need_quad
        .difference(readable)
        .take(8)
        .map(|&(h, s)| format!("{h:016x}/stage{s}"))
        .collect();
    let whole = pipes
        .iter()
        .filter(|pipe| {
            pipe.iter().all(|&(stage, hash)| {
                list_stage(stage).is_some_and(|s| readable.contains(&(hash, s)))
            })
        })
        .count();
    println!(
        "coverage     {} of {} listed programs ({} with quad forms), {} of {} pipelines whole{}",
        held(&need),
        need.len(),
        held(&need_quad),
        whole,
        pipes.len(),
        if missing.is_empty() {
            String::new()
        } else {
            format!("; missing e.g. {}", missing.join(" "))
        }
    );
}

/// Writes the pack: header, entries by rising key, then bindings and code
/// behind each. Streams to a `.new` file, put in place when whole.
fn write_pack(path: &Path, entries: &mut [EntryOut]) -> Result<(), String> {
    entries.sort_by_key(|e| (e.hash, e.stage, e.form));
    if let Some(p) = entries
        .windows(2)
        .find(|p| (p[0].hash, p[0].stage, p[0].form) == (p[1].hash, p[1].stage, p[1].form))
    {
        return Err(format!(
            "two programs of one key: {:016x}/stage{}/form{}",
            p[0].hash, p[0].stage, p[0].form
        ));
    }
    let mut at = (16 + 56 * entries.len()) as u64;
    let mut index = Vec::with_capacity(entries.len() * 56);
    for e in entries.iter() {
        index.extend(e.hash.to_le_bytes());
        index.extend([e.stage, e.form, 0, 0]);
        index.extend((e.code.len() as u32).to_le_bytes());
        index.extend(at.to_le_bytes());
        index.extend(e.mark);
        index.extend(e.check());
        index.extend((e.bindings.len() as u32).to_le_bytes());
        index.extend([0; 4]);
        at += (e.bindings.len() + e.code.len()) as u64;
    }
    let tmp = path.with_extension("pack.new");
    let mut file = std::io::BufWriter::with_capacity(
        1 << 20,
        std::fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?,
    );
    let put = |file: &mut std::io::BufWriter<std::fs::File>, bytes: &[u8]| {
        file.write_all(bytes).map_err(|e| e.to_string())
    };
    put(&mut file, b"HUSTLER2")?;
    put(&mut file, &(entries.len() as u32).to_le_bytes())?;
    put(&mut file, &[0; 4])?;
    put(&mut file, &index)?;
    for e in entries.iter() {
        put(&mut file, &e.bindings)?;
        put(&mut file, &e.code)?;
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(|e| format!("{} -> {}: {e}", tmp.display(), path.display()))
}

/// The host card's translation settings, set on the translator before any
/// worker runs. Returns a line to print.
fn setup_host(no_probe: bool, no_view_limits: bool) -> String {
    let mut line = String::from("host         ");
    if !no_probe {
        #[cfg(windows)]
        {
            use windows::Win32::Graphics::Direct3D::*;
            use windows::Win32::Graphics::Direct3D12::*;
            use windows::Win32::Graphics::Dxgi::*;
            let probed = (|| -> Result<String, String> {
                // SAFETY: plain D3D12/DXGI calls with valid out pointers.
                unsafe {
                    let mut device: Option<ID3D12Device> = None;
                    D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)
                        .map_err(|e| e.to_string())?;
                    let device = device.ok_or("no device")?;
                    let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))
                        .map_err(|e| e.to_string())?;
                    let adapter: IDXGIAdapter1 = factory
                        .EnumAdapterByLuid(device.GetAdapterLuid())
                        .map_err(|e| e.to_string())?;
                    let desc = adapter.GetDesc1().map_err(|e| e.to_string())?;
                    if desc.Flags & 2 != 0 || (desc.VendorId == 0x1414 && desc.DeviceId == 0x8c) {
                        return Err("the default device is the software adapter".into());
                    }
                    let mut o1 = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
                    let _ = device.CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS1,
                        (&raw mut o1).cast(),
                        size_of_val(&o1) as u32,
                    );
                    let mut o4 = D3D12_FEATURE_DATA_D3D12_OPTIONS4::default();
                    let fp16 = device
                        .CheckFeatureSupport(
                            D3D12_FEATURE_D3D12_OPTIONS4,
                            (&raw mut o4).cast(),
                            size_of_val(&o4) as u32,
                        )
                        .is_ok()
                        && o4.Native16BitShaderOpsSupported.as_bool();
                    let nvidia = desc.VendorId == 0x10de;
                    let amd = desc.VendorId == 0x1002;
                    emit::set_host_nvidia(nvidia);
                    emit::set_host_amd(amd);
                    emit::set_host_rdna2(amd && emit::rdna2_device(desc.DeviceId));
                    emit::set_host_rx_9000(desc.VendorId, desc.DeviceId);
                    emit::set_host_max_wave(o1.WaveLaneCountMax);
                    emit::set_host_native_fp16(fp16);
                    Ok(format!(
                        "{} vendor={:#06x} device={:#06x} wave={}..{} fp16={}",
                        String::from_utf16_lossy(&desc.Description)
                            .trim_end_matches('\0')
                            .trim(),
                        desc.VendorId,
                        desc.DeviceId,
                        o1.WaveLaneCountMin,
                        o1.WaveLaneCountMax,
                        fp16
                    ))
                }
            })();
            match probed {
                Ok(text) => line.push_str(&format!("probed: {text}")),
                Err(why) => line.push_str(&format!("probe failed ({why}); translator defaults")),
            }
        }
        #[cfg(not(windows))]
        {
            line.push_str("probe is Windows-only; translator defaults");
        }
    } else {
        line.push_str("not probed (--no-probe); translator defaults");
    }
    // The overrides `apps/larp translate` takes, after the probe.
    if let Some(n) = std::env::var("LARP_HOST_MAX_WAVE")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        emit::set_host_max_wave(n);
        line.push_str(&format!(" LARP_HOST_MAX_WAVE={n}"));
    }
    if let Ok(v) = std::env::var("LARP_HOST_NVIDIA") {
        let on = v.trim() == "1"
            || v.trim().eq_ignore_ascii_case("on")
            || v.trim().eq_ignore_ascii_case("true");
        emit::set_host_nvidia(on);
        line.push_str(&format!(" LARP_HOST_NVIDIA={v}"));
    }
    if !no_view_limits {
        emit::set_view_heap_limit(VIEW_SLOTS - 1);
        emit::set_view_title_limit(VIEW_TITLE);
        line.push_str(&format!(" view limits {}/{VIEW_TITLE}", VIEW_SLOTS - 1));
    }
    let set_switches: Vec<&str> = larp_shader::SWITCHES
        .iter()
        .copied()
        .filter(|n| std::env::var_os(n).is_some())
        .collect();
    if !set_switches.is_empty() {
        line.push_str(&format!("; LARP switches set: {}", set_switches.join(" ")));
    }
    line
}

fn run() -> Result<(), String> {
    let args = parse_args();
    if args.compile_replacements {
        // Release packaging: compile the hand-written replacements beside
        // this tool (bin\shader-replace) so a release tree needs no sources.
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let sources = replacement_sources(&exe_dir).ok_or("no replacement sources found (shaders/replace)")?;
        let jobs = args
            .jobs
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()))
            .max(1);
        let line = compile_replacements(&sources, &exe_dir.join("shader-replace"), jobs)?;
        println!("replacements  {line}");
        return Ok(());
    }
    let started = std::time::Instant::now();
    let mut scan = scan(&args.root, args.max_file_mb);
    let mut tally = BTreeMap::new();
    classify(&mut scan.found, &mut tally);
    let usable: Vec<usize> = scan
        .found
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            f.stage.is_some() && (args.only_hash.is_empty() || args.only_hash.contains(&f.hash))
        })
        .map(|(i, _)| i)
        .collect();
    println!(
        "containers   {} distinct of {} found ({} duplicates), {} files read, {} skipped over {} MiB, {} unreadable",
        scan.found.len(),
        scan.records,
        scan.duplicates,
        scan.files,
        scan.skipped_large,
        args.max_file_mb,
        scan.unreadable
    );
    // Every build of the game has some of these: nothing a PC draws with, and nothing is missing without them
    // (LarpSandwich_Native 7294279's tally wording, mapped to `classify`'s reasons: a container that is
    // no DXBC, has no DXIL part, or holds only a stage no PC program has). A malformed native blob
    // (`native: ...`) is a real refusal, not an expected skip, and keeps its own word.
    for (why, n) in &tally {
        if why.starts_with("native:") {
            println!("  refused {n:>6}  {why}");
        } else {
            println!("  skipped {n:>6}  {why} (expected, not an error)");
        }
    }
    if args.scan_only {
        let mut list: Vec<&Found> = scan.found.iter().collect();
        list.sort_by_key(|f| f.hash);
        for f in list {
            println!("{:016x} {:?} {} B", f.hash, f.stage, f.bytes.len());
        }
        println!(
            "scanned      {} translatable of {} containers in {:?}",
            usable.len(),
            scan.found.len(),
            started.elapsed()
        );
        return Ok(());
    }
    if args.out.is_none() && args.only_hash.is_empty() {
        usage();
    }
    println!("{}", setup_host(args.no_probe, args.no_view_limits));

    let jobs = args
        .jobs
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()))
        .max(1);
    // The hand-written replacements: compiled here, at pack-build time, and
    // opened before any worker translates (their folder is read once).
    println!("replacements  {}", prepare_replacements(jobs));
    let only = !args.only_hash.is_empty();
    let found = &scan.found;
    let done: Mutex<Vec<Done>> = Mutex::new(Vec::new());
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(usable.len().max(1)) {
            scope.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&i) = usable.get(k) else { break };
                    // (For the launcher, which shows how far it is.)
                    if k % 100 == 0 {
                        println!("PROGRESS {k}/{}", usable.len());
                    }
                    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        translate_one(i, &found[i], only)
                    }));
                    let out = match out {
                        Ok(o) => o,
                        Err(_) => Done {
                            index: i,
                            entries: Vec::new(),
                            info: None,
                            failures: vec![format!("{:016x}: translation panicked", found[i].hash)],
                            notes: Vec::new(),
                            spare: None,
                            by_hand: false,
                        },
                    };
                    done.lock().unwrap_or_else(|e| e.into_inner()).push(out);
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    done.sort_by_key(|d| d.index);
    let mut entries: Vec<EntryOut> = Vec::new();
    let mut failures: BTreeMap<String, usize> = BTreeMap::new();
    let mut infos = Vec::new();
    // Usual programs by (hash, pack stage): their code and fingerprint, for the joined forms.
    let mut usual: HashMap<(u64, u8), (usize, [u8; 16])> = HashMap::new();
    let mut quad_fp: HashMap<u64, [u8; 16]> = HashMap::new();
    for d in &mut done {
        if let Some(text) = &d.info {
            infos.push(text.clone());
        }
        for why in &d.failures {
            let key = why.split_once(": ").map_or(why.clone(), |(_, rest)| {
                rest.rsplit(" at 0x").next().unwrap_or(rest).to_owned()
            });
            let _ = key;
            *failures.entry(why.clone()).or_default() += 1;
        }
        for (i, e) in d.entries.iter().enumerate() {
            if e.form == FORM_USUAL && e.stage != STAGE_QUAD {
                usual.insert((e.hash, e.stage), (entries.len() + i, e.mark));
            }
            if e.stage == STAGE_QUAD {
                quad_fp.insert(e.hash, e.mark);
            }
        }
        entries.append(&mut d.entries);
    }
    // The per-program failure lines name one program each; print them grouped by their reason.
    // These are real errors (a program a PC pipeline wants and cannot have): `refused`, as in
    // LarpSandwich_Native 7294279's tally, never the expected-skip wording above.
    // With the reason, the programs: which they are says whether anybody misses them.
    let mut reasons: BTreeMap<&str, (usize, Vec<&str>)> = BTreeMap::new();
    for (why, n) in &failures {
        let (program, reason) = why.split_once(": ").unwrap_or(("", why));
        let of = reasons.entry(reason).or_default();
        of.0 += n;
        of.1.push(program);
    }
    for text in &infos {
        println!("{text}");
    }
    println!(
        "by hand      {} programs, {} of them with a raw version for Ray Reconstruction",
        done.iter().filter(|d| d.by_hand).count(),
        entries.iter().filter(|e| e.form == FORM_RAW).count()
    );
    for note in done.iter().flat_map(|d| &d.notes) {
        println!("by hand      {note}");
    }
    for (why, (n, programs)) in reasons.iter().take(20) {
        println!("refused      {n:>6}  {why}");
        println!("             {}", programs.iter().take(40).copied().collect::<Vec<_>>().join(", "));
    }
    if reasons.len() > 20 {
        println!(
            "refused      {} further reasons not shown",
            reasons.len() - 20
        );
    }
    if only && args.out.is_none() {
        println!(
            "translated   {} entries in {:?}",
            entries.len(),
            started.elapsed()
        );
        return Ok(());
    }

    // Joined forms (not for a --only-hash subset: its pairs are not whole).
    let pipes: Option<Vec<Vec<(u8, u64)>>> = match &args.pipelines {
        Some(path) => {
            let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            Some(parse_pipelines(&data)?)
        }
        None => None,
    };
    let mut joined_notes: Vec<String> = Vec::new();
    let mut by_hand: HashSet<u64> = done.iter().filter(|d| d.by_hand).map(|d| found[d.index].hash).collect();
    // The key of the joined mesh program of a pair that has one.
    let mut joined_keys: HashMap<(u64, u64), u64> = HashMap::new();
    let mut spares: HashMap<u64, EntryOut> = done.iter_mut().filter_map(|d| d.spare.take()).map(|e| (e.hash, e)).collect();
    if !only {
        let by_key: HashMap<(u64, u8), usize> = scan
            .found
            .iter()
            .enumerate()
            .filter_map(|(i, f)| f.stage.map(|s| ((f.hash, pack_stage(s)), i)))
            .collect();
        // (mesh hash, pixel hash, joined mesh key). One pair per (mesh, pixel):
        // several pixel programs can share one joined mesh key (they read the
        // same amounts), and each of them needs its own joined pixel form.
        let mut pairs: Vec<(u64, u64, u64)> = Vec::new();
        let mut seen_pair = HashSet::new();
        let add_pair = |mesh: u64,
                        pixel: u64,
                        pairs: &mut Vec<(u64, u64, u64)>,
                        seen: &mut HashSet<(u64, u64)>| {
            let (Some(&mi), Some(&pi)) = (
                by_key.get(&(mesh, STAGE_MESH)),
                by_key.get(&(pixel, STAGE_PIXEL)),
            ) else {
                return;
            };
            let Ok(digest) = emit::link_key(&scan.found[mi].bytes, &scan.found[pi].bytes) else {
                return;
            };
            if seen.insert((mesh, pixel)) {
                pairs.push((mesh, pixel, mesh ^ digest));
            }
        };
        if let Some(pipes) = &pipes {
            for (m, p) in pairs_of(pipes) {
                add_pair(m, p, &mut pairs, &mut seen_pair);
            }
        } else {
            // The joined keys the renderer knows (`render/joined.rs`): find a
            // pixel program giving each by its link key.
            let pixels: Vec<u64> = scan
                .found
                .iter()
                .filter(|f| f.stage == Some(HwStage::Ps))
                .map(|f| f.hash)
                .collect();
            let meshes: Vec<u64> = scan
                .found
                .iter()
                .filter(|f| f.stage == Some(HwStage::Ms) && joined::forms(f.hash).next().is_some())
                .map(|f| f.hash)
                .collect();
            for mesh in meshes {
                let targets: HashSet<u64> = joined::forms(mesh).collect();
                let mut found_keys = HashSet::new();
                for &pixel in &pixels {
                    let (Some(&mi), Some(&pi)) = (
                        by_key.get(&(mesh, STAGE_MESH)),
                        by_key.get(&(pixel, STAGE_PIXEL)),
                    ) else {
                        break;
                    };
                    if let Ok(digest) = emit::link_key(&scan.found[mi].bytes, &scan.found[pi].bytes)
                    {
                        let key = mesh ^ digest;
                        if targets.contains(&key) {
                            pairs.push((mesh, pixel, key));
                            found_keys.insert(key);
                        }
                    }
                }
                if found_keys.len() < targets.len() {
                    eprintln!(
                        "pack-builder: mesh {mesh:016x}: found {} of {} joined pixel programs",
                        found_keys.len(),
                        targets.len()
                    );
                }
            }
        }
        // One joined form of a pixel program, however many mesh programs pair with it:
        // its code is linked from its own container alone. Likewise one joined
        // mesh form per joined key, however many pixel programs share it.
        let mut joined_pixels: HashSet<(u64, u8)> = HashSet::new();
        let mut joined_meshes: HashSet<u64> = HashSet::new();
        for (mesh, pixel, key) in pairs {
            let (Some(&mi), Some(&pi)) = (
                by_key.get(&(mesh, STAGE_MESH)),
                by_key.get(&(pixel, STAGE_PIXEL)),
            ) else {
                continue;
            };
            let (Some(&(mesh_at, mesh_mark)), Some(&(pixel_at, mut pixel_mark))) = (
                usual.get(&(mesh, STAGE_MESH)),
                usual.get(&(pixel, STAGE_PIXEL)),
            ) else {
                joined_notes.push(format!(
                    "mesh {mesh:016x} with pixel {pixel:016x}: a usual form is missing"
                ));
                continue;
            };
            // Only a pair whose mesh program is oversized has joined forms at all:
            // `link_mesh` answers none for the rest, and their pixel programs keep
            // only their usual forms.
            let linked = emit::link_mesh(
                &scan.found[mi].bytes,
                &entries[mesh_at].code,
                &scan.found[pi].bytes,
                false,
            );
            let made_mesh = match linked {
                Ok(Some(host)) if fingerprint(&hustler_host(host.clone())) == mesh_mark => {
                    if joined_meshes.insert(key) {
                        entries.push(EntryOut {
                            hash: key,
                            stage: STAGE_MESH,
                            form: FORM_JOINED,
                            mark: mesh_mark,
                            bindings: Vec::new(),
                            code: host.dxil,
                        });
                    }
                    true
                }
                Ok(Some(_)) => {
                    joined_notes.push(format!(
                        "mesh {mesh:016x} with pixel {pixel:016x}: the joined mesh binds otherwise"
                    ));
                    false
                }
                Ok(None) => false,
                Err(e) => {
                    joined_notes.push(format!("mesh {mesh:016x} with pixel {pixel:016x}: {e}"));
                    false
                }
            };
            if !made_mesh {
                continue;
            }
            joined_keys.insert((mesh, pixel), key);
            // A joined pixel program is bound as its usual form is, and is made of the translation: so that is the usual form here.
            if let Some(whole) = spares.remove(&pixel) {
                pixel_mark = whole.mark;
                usual.insert((pixel, STAGE_PIXEL), (pixel_at, whole.mark));
                joined_notes.push(format!("pixel {pixel:016x}: the translation is taken, it is drawn with a mesh program that is joined with it"));
                by_hand.remove(&pixel);
                entries[pixel_at] = whole;
            }
            for (quad_form, stage_byte, mark) in [
                (false, STAGE_PIXEL, pixel_mark),
                (
                    true,
                    STAGE_QUAD,
                    quad_fp.get(&pixel).copied().unwrap_or(pixel_mark),
                ),
            ] {
                if quad_form && !quad_fp.contains_key(&pixel) {
                    continue;
                }
                if !joined_pixels.insert((pixel, stage_byte)) {
                    continue;
                }
                match emit::link_pixel(&scan.found[pi].bytes, quad_form, false) {
                    Ok(host) if fingerprint(&hustler_host(host.clone())) == mark => {
                        entries.push(EntryOut {
                            hash: pixel,
                            stage: stage_byte,
                            form: FORM_JOINED,
                            mark,
                            bindings: Vec::new(),
                            code: host.dxil,
                        });
                    }
                    Ok(_) => joined_notes.push(format!(
                        "pixel {pixel:016x} (stage {stage_byte}): the linked form binds otherwise"
                    )),
                    Err(e) => {
                        joined_notes.push(format!("pixel {pixel:016x} (stage {stage_byte}): {e}"))
                    }
                }
            }
        }
    }

    // Mesh programs that wait less: of the pairs the engine draws with, so only where they are known; and for the cards it was measured on.
    if let Some(pipes) = pipes.as_ref().filter(|_| emit::host_nvidia()) {
        let place: HashMap<u64, usize> = found.iter().enumerate().map(|(i, f)| (f.hash, i)).collect();
        let notes = meshes::pack_pairs(
            &mut entries,
            &pairs_of(pipes),
            &joined_keys,
            jobs,
            |hash, stage, usual| packed_one(&found[*place.get(&hash)?], stage, usual, by_hand.contains(&hash)),
            |hash, packed| {
                let f = &found[*place.get(&hash).ok_or("it is not in the game")?];
                let host = as_usual(|| emit::translate(&f.bytes)).map_err(|e| e.to_string())?;
                meshes::written(hash, &host, &packed.code, true)
            },
        );
        notes.iter().for_each(|note| println!("meshes       {note}"));
        let note = meshes::through_memory(&mut entries, &pairs_of(pipes), &joined_keys, jobs, |hash, stage, usual| {
            memory_one(&found[*place.get(&hash).ok_or("it is not in the game")?], stage, usual)
        });
        note.iter().for_each(|note| println!("meshes       {note}"));
    }
    let written = entries.iter().filter(|e| e.form == FORM_WRITTEN).count();
    println!("meshes       {written} written by hand, {} of them with two halves to a word too", entries.iter().filter(|e| e.form == FORM_WRITTEN_PACKED).count());

    let others = entries.iter().filter(|e| e.form == FORM_OTHER).count();
    println!("others       {others} programs both as we wrote them and as they are translated");

    let out_dir = args.out.clone().expect("checked above");
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let readable: HashSet<(u64, u8)> = entries
        .iter()
        .filter(|e| e.form == FORM_USUAL)
        .map(|e| (e.hash, e.stage))
        .collect();
    write_pack(&out_dir.join("render.pack"), &mut entries)?;
    if let (Some(src), Some(pipes)) = (&args.pipelines, &pipes) {
        std::fs::copy(src, out_dir.join("render.pipelines"))
            .map_err(|e| format!("{}: {e}", src.display()))?;
        coverage(pipes, &readable);
    }
    // Ask the renderer's own pack for every usual program, as it will at play.
    let pack_path = out_dir.join("render.pack");
    let pack = Pack::open(&pack_path)?;
    let mut by_stage: BTreeMap<u8, usize> = BTreeMap::new();
    let mut refused = 0usize;
    for e in entries.iter().filter(|e| e.form == FORM_USUAL) {
        let stage = match e.stage {
            STAGE_QUAD => PackStage::Quad,
            STAGE_VERTEX => PackStage::Vertex,
            STAGE_PIXEL => PackStage::Pixel,
            STAGE_COMPUTE => PackStage::Compute,
            _ => PackStage::Mesh,
        };
        match pack.program(e.hash, stage) {
            Ok(_) => *by_stage.entry(e.stage).or_default() += 1,
            Err(_) => refused += 1,
        }
    }
    let joined_held = entries
        .iter()
        .filter(|e| e.form == FORM_JOINED)
        .filter(|e| {
            let stage = match e.stage {
                STAGE_QUAD => PackStage::Quad,
                STAGE_PIXEL => PackStage::Pixel,
                _ => PackStage::Mesh,
            };
            pack.joined(e.hash, stage).is_some()
        })
        .count();
    println!(
        "pack         {} entries ({} usual by stage {:?}, {} refused by the renderer, {} joined held) in {}",
        entries.len(),
        by_stage.values().sum::<usize>(),
        by_stage,
        refused,
        joined_held,
        pack_path.display()
    );
    let named = entries.iter().filter(|e| e.form == FORM_USUAL && Bindings::read(&e.bindings).is_ok_and(|b| b.named)).count();
    println!("views        {named} programs read only what is bound for them");
    // Which of the HDR programs took the player's words (Sandwich 165078c's pack report):
    // every program is translated afresh here, so the join is in or out by what its sites matched.
    let hdr_taken = larp_shader::emit::hdr_join::ALL
        .iter()
        .filter(|&&hash| {
            entries.iter().any(|e| {
                e.hash == hash
                    && e.stage == STAGE_PIXEL
                    && e.form == FORM_USUAL
                    && Bindings::read(&e.bindings).is_ok_and(|b| b.words.iter().any(|w| w.1 == Source::Other(hustler_pc::render::hdr::FIRST)))
            })
        })
        .count();
    println!("HDR settings: {hdr_taken} of {} programs take them", larp_shader::emit::hdr_join::ALL.len());
    for note in joined_notes.iter().take(20) {
        println!("joined       not made: {note}");
    }
    if joined_notes.len() > 20 {
        println!(
            "joined       {} further joined forms not made",
            joined_notes.len() - 20
        );
    }
    if args.pipelines.is_none() {
        println!(
            "pipelines    none written: the listing is recorded engine pipeline creations, not derivable \
             from the game (see module doc); the renderer learns its own list on this PC"
        );
    }
    println!("done         in {:?}", started.elapsed());
    Ok(())
}

fn main() {
    if let Err(why) = run() {
        eprintln!("pack-builder: {why}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_host(stage: HwStage) -> HostShader {
        HostShader {
            stage,
            dxil: Vec::new(),
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: Vec::new(),
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0; 2],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
            promoted_cbvs: Vec::new(),
            promoted_srvs: Vec::new(),
            promoted_table_srvs: Vec::new(),
            promoted_bundle: 0,
            promoted_samplers: Vec::new(),
            promoted_table_uavs: Vec::new(),
            raw_uav_shift_base: 0,
            packed_shifts: false,
            direct_tables: false,
        }
    }

    #[test]
    fn an_empty_interfaces_bindings_read_back() {
        let host = empty_host(HwStage::Cs);
        let read = Bindings::read(&encode_bindings(&host, false, false)).unwrap();
        assert_eq!(read.stage, PackStage::Compute);
        assert_eq!(read.word_count(), 0);
        assert!(!read.named);
        assert!(Bindings::read(&encode_bindings(&host, true, false)).unwrap().named);
        assert!(!read.only_reads && Bindings::read(&encode_bindings(&host, false, true)).unwrap().only_reads);
    }

    #[test]
    fn a_program_that_calls_no_function_that_writes_only_reads() {
        // Names as LLVM's bitstream has them, behind some bits of something else.
        let code = |names: &[&str], before: usize| {
            const LETTERS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._";
            let mut bits = vec![true; before];
            for c in names.concat().chars() {
                let six = LETTERS.find(c).unwrap();
                bits.extend((0..6).map(|bit| six >> bit & 1 == 1));
            }
            bits.chunks(8).map(|b| b.iter().enumerate().fold(0, |all, (at, on)| all | u8::from(*on) << at)).collect::<Vec<u8>>()
        };
        let (heap, load) = ("dx.op.createHandleFromHeap", "dx.op.rawBufferLoad.f32");
        for before in 0..16 {
            assert!(only_reads(&code(&[heap, load], before)));
            for writer in ["dx.op.rawBufferStore.f32", "dx.op.bufferStore.i32", "dx.op.textureStore.f32", "dx.op.atomicBinOp.i32", "dx.op.atomicCompareExchange.i32"] {
                assert!(!only_reads(&code(&[heap, load, writer], before)), "{writer}");
            }
            // Without the first name nothing is known.
            assert!(!only_reads(&code(&[load], before)));
        }
    }

    #[test]
    fn a_ray_structure_word_becomes_a_structure_row() {
        let mut host = empty_host(HwStage::Cs);
        // One structure at t248, entry 3 of table 1, its places read through u248.
        host.user_data.push(larp_shader::emit::UserData {
            index: 4,
            slot: 1,
            root: RootType::Other(USER_RTAS),
            dword: 24,
        });
        host.root_srvs = vec![248, 252];
        host.root_uavs = vec![248];
        let host = hustler_host(host);
        assert!(
            host.user_data.is_empty(),
            "the word the shader does not read is gone"
        );
        assert_eq!(host.promoted_srvs, [(248, 1, 3, 1)]);
        assert!(
            host.root_uavs.contains(&254),
            "the pool stands with the places"
        );
        let read = Bindings::read(&encode_bindings(&host, false, false)).unwrap();
        assert_eq!(read.structures.len(), 1);
        assert!(read.structures[0].places && read.structures[0].entry == 3);
        assert!(
            read.root_uavs.is_empty() && read.system,
            "taken out of the root views, the system ones stay marked"
        );
    }

    #[test]
    fn the_pack_hash_is_the_first_eight_bytes_of_blake3_big_endian() {
        let digest = *blake3::hash(b"abc").as_bytes();
        assert_eq!(
            pack_hash(b"abc"),
            u64::from_be_bytes(digest[..8].try_into().unwrap())
        );
    }

    #[test]
    fn a_pipeline_list_reads_its_programs() {
        let mut data = b"VICPSOS1".to_vec();
        let mut record = vec![2, 0];
        record.extend(0x1234u64.to_le_bytes());
        record.push(1);
        record.extend(0x99u64.to_le_bytes());
        record.push(1);
        data.extend((record.len() as u32).to_le_bytes());
        data.extend(&record);
        let pipes = parse_pipelines(&data).unwrap();
        assert_eq!(pipes, [vec![(0, 0x1234), (1, 0x99)]]);
        assert!(parse_pipelines(b"nope").is_err());
    }

    #[test]
    fn a_written_pack_is_found_by_the_renderer() {
        let mut host = empty_host(HwStage::Ps);
        host.dxil = b"DXBCfake".to_vec();
        let entry = finished(7, STAGE_PIXEL, host, false, None, false).unwrap();
        let dir = std::env::temp_dir().join(format!("pack-builder-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("render.pack");
        write_pack(&path, &mut vec![entry]).unwrap();
        let pack = Pack::open(&path).unwrap();
        let found = pack.find(7, PackStage::Pixel).unwrap();
        assert_eq!(&found.code[..], b"DXBCfake");
        assert!(pack.program(8, PackStage::Pixel).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_sun_tiles_are_lean_and_only_on_nvidia() {
        for hash in ["2f03a2df10503cef", "9991e29feaa26e3e"] {
            assert!(lean(hash, true) && !lean(hash, false), "{hash}");
        }
        assert!(!lean("191ecaed66eea3b1", true) && !lean("", true));
        assert!(one_of("b1eb5db361c10621", &ATLAS_FILTERS) && one_of("c07823591d4c66c0", &ATLAS_FILTERS));
    }
}
