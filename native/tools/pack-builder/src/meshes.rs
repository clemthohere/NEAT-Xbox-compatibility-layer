//! Mesh programs that wait less: pairs that hand their 16-bit values on two to a word, and programs written by hand in a translation's terms.
//!
//! NVIDIA's cards keep room for all a mesh program declares, for each of its 128 vertices, from the start of a group until its triangles are set
//! up (`render/meshtrim.rs`). The console hands a value of 16 bits on as one half of a word; the usual translation makes a whole number of it, and
//! every column costs groups that could run at the same time. So a pair can stand in the pack a second time with two halves to a word
//! ([`super::FORM_PACKED`], `emit::translate_packed`). That is worth its place on the disk only for pairs the engine draws with and that hold few
//! groups: the pairs come from the list of pipelines, and only those are made with which the card then holds more.
//!
//! The programs of `shaders/replace/meshes` stand in the *usual* translation's own bindings, views in the root signature and all, and hand on the
//! same values. So nothing but the code differs. The translation stays in the pack, and the renderer has a switch for the two.
//!
//! Both are after Tequila (github.com/recompdev/tequila, `crates/larp-pack`, GPL-3.0).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use hustler_pc::render::{meshtrim, through, values};
use larp_gpu::shader_replace;
use larp_shader::emit::HostShader;
use larp_shader::{Container, FourCC};

use super::{EntryOut, FORM_JOINED, FORM_MEMORY, FORM_PACKED, FORM_USUAL, FORM_WRITTEN, FORM_WRITTEN_PACKED, STAGE_MESH, STAGE_PIXEL, STAGE_QUAD};

/// The folder in `shaders/replace` with the mesh programs written by hand, and the one their compiled versions with two halves to a word go into, as
/// do those of `shaders/replace` itself that can be compiled so (they ask for [`ASKS`]).
pub const FOLDER: &str = "meshes";
pub const PACKED_FOLDER: &str = "packed";
pub const ASKS: &str = "PACKED_HALVES";

/// The programs written by hand, each with the [`digest`] of the bindings it was written for: with others its registers would be other views.
const WRITTEN: [(u64, &str); 5] = [
    (0x0a2e_a81c_a59d_6510, "958fc4369a5a0964"),
    (0x29f7_805f_fefc_2e63, "958fc4369a5a0964"),
    (0xa6a6_702e_5c2a_8ba9, "a52c19ab2e1b7600"),
    (0xdf4b_2c77_98c1_4c90, "1deaca9ed1c0ef15"),
    (0xfd08_d25a_8c75_5b78, "958fc4369a5a0964"),
];

