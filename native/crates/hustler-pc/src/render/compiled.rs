//! What the card's compiler made of pipelines, on disk (`docs/PC_RENDER.md`, "Pipelines before play").
//!
//! The compiler takes a fifth of a second for programs it has not seen, for some several seconds; given what came of them the last time it
//! takes some thousandths. The driver keeps such things of its own accord, but no more of them than it likes and no longer. The game has
//! more than 80,000 pipelines, so they are kept here: [`CODE`] has what was made ("blobs"), one behind the other; [`LIST`] has an entry for
//! each, with its name, its place and sums over both. Both files begin with the same [`HEAD`] bytes, which name the card, its driver and
//! the build of Direct3D: nothing of another one's is of use, and with another they begin anew.
//!
//! Both are written at their ends only, a blob before its entry. So what a run leaves that is killed is whole up to some entry, and what
//! stands behind that one is cut off when the files are opened next. Of two entries with a name the later counts.
//!
//! With another pack nearly all names are others, and what was made of the last one's programs, some 3 GB, is of no use to anybody. Once everything
//! that is wanted is there, the rest gives its room back ([`Compiled::only_asked`]).
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::hash::Hasher;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory4};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::core::{Interface, w};
use windows_sys::Win32::System::IO::DeviceIoControl;

use super::fast::Sum;
use crate::system::{Patience, roomy};

const CODE: &str = "pipelines.bin";
pub(super) const LIST: &str = "pipelines.list";
const TAG: &[u8; 8] = b"HPCPIPE1";
/// The bytes in front, in both files.
pub(super) const HEAD: usize = 64;
/// An entry: the blob's name (16), its place in the file and its length (8 each), its sum, and the sum of all that (8 each).
const ENTRY: usize = 48;
/// Blobs that wait to be written, at the most. Whoever has one more waits.
const WAITING: usize = 256;
/// Others may read the files, not write them.
const SHARE_READ: u32 = 1;

pub(super) type Name = u128;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    at: u64,
    len: u64,
    sum: u64,
}

/// See the module.
pub(crate) struct Compiled {
    code: Arc<File>,
    known: Arc<Mutex<HashMap<Name, Place>>>,
    /// Names of blobs that wait to be written.
    coming: Arc<Mutex<HashSet<Name>>>,
    /// (Gone first when this goes: then the writer writes what waits and ends.)
    to_write: Option<SyncSender<(Name, Vec<u8>)>>,
    writer: Option<JoinHandle<()>>,
    counts: Arc<Counts>,
    /// What somebody asked for ([`Self::ask`]), and for how many bytes of the rest it is worth going through the files at the end (0: never).
    asked: Arc<Mutex<HashSet<Name>>>,
    worth: Arc<AtomicU64>,
}

#[derive(Default)]
struct Counts {
    found: AtomicU64,
    refused: AtomicU64,
    damaged: AtomicU64,
    written: AtomicU64,
    bytes: AtomicU64,
    not_written: AtomicU64,
}

/// Which build of Direct3D this process runs with: when it was built and how large it is. (Windows has one, a program may bring a newer one
/// along, and neither takes what the other wrote.) Zero before there is a device.
fn runtime() -> [u8; 8] {
    // SAFETY: a loaded module begins with its headers, and this one stays loaded for as long as there is a device.
    unsafe {
        let Ok(core) = GetModuleHandleW(w!("D3D12Core.dll")) else { return [0; 8] };
        let at = |offset: usize| core.0.cast::<u8>().add(offset).cast::<u32>().read_unaligned();
        let head = at(0x3c) as usize;
        let mut of = [0; 8];
        of[..4].copy_from_slice(&at(head + 8).to_le_bytes());
        of[4..].copy_from_slice(&at(head + 0x50).to_le_bytes());
        of
    }
}

/// The bytes both files begin with, for the card a device is of, the driver it has now and the Direct3D that made it.
pub(super) fn card(device: &ID3D12Device) -> Result<[u8; HEAD], String> {
    // SAFETY: plain queries.
    let (of, driver) = unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1().map_err(|e| format!("the list of cards: {e}"))?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(device.GetAdapterLuid()).map_err(|e| format!("the device's card: {e}"))?;
        (adapter.GetDesc1().map_err(|e| format!("the card's description: {e}"))?, adapter.CheckInterfaceSupport(&IDXGIDevice::IID).unwrap_or(0))
    };
    let mut head = [0; HEAD];
    head[..8].copy_from_slice(TAG);
    for (i, word) in [of.VendorId, of.DeviceId, of.SubSysId, of.Revision].into_iter().enumerate() {
        head[8 + 4 * i..][..4].copy_from_slice(&word.to_le_bytes());
    }
    head[24..32].copy_from_slice(&driver.to_le_bytes());
    head[32..40].copy_from_slice(&runtime());
    Ok(head)
}

