//! Removes the faint tint that video capture adds just above black.
//!
//! Captured dark pixels carry a chroma error of a code or two. Once red and blue clip at
//! zero, that error is all that is left and reads as green. Colour fades out only where it
//! is both dark and weak. A region's highlights are bright enough to trust, so when they
//! are clearly coloured the region keeps its colour, however dark it is on average.

use super::zones::FloatColor;

pub const DEFAULT_DARK_TINT_FILTER: f32 = 1.0;
/// About 0.5% light output, the lowest level the Hue OmniGlow strip is rated for.
pub const DEFAULT_DARK_GLOW: f32 = 0.06;

/// Luminance over which the filter fades from full effect to none.
const DARK_LUMINANCE: (f32, f32) = (0.06, 0.16);
/// Encoded component spread treated as error, fading to deliberate colour, at strength 1.
const WEAK_SPREAD: (f32, f32) = (6.0, 16.0);
/// Component spread at which a highlight's colour starts to tint the glow, and fully does.
const TRUSTED_SPREAD: (f32, f32) = (5.0, 12.0);

pub(crate) fn neutralize(color: FloatColor, highlight: FloatColor, strength: f32) -> FloatColor {
    if strength <= 0.0 {
        return color;
    }
    let luminance = color.luminance();
    let spread = spread(color).max(spread(highlight));
    let darkness = 1.0 - smoothstep(DARK_LUMINANCE, luminance);
    let weakness = 1.0 - smoothstep(WEAK_SPREAD, spread / strength);
    let grey = luminance * 255.0;
    color.lerp(FloatColor::new(grey, grey, grey), darkness * weakness)
}

/// Lift dark regions to a faint glow in the colour of their highlights, so one light does
/// not switch off and on while the rest of the picture stays lit. Brighter light is unchanged.
pub(crate) fn keep_glow(color: FloatColor, highlight: FloatColor, glow: f32) -> FloatColor {
    let peak = brightest(highlight);
    if glow <= 0.0 {
        return color;
    }
    let trust = smoothstep(TRUSTED_SPREAD, spread(highlight));
    let tint = FloatColor::new(1.0, 1.0, 1.0).lerp(highlight.scale(1.0 / peak.max(1.0)), trust);
    // A saturated colour uses fewer emitters, so give it up to twice the level of white.
    let level = glow * 255.0 * (1.0 + spread(tint));
    let missing = (1.0 - brightest(color) / level).max(0.0);
    let lift = tint.scale(level * missing);
    FloatColor::new(color.r + lift.r, color.g + lift.g, color.b + lift.b)
}

fn brightest(color: FloatColor) -> f32 {
    color.r.max(color.g).max(color.b)
}

fn spread(color: FloatColor) -> f32 {
    brightest(color) - color.r.min(color.g).min(color.b)
}

fn smoothstep((low, high): (f32, f32), value: f32) -> f32 {
    let position = ((value - low) / (high - low)).clamp(0.0, 1.0);
    position * position * (3.0 - 2.0 * position)
}

#[cfg(test)]
mod tests {
    use crate::capture::vtcapture::convert_nv12_to_rgba;
    use crate::color::zones::RgbColor;
    use crate::color::ZoneSampler;
    use crate::config::LightZone;

    const SIZE: u32 = 64;
    /// Mean chroma offset measured on an LG G5 just above black; neutral is (0, 0).
    const MEASURED_OFFSET: (i32, i32) = (-2, -1);

    fn sampler(filter: f32, gate: f32) -> ZoneSampler {
        let zone = LightZone::from_3d_position(0, "Test", [0.0, 1.0, 0.0]);
        let mut sampler = ZoneSampler::new(vec![zone], 1.0, false, false, 1.0, gate);
        sampler.set_max_color_step(255);
        sampler.set_dark_tint_filter(filter);
        sampler
    }

    fn light(sampler: &mut ZoneSampler, rgba: &[u8]) -> RgbColor {
        sampler.sample_frame(rgba, SIZE, SIZE, false).0[0].1
    }

    fn captured(luma: u8, (u, v): (i32, i32)) -> Vec<u8> {
        let pixels = (SIZE * SIZE) as usize;
        let chroma = [(128 + u) as u8, (128 + v) as u8].repeat(pixels / 4);
        let mut rgba = vec![0; pixels * 4];
        convert_nv12_to_rgba(SIZE, SIZE, SIZE, &vec![luma; pixels], &chroma, &mut rgba).unwrap();
        rgba
    }

    fn solid(r: u8, g: u8, b: u8) -> Vec<u8> {
        [r, g, b, 255].repeat((SIZE * SIZE) as usize)
    }

