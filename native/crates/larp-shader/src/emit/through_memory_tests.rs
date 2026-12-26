//! Values from a mesh to a pixel program through memory ([`super::translate_through_memory`]), over
//! the title's own programs: `LARP_TEST_CONTAINERS` names a file that holds console containers
//! anywhere in it (a pipeline folder's `created-shaders.bin`). Ignored without it.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{HostShader, SLOT_RING, lower, translate, translate_quad_masked, translate_quad_masked_through_memory, translate_through_memory, translated_program, validator, values_handed_on};
use crate::dxbc::{Container, FourCC};
use crate::native::HwStage;

/// The containers in `data`, wherever they lie.
pub(super) fn containers(data: &[u8]) -> Vec<&[u8]> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(i) = data[at..].windows(4).position(|w| w == b"DXBC") {
        let begin = at + i;
        let size = data.get(begin + 24..begin + 28).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        match data.get(begin..begin + size).filter(|c| c.len() > 100 && Container::parse(c).is_ok()) {
            Some(c) => {
                found.push(c);
                at = begin + size;
            }
            None => at = begin + 4,
        }
    }
    found
}

/// What is bound for the half of a pair `half` otherwise than for its program's usual form, but for the memory of the values.
fn bound_otherwise(usual: &HostShader, half: &HostShader) -> Option<String> {
    let told = |host: &HostShader| {
        let mut host = host.clone();
        host.dxil = Vec::new();
        host.root_srvs.retain(|&slot| slot != SLOT_RING);
        host.root_uavs.retain(|&slot| slot != SLOT_RING);
        format!("{host:#?}")
    };
    let (usual, half) = (told(usual), told(half));
    let line = usual.lines().zip(half.lines()).find(|(a, b)| a != b);
    line.map(|(a, b)| format!("{} in place of {}", b.trim(), a.trim())).or_else(|| (usual != half).then(|| "longer or shorter".into()))
}