fn sum(bytes: &[u8]) -> u64 {
    let mut s = Sum::default();
    s.write(bytes);
    s.write_usize(bytes.len());
    s.finish()
}

/// A name for some bytes: FNV-1a in 128 bits. More can be added to one that is there.
pub(super) fn name(from: Name, bytes: &[u8]) -> Name {
    bytes.iter().fold(from, |n, &b| (n ^ Name::from(b)).wrapping_mul(0x0100_0000_0000_0000_0000_013b))
}

/// Where names begin.
pub(super) const NAMELESS: Name = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;

fn entry(name: Name, p: Place) -> [u8; ENTRY] {
    let mut e = [0; ENTRY];
    e[..16].copy_from_slice(&name.to_le_bytes());
    for (i, n) in [p.at, p.len, p.sum].into_iter().enumerate() {
        e[16 + 8 * i..][..8].copy_from_slice(&n.to_le_bytes());
    }
    let all = sum(&e[..40]);
    e[40..].copy_from_slice(&all.to_le_bytes());
    e
}

fn read_entry(e: &[u8; ENTRY]) -> Option<(Name, Place)> {
    let word = |at: usize| u64::from_le_bytes(e[at..at + 8].try_into().expect("eight bytes"));
    let name = Name::from_le_bytes(e[..16].try_into().expect("sixteen bytes"));
    (word(40) == sum(&e[..40])).then(|| (name, Place { at: word(16), len: word(24), sum: word(32) }))
}

fn write_all(file: &File, mut bytes: &[u8], mut at: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let n = file.seek_write(bytes, at)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        (bytes, at) = (&bytes[n..], at + n as u64);
    }
    Ok(())
}

fn read_all(file: &File, bytes: &mut [u8], mut at: u64) -> std::io::Result<()> {
    let mut done = 0;
    while done < bytes.len() {
        let n = file.seek_read(&mut bytes[done..], at)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        (done, at) = (done + n, at + n as u64);
    }
    Ok(())
}