/// A digest of what a translation binds.
fn digest(host: &HostShader) -> String {
    let all = super::encode_bindings(&super::hustler_host(host.clone()), false, false);
    all[all.len() - 32..].iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The compiled version of program `hash` in the folder `of` beside the other replacements.
fn compiled(of: &str, hash: u64, stage: &str) -> Option<PathBuf> {
    let file = shader_replace::place()?.join(of).join(format!("{hash:016x}.{stage}.dxil"));
    file.is_file().then_some(file)
}

/// The mesh program written by hand for the place of translation `host`, whose code is `usual`; the version with two halves to a word if `packed`.
/// None where there is none, an error where the one there is does not fit.
pub fn written(hash: u64, host: &HostShader, usual: &[u8], packed: bool) -> Result<Option<Vec<u8>>, String> {
    let Some(&(_, binds)) = WRITTEN.iter().find(|w| w.0 == hash) else { return Ok(None) };
    let folder = if packed { PathBuf::from(FOLDER).join(PACKED_FOLDER) } else { FOLDER.into() };
    let Some(file) = compiled(&folder.to_string_lossy(), hash, "mesh") else { return Ok(None) };
    let there = digest(host);
    if there != binds {
        return Err(format!("it was written for bindings {binds}, and the translation has {there}"));
    }
    let code = shader_replace::code_for(&file, host)?;
    same_interface(&code, usual)?;
    Ok(Some(code))
}

/// An error that says what `own` hands on otherwise than `title`.
fn same_interface(own: &[u8], title: &[u8]) -> Result<(), String> {
    let (own, title) = (interface(own)?, interface(title)?);
    match own.iter().zip(&title).find(|(own, title)| own != title) {
        Some((own, title)) => Err(format!("it hands on {own}, the translation {title}")),
        None if own.len() != title.len() => Err(format!("it hands on {} values, the translation {}", own.len() - 1, title.len() - 1)),
        None => Ok(()),
    }
}

/// What mesh program `code` hands on, and to how many vertices and primitives of which kind (first): as D3D12 has to find it for another to stand in
/// its place, a line for each value. (In whatever row: behind a mesh program a value is found by its name.)
fn interface(code: &[u8]) -> Result<Vec<String>, String> {
    let c = Container::parse(code).map_err(|e| e.to_string())?;
    let psv = c.part(FourCC::PSV0).ok_or("the code does not say what it hands on")?.data;
    let short = "the code's list of what it hands on is cut short";
    let byte = |at: usize| psv.get(at).copied().ok_or(short);
    let word = |at: usize| psv.get(at..).and_then(|b| b.first_chunk()).map(|b| u32::from_le_bytes(*b)).ok_or(short);
    let maxima = word(4 + 12)?;
    let mut out = vec![format!("{} vertices and {} primitives of kind {}", maxima & 0xffff, maxima >> 16, byte(4 + 27)?)];
    let [first, count] = [byte(4 + 28)?, byte(4 + 29)?.checked_add(byte(4 + 30)?).ok_or(short)?].map(usize::from);
    // Behind the resources: the names, the numbers behind them, and the values.
    let mut at = 4 + word(0)? as usize;
    let resources = word(at)? as usize;
    at += if resources == 0 { 4 } else { 8 + resources * word(at + 4)? as usize };
    let names = at + 4;
    at = names + word(at)? as usize;
    let numbers = at + 4;
    at = numbers + 4 * word(at)? as usize;
    let size = if count == 0 { 0 } else { word(at)? as usize };
    for value in (first..first + count).map(|i| at + 4 + i * size) {
        let name = psv.get(names + word(value)? as usize..).and_then(|s| s.split(|&b| b == 0).next()).ok_or(short)?;
        let (name, number) = (String::from_utf8_lossy(name).to_ascii_lowercase(), word(numbers + 4 * word(value + 4)? as usize)?);
        let [rows, _, columns, system, kind, weighed] = *psv.get(value + 8..).and_then(|b| b.first_chunk()).ok_or(short)?;
        let name = if system == 0 { name } else { format!("system value {system}, number ") };
        out.push(format!("{name}{number} ({rows} x {} of type {kind}, weighed as {weighed})", columns & 15));
    }
    Ok(out)
}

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
    written_packed: impl Fn(u64, &EntryOut) -> Result<Option<Vec<u8>>, String>,
) -> Vec<String> {
    let at = places(entries);
    let Tight { whole, trimmed, pairs: tight } = tight(entries, &at, pairs, joined);
    let wanted = tight.iter().flat_map(|&(mesh, pixel, _)| [(mesh, STAGE_MESH), (pixel, STAGE_PIXEL), (pixel, STAGE_QUAD)]);
    let mut made = made(entries, &at, wanted, jobs, |hash, stage, usual| make(hash, stage, usual).ok_or(())).0;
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
    // A mesh program written by hand has to be there in both forms, or the translation would run in its place without a word.
    let (mut more, mut gone, mut notes) = (Vec::new(), HashSet::new(), Vec::new());
    for &(hash, stage) in &keep {
        let Some(code) = made.remove(&(hash, stage)) else { continue };
        let usual = &entries[at[&(hash, stage, FORM_USUAL)]];
        let form = |form: u8, code: Vec<u8>| EntryOut { hash, stage, form, mark: usual.mark, bindings: Vec::new(), code };
        let new = form(FORM_PACKED, code);
        if at.contains_key(&(hash, stage, FORM_WRITTEN)) {
            let why = match written_packed(hash, &new) {
                Ok(Some(code)) => {
                    more.push(form(FORM_WRITTEN_PACKED, code));
                    None
                }
                Ok(None) => Some("there is none with two halves to a word".to_owned()),
                Err(why) => Some(why),
            };
            if let Some(why) = why {
                notes.push(format!("{hash:016x}: the hand-written mesh program is not taken: {why}"));
                gone.insert(hash);
            }
        }
        more.push(new);
    }
    let bytes: usize = more.iter().map(|e| e.code.len()).sum();
    notes.insert(
        0,
        format!(
            "{whole} pairs in the list: {trimmed} leave out what nothing reads, {} still hold fewer than {} groups; {packed} of those hold more with two halves to a word \
             ({} programs, {:.1} MiB)",
            tight.len(),
            meshtrim::ENOUGH,
            more.len(),
            bytes as f64 / f64::from(1 << 20)
        ),
    );
    entries.retain(|e| !(e.form == FORM_WRITTEN && gone.contains(&e.hash)));
    entries.append(&mut more);
    notes
}

