//! How large the title draws its world under its own temporal upscaler (`LARP_PC_SCALE`).
//!
//! The title's own number for that upscaler is two thirds of the output's width and height: a console that shows 3840x2160 draws
//! 2560x1440 that way. Here the title draws the whole output unless `LARP_PC_SCALE` asks for less: unset, it draws every pixel
//! (`1`), and its upscaler is left with what it does besides, the smoothing of edges. The title makes its targets for the number
//! it finds, so it is changed before the title runs and nothing runs for it afterwards.

/// The upscaler's settings: `mov dword ptr [rcx + 0x90], 0.6667`, in the image of the one build the crate knows.
const SETTING: usize = 0x28F_1E78;
const TWO_THIRDS: f32 = f32::from_bits(0x3F2A_AAAB);
/// The whole output: what an unset `LARP_PC_SCALE` draws at.
const FULL: f32 = 1.0;
/// What the title itself cuts a scale to.
const LEAST: f32 = 0.2;

/// The instruction that sets `scale`.
fn sets(scale: f32) -> [u8; 10] {
    let mut code = [0xC7, 0x81, 0x90, 0, 0, 0, 0, 0, 0, 0];
    code[6..].copy_from_slice(&scale.to_bits().to_le_bytes());
    code
}

/// What `LARP_PC_SCALE` asks for; `None`: nothing asked.
fn asked(value: Option<&str>) -> Result<Option<f32>, String> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    match value.parse::<f32>() {
        Ok(scale) if (LEAST..=FULL).contains(&scale) => Ok(Some(scale)),
        _ => Err(format!("LARP_PC_SCALE={value}: a scale is a number from {LEAST} to 1")),
    }
}

/// The scale the title draws at: what `LARP_PC_SCALE` asks for, else the
/// whole output. Both [`install`] and [`drawn_scale`] take it from here, so
/// what is patched and what is reported cannot drift apart.
fn chosen(value: Option<&str>) -> Result<f32, String> {
    Ok(asked(value)?.unwrap_or(FULL))
}

/// Changes the scale to what `LARP_PC_SCALE` asks for, else the whole output.
///
/// # Safety
/// The image at `base` is the build this crate is for, mapped, and none of its code runs yet.
pub unsafe fn install(base: usize) -> Result<(), String> {
    let scale = chosen(std::env::var("LARP_PC_SCALE").ok().as_deref())?;
    // SAFETY: the caller's; the bytes are compared first.
    unsafe { larp_loader::patch(base + SETTING, &sets(TWO_THIRDS), &sets(scale)) }.map_err(|e| format!("the title's scale: {e}"))?;
    tracing::info!("the title draws its world at {scale} of the output's width and height (its own: {TWO_THIRDS})");
    Ok(())
}

/// The scale the title draws at now: what `LARP_PC_SCALE` asks for, else
/// the whole output. (An invalid value never gets here: [`install`] has
/// already refused it; the fallback is the default, not the title's own.)
pub(crate) fn drawn_scale() -> f32 {
    chosen(std::env::var("LARP_PC_SCALE").ok().as_deref()).unwrap_or(FULL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_scale_the_title_keeps_is_taken() {
        assert_eq!(asked(None), Ok(None));
        assert_eq!(asked(Some("  ")), Ok(None));
        assert_eq!(asked(Some(" 1 ")), Ok(Some(1.0)));
        assert_eq!(asked(Some("0.77")), Ok(Some(0.77)));
        for wrong in ["1.5", "0", "0.1", "-1", "NaN", "inf", "full"] {
            assert!(asked(Some(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn unset_draws_the_whole_output_and_an_asked_scale_wins() {
        assert_eq!(chosen(None), Ok(1.0));
        assert_eq!(chosen(Some("  ")), Ok(1.0));
        assert_eq!(chosen(Some(" 1 ")), Ok(1.0));
        assert_eq!(chosen(Some("0.77")), Ok(0.77));
        assert_eq!(chosen(Some("0.5")), Ok(0.5));
        assert_eq!(chosen(Some("0.2")), Ok(LEAST));
        for wrong in ["1.5", "0", "0.1", "-1", "NaN", "inf", "full"] {
            assert!(chosen(Some(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_instruction_is_the_title_s_with_another_number() {
        assert_eq!(sets(TWO_THIRDS), [0xC7, 0x81, 0x90, 0x00, 0x00, 0x00, 0xAB, 0xAA, 0x2A, 0x3F]);
        assert_eq!(sets(1.0), [0xC7, 0x81, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x3F]);
    }
}