/// Has Windows do something with a file of ours, by a word for it and what that wants to know.
fn control(file: &File, what: u32, with: &[u64]) -> std::io::Result<()> {
    let mut took = 0;
    // SAFETY: an open file, an array that lives for the call, and no answer but how long that is: none.
    let done = unsafe {
        DeviceIoControl(file.as_raw_handle(), what, with.as_ptr().cast(), size_of_val(with) as u32, std::ptr::null_mut(), 0, &mut took, std::ptr::null_mut())
    };
    if done == 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

/// Gives back the room of every blob that is not `asked` for, if that is `worth` it: how many there were, and their bytes.
///
/// The disk writes next to nothing for it: a file may have holes, and only the list is made anew. First the holes, then the list: whoever is killed in
/// between has entries of blobs that are none, which nobody asks for.
fn sweep(code: &File, list: &File, known: &HashMap<Name, Place>, asked: &HashSet<Name>, worth: u64) -> std::io::Result<(usize, u64)> {
    /// `FSCTL_SET_SPARSE` and `FSCTL_SET_ZERO_DATA`.
    const HOLES: u32 = 0x0009_00c4;
    const HOLE: u32 = 0x0009_80c8;
    /// Windows gives back whole pieces of this size, and writes noughts into what is less.
    const PIECE: u64 = 64 << 10;
    let gone = known.iter().filter(|(name, _)| !asked.contains(name)).map(|(_, p)| p.len);
    let (count, bytes) = (gone.clone().count(), gone.sum());
    if bytes < worth {
        return Ok((0, 0));
    }
    let mut stay: Vec<(Name, Place)> = known.iter().filter(|(name, _)| asked.contains(name)).map(|(name, p)| (*name, *p)).collect();
    stay.sort_unstable_by_key(|(_, p)| p.at);
    control(code, HOLES, &[])?;
    let mut from = HEAD as u64;
    // (Behind the last one that stays the file is cut off when it is opened next.)
    for (_, p) in &stay {
        let hole = [from.next_multiple_of(PIECE), p.at / PIECE * PIECE];
        if hole[0] < hole[1] {
            control(code, HOLE, &hole)?;
        }
        from = p.at + p.len;
    }
    // (In the order they were written in: so none goes to a place whose entry is not in a new one yet.)
    let entries: Vec<u8> = stay.iter().flat_map(|(name, p)| entry(*name, *p)).collect();
    write_all(list, &entries, HEAD as u64)?;
    list.set_len((HEAD + entries.len()) as u64)?;
    Ok((count, bytes))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Compiled {
    /// The files of a folder, for the card and driver `head` names ([`card`]). An error: somebody else writes them, or they cannot be.
    pub(crate) fn open(folder: &Path, head: [u8; HEAD]) -> Result<Compiled, String> {
        std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let patience = Patience::of(Duration::from_secs(2));
        let file = |name: &str| {
            let path = folder.join(name);
            let open = || OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(SHARE_READ).open(&path);
            patience.with(open).map_err(|e| format!("{}: {e}", path.display()))
        };
        let (code, list) = (file(CODE)?, file(LIST)?);
        let of = |e: std::io::Error| format!("the kept pipelines in {}: {e}", folder.display());
        let heads = [&code, &list].map(|f| {
            let mut have = [0; HEAD];
            read_all(f, &mut have, 0).is_ok() && have == head
        });
        if heads != [true; 2] {
            for f in [&code, &list] {
                f.set_len(0).and_then(|()| write_all(f, &head, 0)).map_err(of)?;
            }
        }
        let code_len = code.metadata().map_err(of)?.len();
        let mut entries = vec![0; (list.metadata().map_err(of)?.len() as usize).saturating_sub(HEAD)];
        read_all(&list, &mut entries, HEAD as u64).map_err(of)?;
        let mut known = HashMap::new();
        let (mut whole, mut end) = (0, HEAD as u64);
        for e in entries.as_chunks::<ENTRY>().0 {
            let Some((name, p)) = read_entry(e).filter(|(_, p)| p.at >= HEAD as u64 && p.at.checked_add(p.len).is_some_and(|to| to <= code_len)) else { break };
            known.insert(name, p);
            (whole, end) = (whole + 1, end.max(p.at + p.len));
        }
        let mut list_end = (HEAD + whole * ENTRY) as u64;
        code.set_len(end).and_then(|()| list.set_len(list_end)).map_err(of)?;

        let (code, known, counts) = (Arc::new(code), Arc::new(Mutex::new(known)), Arc::<Counts>::default());
        let (coming, asked) = (Arc::<Mutex<HashSet<Name>>>::default(), Arc::<Mutex<HashSet<Name>>>::default());
        let worth = Arc::<AtomicU64>::default();
        let (to_write, waiting) = sync_channel::<(Name, Vec<u8>)>(WAITING);
        let writer = {
            let (code, known, coming, counts) = (code.clone(), known.clone(), coming.clone(), counts.clone());
            let (asked, worth) = (asked.clone(), worth.clone());
            let folder = folder.to_owned();
            let write = move || {
                let mut room = true;
                for (n, (name, blob)) in waiting.into_iter().enumerate() {
                    if n % 16 == 0 {
                        room = roomy(&folder);
                    }
                    let place = Place { at: end, len: blob.len() as u64, sum: sum(&blob) };
                    if room && write_all(&code, &blob, end).and_then(|()| write_all(&list, &entry(name, place), list_end)).is_ok() {
                        (end, list_end) = (end + place.len, list_end + ENTRY as u64);
                        lock(&known).insert(name, place);
                        counts.written.fetch_add(1, Relaxed);
                        counts.bytes.fetch_add(place.len, Relaxed);
                    } else {
                        // (No room, most likely. The next one goes to the same place.)
                        counts.not_written.fetch_add(1, Relaxed);
                    }
                    lock(&coming).remove(&name);
                }
                // (Nobody has the files any more but this.)
                let worth = worth.load(Relaxed);
                if worth != 0 {
                    match sweep(&code, &list, &lock(&known), &lock(&asked), worth) {
                        Ok((0, _)) => {}
                        Ok((n, bytes)) => tracing::info!("PC renderer: {n} compiled pipelines of programs there are no longer went from the disk, {} MiB", bytes >> 20),
                        Err(e) => tracing::warn!("PC renderer: compiled pipelines nobody wants stay on the disk: {e}"),
                    }
                }
            };
            std::thread::Builder::new().name("pipelines kept".into()).spawn(write).map_err(|e| format!("a thread for pipelines: {e}"))?
        };
        Ok(Compiled { code, known, coming, to_write: Some(to_write), writer: Some(writer), counts, asked, worth })
    }

    /// `name` is one that is wanted.
    pub(super) fn ask(&self, name: Name) {
        lock(&self.asked).insert(name);
    }

    /// Everything that is wanted was asked for: the rest goes when this does, if it is `worth` so many bytes.
    pub(super) fn only_asked(&self, worth: u64) {
        self.worth.store(worth.max(1), Relaxed);
    }

    /// Something is kept under a name, or will be soon.
    pub(crate) fn has(&self, name: Name) -> bool {
        lock(&self.coming).contains(&name) || lock(&self.known).contains_key(&name)
    }

    /// What was made under a name.
    pub(super) fn get(&self, name: Name) -> Option<Vec<u8>> {
        let place = *lock(&self.known).get(&name)?;
        let mut blob = vec![0; place.len as usize];
        if read_all(&self.code, &mut blob, place.at).is_err() || sum(&blob) != place.sum {
            self.counts.damaged.fetch_add(1, Relaxed);
            return None;
        }
        self.counts.found.fetch_add(1, Relaxed);
        Some(blob)
    }

    /// The driver did not take what was kept: it is made anew, and that is kept in its place.
    pub(super) fn refused(&self) {
        self.counts.refused.fetch_add(1, Relaxed);
    }

    /// Keeps what was made. It is written soon.
    pub(super) fn put(&self, name: Name, blob: Vec<u8>) {
        if blob.is_empty() {
            self.counts.not_written.fetch_add(1, Relaxed);
            return;
        }
        lock(&self.coming).insert(name);
        if self.to_write.as_ref().is_none_or(|w| w.send((name, blob)).is_err()) {
            lock(&self.coming).remove(&name);
            self.counts.not_written.fetch_add(1, Relaxed);
        }
    }

    pub(crate) fn len(&self) -> usize {
        lock(&self.known).len()
    }

    pub(super) fn not_written(&self) -> u64 {
        self.counts.not_written.load(Relaxed)
    }

    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        format!(
            "{} kept on disk; {} found there ({} refused by the driver, {} damaged), {} written ({} MiB), {} not",
            self.len(),
            n(&c.found),
            n(&c.refused),
            n(&c.damaged),
            n(&c.written),
            n(&c.bytes) >> 20,
            n(&c.not_written)
        )
    }
}

impl Drop for Compiled {
    fn drop(&mut self) {
        drop(self.to_write.take());
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// An empty folder of its own for a test.
    pub(in crate::render) fn folder(name: &str) -> std::path::PathBuf {
        let at = std::env::temp_dir().join("hustler_pc_render_test").join(format!("{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        at
    }

    fn blob(n: u8, len: usize) -> Vec<u8> {
        (0..len).map(|i| (i as u8).wrapping_mul(13) ^ n).collect()
    }

    #[test]
    fn what_was_made_is_there_the_next_time() {
        let at = folder("compiled");
        let head = |driver: u8| {
            let mut h = [7; HEAD];
            h[30] = driver;
            h
        };
        let open = |driver| Compiled::open(&at, head(driver)).expect("the files");
        let kept = open(1);
        assert!(kept.len() == 0 && kept.get(5).is_none());
        (1..=20u8).for_each(|n| kept.put(n.into(), blob(n, 1000 * usize::from(n))));
        kept.put(3, blob(99, 77));
        kept.put(21, Vec::new());
        // Two at once would write over each other.
        assert!(Compiled::open(&at, head(1)).is_err());
        println!("{}", kept.line());
        drop(kept);

        let all = |kept: &Compiled, count: usize| {
            assert_eq!(kept.len(), count);
            for n in 1..=count as u8 {
                let want = if n == 3 { blob(99, 77) } else { blob(n, 1000 * usize::from(n)) };
                assert!(kept.has(n.into()) && kept.get(n.into()) == Some(want), "blob {n}");
            }
        };
        all(&open(1), 20);
        // A run was killed while it wrote an entry; another while it wrote a blob. What was whole before stays, what comes goes behind it.
        let size = |name: &str| std::fs::metadata(at.join(name)).unwrap().len();
        let cut = |name: &str, to: u64| OpenOptions::new().write(true).open(at.join(name)).unwrap().set_len(to).unwrap();
        cut(LIST, size(LIST) - ENTRY as u64 - 9);
        let kept = open(1);
        // (The last two entries were the third blob's second one, and half of the twentieth's.)
        assert_eq!((kept.len(), kept.get(3), kept.get(19).is_some()), (19, Some(blob(3, 3000)), true));
        kept.put(3, blob(99, 77));
        kept.put(20, blob(20, 20_000));
        drop(kept);
        cut(CODE, size(CODE) - 1);
        let kept = open(1);
        assert_eq!((kept.len(), kept.get(3)), (19, Some(blob(99, 77))));
        kept.put(20, blob(20, 20_000));
        drop(kept);
        all(&open(1), 20);

        // A blob that is not what was written is none.
        let kept = open(1);
        let place = lock(&kept.known)[&7];
        write_all(&kept.code, &[1, 2, 3], place.at + 500).unwrap();
        assert!(kept.get(7).is_none() && kept.get(8).is_some() && kept.counts.damaged.load(Relaxed) == 1);
        drop(kept);
        // Another driver: nothing of it is of use.
        assert_eq!(open(2).len(), 0);
        assert_eq!((size(CODE), size(LIST)), (HEAD as u64, HEAD as u64));
        let _ = std::fs::remove_dir_all(&at);
    }

    #[test]
    fn what_nobody_asks_for_gives_its_room_back() {
        let at = folder("swept");
        let open = || Compiled::open(&at, [7; HEAD]).expect("the files");
        let size = |name: &str| std::fs::metadata(at.join(name)).unwrap().len();
        // What the file takes of the disk, holes left out.
        let takes = || {
            let path: Vec<u16> = at.join(CODE).to_string_lossy().encode_utf16().chain([0]).collect();
            // SAFETY: a path with its nought behind it.
            u64::from(unsafe { windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW(path.as_ptr(), std::ptr::null_mut()) })
        };
        let of = |n: u8| blob(n, 200_000 + usize::from(n));
        let kept = open();
        (0..40u8).for_each(|n| kept.put(n.into(), of(n)));
        drop(kept);
        let whole = takes();
        // Not worth it: nothing changes.
        let ask = |all: &[u8], worth: u64| {
            let kept = open();
            all.iter().for_each(|&n| kept.ask(n.into()));
            kept.only_asked(worth);
            drop(kept);
        };
        ask(&[3], 1 << 30);
        assert_eq!((open().len(), takes()), (40, whole));
        // Every fourth stays, and one new one.
        let stay = [3, 7, 11, 15, 19, 23, 27];
        let kept = open();
        kept.put(50, of(50));
        stay.iter().chain(&[50]).for_each(|&n| kept.ask(n.into()));
        kept.only_asked(1);
        drop(kept);
        assert_eq!(size(LIST), (HEAD + 8 * ENTRY) as u64);
        assert!(takes() < whole / 2, "{} of {whole}", takes());
        let kept = open();
        assert_eq!(kept.len(), 8);
        for n in stay.into_iter().chain([50]) {
            assert!(kept.get(n.into()) == Some(of(n)), "blob {n}");
        }
        assert!(!kept.has(4));
        // What comes then is written behind it.
        kept.put(4, of(4));
        drop(kept);
        assert_eq!(open().get(4), Some(of(4)));
        // Only the last ones go: the file ends where the rest does.
        ask(&stay, 1);
        assert_eq!((open().len(), size(CODE)), (7, HEAD as u64 + (0..=27).map(|n| of(n).len() as u64).sum::<u64>()));
        let _ = std::fs::remove_dir_all(&at);
    }

    #[test]
    fn a_head_names_the_card_its_driver_and_the_build_of_direct3d() {
        let Some(gpu) = crate::render::testgpu::Gpu::get() else { return };
        let head = card(&gpu.device).unwrap();
        println!("{head:02x?}");
        assert!(head[8..32].iter().any(|&b| b != 0));
        assert!(runtime()[..4] != [0; 4] && runtime()[4..] != [0; 4]);
        assert_eq!((&head[..8], &head[32..40], &head[40..]), (&TAG[..], &runtime()[..], &[0; HEAD - 40][..]));
    }

    #[test]
    fn names_differ_with_every_byte() {
        let of = |bytes: &[u8]| name(NAMELESS, bytes);
        let base = blob(1, 1200);
        let mut names: Vec<Name> = (0..base.len()).map(|i| { let mut b = base.clone(); b[i] ^= 1; of(&b) }).collect();
        names.extend([of(&base), of(&base[1..]), of(&base[..1199]), of(&[])]);
        let all = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all);
        assert_eq!(name(of(&base[..100]), &base[100..]), of(&base));
        // The published numbers of FNV-1a.
        assert_eq!((of(b""), of(b"a")), (0x6c62272e07bb014262b821756295c58d, 0xd228cb696f1a8caf78912b704e4a8964));
    }
}