/// Where each program of the pack stands among `entries`.
fn places(entries: &[EntryOut]) -> HashMap<Key, usize> {
    entries.iter().enumerate().map(|(i, e)| ((e.hash, e.stage, e.form), i)).collect()
}

/// The pairs of which the card holds few groups.
struct Tight {
    /// How many pairs there are, and how many of them leave out what is not read.
    whole: usize,
    trimmed: usize,
    /// Mesh program, pixel program, and how many groups.
    pairs: Vec<(u64, u64, u32)>,
}

fn tight(entries: &[EntryOut], at: &HashMap<Key, usize>, pairs: &BTreeSet<(u64, u64)>, joined: &HashMap<(u64, u64), u64>) -> Tight {
    let code = |key: Key| at.get(&key).map(|&i| &entries[i].code[..]);
    // The two programs as the renderer puts them together without this.
    let both = |mesh: u64, pixel: u64| match joined.get(&(mesh, pixel)) {
        Some(&key) => Some((code((key, STAGE_MESH, FORM_JOINED))?, code((pixel, STAGE_PIXEL, FORM_JOINED))?)),
        None => Some((code((mesh, STAGE_MESH, FORM_USUAL))?, code((pixel, STAGE_PIXEL, FORM_USUAL))?)),
    };
    let mut out = Tight { whole: 0, trimmed: 0, pairs: Vec::new() };
    for &(mesh, pixel) in pairs {
        let Some((m, p)) = both(mesh, pixel) else { continue };
        out.whole += 1;
        out.trimmed += usize::from(meshtrim::leaves_out(m, p));
        if let Some(room) = meshtrim::room(m, p).filter(|&room| room < meshtrim::ENOUGH) {
            out.pairs.push((mesh, pixel, room));
        }
    }
    out
}

/// What `make` makes of these programs that are in the pack, and for which it does not, with its reason. (One that panics is in neither.)
fn made<Why: Send>(
    entries: &[EntryOut],
    at: &HashMap<Key, usize>,
    wanted: impl Iterator<Item = (u64, u8)>,
    jobs: usize,
    make: impl Fn(u64, u8, &EntryOut) -> Result<Vec<u8>, Why> + Sync,
) -> (HashMap<(u64, u8), Vec<u8>>, HashMap<(u64, u8), Why>) {
    let wanted: BTreeSet<(u64, u8)> = wanted.filter(|&(hash, stage)| at.contains_key(&(hash, stage, FORM_USUAL))).collect();
    let wanted: Vec<_> = wanted.into_iter().collect();
    let (next, made) = (AtomicUsize::new(0), Mutex::new((HashMap::new(), HashMap::new())));
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(wanted.len()) {
            scope.spawn(|| {
                while let Some(&(hash, stage)) = wanted.get(next.fetch_add(1, Relaxed)) {
                    let usual = &entries[at[&(hash, stage, FORM_USUAL)]];
                    let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make(hash, stage, usual)));
                    let mut made = made.lock().unwrap_or_else(|e| e.into_inner());
                    match code {
                        Ok(Ok(code)) => drop(made.0.insert((hash, stage), code)),
                        Ok(Err(why)) => drop(made.1.insert((hash, stage), why)),
                        Err(_) => {}
                    }
                }
            });
        }
    });
    made.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// The pairs of which the card holds few groups once more, as programs whose values go from one to the other through the card's memory