/// Every mesh and pixel program that translates also does as half of a pair, or says why not; what
/// comes out passes Microsoft's validator, a pixel program's masked form too, hands on one value in place of those in memory, and is
/// bound as the program is without this but for that memory: what draws with the one can draw with the other.
#[test]
#[ignore = "needs LARP_TEST_CONTAINERS"]
fn the_titles_programs_hand_their_values_on_through_memory() {
    let path = std::env::var_os("LARP_TEST_CONTAINERS").expect("LARP_TEST_CONTAINERS");
    let data = std::fs::read(path).expect("the file of containers");
    let all = containers(&data);
    let next = AtomicUsize::new(0);
    // (the host the second form is for; the setting is the process's)
    let was_nvidia = super::host_nvidia();
    super::set_host_nvidia(true);
    // (by stage and outcome)
    let counts: Mutex<BTreeMap<(String, String), usize>> = Mutex::default();
    let bad: Mutex<Vec<String>> = Mutex::default();
    std::thread::scope(|s| {
        for _ in 0..12 {
            s.spawn(|| {
                lower::TEST_HOST_WAVE32.set(Some(true));
                let mut v = validator::Validator::load(validator::Validator::default_path().as_deref()).expect("dxil.dll");
                while let Some(&bytes) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let c = Container::parse(bytes).expect("parsed before");
                    let Ok(native) = translated_program(&c) else { continue };
                    if !matches!(native.stage, HwStage::Ms | HwStage::Ps) {
                        continue;
                    }
                    let stage = format!("{:?}", native.stage);
                    let hash = blake3::hash(bytes).to_hex()[..16].to_owned();
                    let count = |what: String| *counts.lock().unwrap().entry((stage.clone(), what)).or_insert(0) += 1;
                    let Ok(usual) = translate(bytes) else {
                        count("does not translate as it is".into());
                        continue;
                    };
                    let shader = match translate_through_memory(bytes) {
                        Ok(shader) => shader,
                        Err(e) => {
                            let what = e.to_string();
                            count(format!("not half of a pair: {}", what.split_once(": ").map_or(&what[..], |w| w.1)));
                            continue;
                        }
                    };
                    if let Some(other) = bound_otherwise(&usual, &shader) {
                        let same: String = other.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
                        count(format!("BOUND OTHERWISE: {same}"));
                        bad.lock().unwrap().push(format!("{stage} {hash}: bound otherwise: {other}"));
                    }
                    // (`LARP_TEST_WRITE=<folder>` with `LARP_TEST_HASHES=<hash>,..`: those, for a look)
                    if let (Some(dir), Ok(hashes)) = (std::env::var_os("LARP_TEST_WRITE"), std::env::var("LARP_TEST_HASHES"))
                        && hashes.split(',').any(|h| h == hash)
                    {
                        let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{stage}-{hash}.dxil")), &shader.dxil);
                    }
                    let mut copy = shader.dxil.clone();
                    if let Err(e) = v.validate(&mut copy) {
                        // (the message without its numbers, which tell one program from the next)
                        let same: String = e.lines().next().unwrap_or_default().chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
                        count(format!("INVALID: {}", same.chars().take(150).collect::<String>()));
                        if let Some(dir) = std::env::var_os("LARP_TEST_WRITE") {
                            let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{stage}-{hash}.dxil")), &shader.dxil);
                        }
                        bad.lock().unwrap().push(format!("{stage} {hash}: {e}"));
                        continue;
                    }
                    // (the same with a mask: a pixel program needs both)
                    if native.stage == HwStage::Ps && translate_quad_masked(bytes).is_ok() {
                        let masked = translate_quad_masked_through_memory(bytes).map_err(|e| e.to_string());
                        if let Err(e) = masked.and_then(|mut shader| v.validate(&mut shader.dxil).map_err(|e| e.to_string())) {
                            bad.lock().unwrap().push(format!("{stage} {hash}, with a mask: {e}"));
                        }
                    }
                    // what is left to hand on: the address
                    let out = Container::parse(&shader.dxil).expect("our container");
                    let part = if native.stage == HwStage::Ms { FourCC::OSG1 } else { FourCC::ISG1 };
                    let left = super::signature(out.part(part).expect("a signature").data).expect("ours");
                    let values: u32 = left.iter().filter(|e| e.kind == 0).map(|e| u32::from(e.cols)).sum();
                    if values != 1 {
                        bad.lock().unwrap().push(format!("{stage} {hash}: {values} values are still handed on"));
                    }
                    // (and the rows are close: the address behind the position's, nothing past it)
                    let rows: std::collections::BTreeSet<u32> = left.iter().filter_map(|e| e.row).collect();
                    let position = left.iter().find(|e| e.kind == 3).and_then(|e| e.row);
                    let address = left.iter().find(|e| e.kind == 0).and_then(|e| e.row);
                    if rows.iter().copied().ne(0..rows.len() as u32) || address != position.map(|r| r + 1) || address != rows.last().copied() {
                        bad.lock().unwrap().push(format!("{stage} {hash}: rows {rows:?}, position {position:?}, address {address:?}"));
                    }
                    count(match values_handed_on(bytes) {
                        _ if native.stage == HwStage::Ps => "ok".into(),
                        n => format!("ok, {:>2} to {:>2} values before", n / 8 * 8, n / 8 * 8 + 7),
                    });
                }
            });
        }
    });
    super::set_host_nvidia(was_nvidia);
    for ((stage, what), n) in counts.into_inner().unwrap() {
        eprintln!("{n:6}  {stage}: {what}");
    }
    let bad = bad.into_inner().unwrap();
    let of = |stage: &'static str| bad.iter().filter(move |b| b.starts_with(stage)).take(4);
    for b in of("Ms").chain(of("Ps")) {
        eprintln!("{}", b.chars().take(600).collect::<String>());
    }
    assert!(bad.is_empty(), "{} programs came out wrong", bad.len());
}
