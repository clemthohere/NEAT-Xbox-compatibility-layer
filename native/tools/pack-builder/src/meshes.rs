//! Mesh programs that wait less: pairs that hand their 16-bit values on two to a word.
//!
//! NVIDIA's cards keep room for all a mesh program declares, for each of its 128 vertices, from the start of a group until its triangles are set
//! up (`render/meshtrim.rs`). The console hands a value of 16 bits on as one half of a word; the usual translation makes a whole number of it, and
//! every column costs groups that could run at the same time. So a pair can stand in the pack a second time with two halves to a word
//! ([`super::FORM_PACKED`], `emit::translate_packed`). That is worth its place on the disk only for pairs the engine draws with and that hold few
//! groups: the pairs come from the list of pipelines, and only those are made with which the card then holds more.
//!
//! After Tequila (github.com/recompdev/tequila, `crates/larp-pack`, GPL-3.0).

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use hustler_pc::render::{meshtrim, values};

use super::{EntryOut, FORM_JOINED, FORM_PACKED, FORM_USUAL, STAGE_MESH, STAGE_PIXEL, STAGE_QUAD};

/// The folder the versions with two halves to a word go into of what is written by hand and can be compiled so (it asks for [`ASKS`]).
pub const PACKED_FOLDER: &str = "packed";
pub const ASKS: &str = "PACKED_HALVES";

/// A program of the pack by its hash and stage, with the form its code is in.
type Key = (u64, u8, u8);

/// The pairs of `pairs` (mesh, pixel) of which the card holds more groups with two halves to a word, made and put behind `entries`.
///
/// `joined` is the key of the joined form of the mesh program for each pair that has one. `make` translates (or takes, for a pixel program
/// written by hand) a program so, bound as the usual form of that stage, and says None where that cannot be. What was done, for the log.
pub fn pack_pairs(
    entries: &mut Vec<EntryOut>,
    pairs: &BTreeSet<(u64, u64)>,
    joined: &HashMap<(u64, u64), u64>,
    jobs: usize,
    make: impl Fn(u64, u8, &EntryOut) -> Option<Vec<u8>> + Sync,
) -> String {
    let at: HashMap<Key, usize> = entries.iter().enumerate().map(|(i, e)| ((e.hash, e.stage, e.form), i)).collect();
    let code = |key: Key| at.get(&key).map(|&i| &entries[i].code[..]);
    // The two programs as the renderer puts them together without this.
    let both = |mesh: u64, pixel: u64| match joined.get(&(mesh, pixel)) {
        Some(&key) => Some((code((key, STAGE_MESH, FORM_JOINED))?, code((pixel, STAGE_PIXEL, FORM_JOINED))?)),
        None => Some((code((mesh, STAGE_MESH, FORM_USUAL))?, code((pixel, STAGE_PIXEL, FORM_USUAL))?)),
    };
    let (mut whole, mut trimmed) = (0, 0);
    let mut tight = Vec::new();
    for &(mesh, pixel) in pairs {
        let Some((m, p)) = both(mesh, pixel) else { continue };
        whole += 1;
        trimmed += usize::from(meshtrim::leaves_out(m, p));
        if let Some(room) = meshtrim::room(m, p).filter(|&room| room < meshtrim::ENOUGH) {
            tight.push((mesh, pixel, room));
        }
    }
    let wanted: BTreeSet<(u64, u8)> =
        tight.iter().flat_map(|&(mesh, pixel, _)| [(mesh, STAGE_MESH), (pixel, STAGE_PIXEL), (pixel, STAGE_QUAD)]).filter(|&(hash, stage)| at.contains_key(&(hash, stage, FORM_USUAL))).collect();
    let wanted: Vec<_> = wanted.into_iter().collect();
    let (next, made) = (AtomicUsize::new(0), Mutex::new(HashMap::new()));
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(wanted.len()) {
            scope.spawn(|| {
                while let Some(&(hash, stage)) = wanted.get(next.fetch_add(1, Relaxed)) {
                    let usual = &entries[at[&(hash, stage, FORM_USUAL)]];
                    let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make(hash, stage, usual))).ok().flatten();
                    if let Some(code) = code {
                        made.lock().unwrap_or_else(|e| e.into_inner()).insert((hash, stage), code);
                    }
                }
            });
        }
    });
    let mut made = made.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut keep: BTreeSet<(u64, u8)> = BTreeSet::new();
    let mut packed = 0;
    for &(mesh, pixel, room) in &tight {
        let (Some(m), Some(p)) = (made.get(&(mesh, STAGE_MESH)), made.get(&(pixel, STAGE_PIXEL))) else { continue };
        // (A pixel program needs both of its forms so, or a pair would change with the mask.)
        let quad = made.contains_key(&(pixel, STAGE_QUAD)) || !at.contains_key(&(pixel, STAGE_QUAD, FORM_USUAL));
        let fits = || Some(values::misfit(&values::handed_on(m).ok()?, &values::taken(p).ok()?, true).is_none());
        if quad && fits() == Some(true) && meshtrim::room(m, p) > Some(room) {
            packed += 1;
            keep.extend([(mesh, STAGE_MESH), (pixel, STAGE_PIXEL), (pixel, STAGE_QUAD)]);
        }
    }
    let mut more = Vec::new();
    for &(hash, stage) in &keep {
        let Some(code) = made.remove(&(hash, stage)) else { continue };
        more.push(EntryOut { hash, stage, form: FORM_PACKED, mark: entries[at[&(hash, stage, FORM_USUAL)]].mark, bindings: Vec::new(), code });
    }
    let bytes: usize = more.iter().map(|e| e.code.len()).sum();
    let note = format!(
        "{whole} pairs in the list: {trimmed} leave out what nothing reads, {} still hold fewer than {} groups; {packed} of those hold more with two halves to a word \
         ({} programs, {:.1} MiB)",
        tight.len(),
        meshtrim::ENOUGH,
        more.len(),
        bytes as f64 / f64::from(1 << 20)
    );
    entries.append(&mut more);
    note
}