/// (`render/through.rs`), put behind `entries`. `make` translates a program so, bound as the usual form of that stage but for that memory, or says why
/// that cannot be. What was done, for the log.
pub fn through_memory(
    entries: &mut Vec<EntryOut>,
    pairs: &BTreeSet<(u64, u64)>,
    joined: &HashMap<(u64, u64), u64>,
    jobs: usize,
    make: impl Fn(u64, u8, &EntryOut) -> Result<Vec<u8>, String> + Sync,
) -> Vec<String> {
    let at = places(entries);
    let Tight { pairs: tight, .. } = tight(entries, &at, pairs, joined);
    // (The mesh programs first: where there is none, its pixel programs are not needed.)
    let (mut made_all, mut whys) = made(entries, &at, tight.iter().map(|pair| (pair.0, STAGE_MESH)), jobs, &make);
    let behind = tight.iter().filter(|pair| made_all.contains_key(&(pair.0, STAGE_MESH))).flat_map(|pair| [(pair.1, STAGE_PIXEL), (pair.1, STAGE_QUAD)]);
    let (pixels, more_whys) = made(entries, &at, behind.collect::<Vec<_>>().into_iter(), jobs, &make);
    made_all.extend(pixels);
    whys.extend(more_whys);
    let mut keep: BTreeSet<(u64, u8)> = BTreeSet::new();
    // What stands in the way: for how many pairs, and one of them.
    let mut without: HashMap<String, (usize, u64, u64)> = HashMap::new();
    let mut done = 0;
    for &(mesh, pixel, _) in &tight {
        let form = |hash: u64, stage: u8| match made_all.get(&(hash, stage)) {
            Some(code) => Ok(code),
            None => Err(whys.get(&(hash, stage)).map_or("the translation broke down", |why| why)),
        };
        let both = || {
            let m = form(mesh, STAGE_MESH).map_err(|why| format!("the mesh program: {why}"))?;
            let p = form(pixel, STAGE_PIXEL).map_err(|why| format!("the pixel program: {why}"))?;
            // (As above, a pixel program needs both of its forms so.)
            if at.contains_key(&(pixel, STAGE_QUAD, FORM_USUAL)) {
                form(pixel, STAGE_QUAD).map_err(|why| format!("the pixel program with a mask: {why}"))?;
            }
            if through::fits(m, p) { Ok(()) } else { Err("the two do not fit".to_owned()) }
        };
        match both() {
            Ok(()) => {
                done += 1;
                keep.extend([(mesh, STAGE_MESH), (pixel, STAGE_PIXEL), (pixel, STAGE_QUAD)]);
            }
            // (Without its numbers, which tell one program from the next.)
            Err(why) => without.entry(why.replace(|c: char| c.is_ascii_digit(), "#")).or_insert((0, mesh, pixel)).0 += 1,
        }
    }
    let mut more = Vec::new();
    for &(hash, stage) in &keep {
        let Some(code) = made_all.remove(&(hash, stage)) else { continue };
        let mark = entries[at[&(hash, stage, FORM_USUAL)]].mark;
        more.push(EntryOut { hash, stage, form: FORM_MEMORY, mark, bindings: Vec::new(), code });
    }
    let bytes: usize = more.iter().map(|e| e.code.len()).sum();
    let mut notes = vec![format!(
        "{done} of the {} pairs with fewer than {} groups can hand their values on through the card's memory ({} programs, {:.1} MiB)",
        tight.len(),
        meshtrim::ENOUGH,
        more.len(),
        bytes as f64 / f64::from(1 << 20),
    )];
    let mut without: Vec<_> = without.into_iter().collect();
    without.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
    notes.extend(without.iter().map(|(why, (count, mesh, pixel))| format!("not {count} of them: {why} (mesh {mesh:016x}, pixel {pixel:016x})")));
    entries.append(&mut more);
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_program_written_by_hand_has_its_source() {
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace").join(FOLDER);
        let mut there: Vec<u64> = std::fs::read_dir(&folder)
            .unwrap()
            .flatten()
            .filter_map(|e| u64::from_str_radix(e.file_name().to_str()?.strip_suffix(".mesh.hlsl")?, 16).ok())
            .collect();
        there.sort_unstable();
        assert_eq!(there, WRITTEN.map(|w| w.0));
        assert!(WRITTEN.iter().all(|w| w.1.len() == 16));
    }
}