    fn green_excess(color: RgbColor) -> i32 {
        i32::from(color.g) - i32::from(color.r.max(color.b))
    }

    #[test]
    fn measured_capture_error_no_longer_turns_dark_picture_green() {
        for gate in [0.005, 0.02] {
            for luma in 16..=28 {
                let frame = captured(luma, MEASURED_OFFSET);
                let color = light(&mut sampler(1.0, gate), &frame);
                assert!(
                    green_excess(color) <= 1,
                    "luma {luma}, gate {gate}: {color:?}"
                );
            }
        }
        // The same picture is visibly green without the filter.
        let unfiltered = light(&mut sampler(0.0, 0.005), &captured(21, MEASURED_OFFSET));
        assert!(green_excess(unfiltered) >= 3, "{unfiltered:?}");
    }

    #[test]
    fn a_dark_region_glows_steadily_instead_of_switching_off_and_on() {
        let glowing = || {
            let mut sampler = sampler(1.0, 0.02);
            sampler.set_dark_glow(0.06);
            sampler
        };
        for luma in 16..=24 {
            let color = light(&mut glowing(), &captured(luma, MEASURED_OFFSET));
            assert!((14..=17).contains(&color.g), "luma {luma}: {color:?}");
        }
        assert_eq!(
            light(&mut glowing(), &solid(120, 90, 60)),
            RgbColor::new(120, 90, 60)
        );
    }

    /// Black, with a quarter of the columns lit in `color`.
    fn patch(color: [u8; 3]) -> Vec<u8> {
        let [r, g, b] = color;
        let columns = [[r, g, b, 255], [r, g, b, 255]]
            .into_iter()
            .chain([[0, 0, 0, 255]; 6]);
        let row: Vec<u8> = columns.flatten().collect();
        row.repeat((SIZE * SIZE / 8) as usize)
    }

    #[test]
    fn a_dark_scene_glows_in_the_colour_of_its_highlights() {
        let glow = |color| {
            let mut sampler = sampler(1.0, 0.02);
            sampler.set_peak_weight(0.1);
            sampler.set_dark_glow(0.06);
            light(&mut sampler, &patch(color))
        };
        let red = glow([60, 6, 6]);
        assert!(
            red.r >= 20 && red.r > red.g * 3 && red.r > red.b * 3,
            "{red:?}"
        );
        let teal = glow([6, 40, 44]);
        assert!(teal.b > teal.r * 2 && teal.g > teal.r * 2, "{teal:?}");
        let white = glow([50, 50, 50]);
        assert!(white.r.abs_diff(white.b) <= 1 && white.r >= 14, "{white:?}");
    }

    #[test]
    fn a_fully_black_picture_still_turns_the_glow_off() {
        let mut sampler = sampler(1.0, 0.02);
        sampler.set_dark_glow(0.06);
        sampler.set_black_frame_timing(0, 20);
        assert!(light(&mut sampler, &captured(20, MEASURED_OFFSET)).g > 0);
        light(&mut sampler, &solid(0, 0, 0));
        std::thread::sleep(std::time::Duration::from_millis(40));
        assert_eq!(light(&mut sampler, &solid(0, 0, 0)), RgbColor::new(0, 0, 0));
    }

    #[test]
    fn black_and_dark_grey_are_unchanged() {
        assert_eq!(
            light(&mut sampler(1.0, 0.0), &solid(0, 0, 0)),
            RgbColor::new(0, 0, 0)
        );
        assert_eq!(
            light(&mut sampler(1.0, 0.0), &solid(9, 9, 9)),
            RgbColor::new(9, 9, 9)
        );
    }

    #[test]
    fn deliberate_dark_colours_and_normal_picture_are_kept() {
        for (r, g, b) in [(3, 24, 3), (0, 20, 0), (24, 2, 2), (2, 2, 30), (60, 66, 60)] {
            assert_eq!(
                light(&mut sampler(1.0, 0.0), &solid(r, g, b)),
                RgbColor::new(r, g, b)
            );
        }
    }

    #[test]
    fn fades_through_near_black_have_no_jumps_or_flashes() {
        let mut sampler = sampler(1.0, 0.02);
        let levels: Vec<u8> = (16..=70).chain((16..70).rev()).collect();
        let mut previous = RgbColor::new(0, 0, 0);
        for (step, luma) in levels.into_iter().enumerate() {
            let color = light(&mut sampler, &captured(luma, MEASURED_OFFSET));
            assert!(
                color.g.abs_diff(previous.g) <= 5 && color.r.abs_diff(previous.r) <= 5,
                "step {step}, luma {luma}: {previous:?} to {color:?}"
            );
            previous = color;
        }
        assert_eq!(previous, RgbColor::new(0, 0, 0));
    }
}
