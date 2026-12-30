//! Removes the faint tint that video capture adds just above black.
//!
//! Captured dark pixels carry a chroma error of a code or two. Once red and blue clip at
//! zero, that error is all that is left and reads as green. Colour fades out only where it
//! is dark, weak and leaning green, and takes the tint of the rest of the picture. A region's highlights are bright enough to trust, so when they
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
/// Lead of green over red and blue that marks a weak colour as capture error.
const GREEN_LEAD: (f32, f32) = (-1.0, 1.0);
/// Brightest region highlight over which the glow fades in from a black picture.
const LIT_PICTURE: (f32, f32) = (2.0, 10.0);
/// Multiple of the glow level at which a region needs no lift.
const GLOW_REACH: f32 = 3.0;
/// Squared screen distance at which a region's influence on another has clearly faded.
const NEARBY: f32 = 0.02;
/// Extra lift for a fully saturated glow, which uses fewer emitters than white.
const SATURATED_LIFT: f32 = 0.5;
/// Brightness over which a colour becomes strong enough to tint the glow. Scaling a nearly
/// black colour up to the glow also scales up its capture error.
const TINTED_LIGHT: (f32, f32) = (6.0, 18.0);
/// Share of the normal response speed used while a light stays within the glow.
const CALM_RESPONSE: f32 = 0.2;
/// Multiples of the glow level over which the response returns to normal.
const CALM_REACH: (f32, f32) = (1.5, 3.0);
const WHITE: FloatColor = FloatColor {
    r: 1.0,
    g: 1.0,
    b: 1.0,
};

pub(crate) fn neutralize(
    color: FloatColor,
    highlight: FloatColor,
    surroundings: Surroundings,
    strength: f32,
) -> FloatColor {
    if strength <= 0.0 {
        return color;
    }
    let luminance = color.luminance();
    let spread = spread(color).max(spread(highlight));
    let darkness = 1.0 - smoothstep(DARK_LUMINANCE, luminance);
    let weakness = 1.0 - smoothstep(WEAK_SPREAD, spread / strength);
    let tint = surroundings.tint;
    let replacement = tint.scale(luminance / tint.luminance());
    color.lerp(replacement, darkness * weakness * error_likeness(color))
}

/// What the picture around a region offers a region too dark to have a colour of its own.
#[derive(Clone, Copy)]
pub(crate) struct Surroundings {
    tint: FloatColor,
    /// 0 when the whole picture is black, 1 once any part of it is clearly lit.
    light: f32,
}

impl Default for Surroundings {
    fn default() -> Self {
        Self {
            tint: WHITE,
            light: 1.0,
        }
    }
}

impl Surroundings {
    /// `regions` gives each region's mean, highlight and distance on screen.
    pub fn of(regions: impl Iterator<Item = (FloatColor, FloatColor, f32)>) -> Self {
        let (mut nearby, mut evidence, mut peak) = (FloatColor::default(), 0.0_f32, 0.0_f32);
        for (mean, highlight, distance) in regions {
            // The mean shows what fills a region; its highlight may be a sliver of sky.
            let color = highlight.lerp(mean, trust(mean));
            // Regions that may only show capture error must not dilute the others' colour.
            let trust = trust(color);
            let part = color.scale(trust * nearness(distance));
            nearby = FloatColor::new(nearby.r + part.r, nearby.g + part.g, nearby.b + part.b);
            evidence += brightest(color) * trust;
            peak = peak.max(brightest(highlight));
        }
        Self {
            tint: WHITE.lerp(full_brightness(nearby), smoothstep(TINTED_LIGHT, evidence)),
            light: smoothstep(LIT_PICTURE, peak),
        }
    }
}

/// Steep enough that a dim neighbour outweighs a bright sky across the screen.
fn nearness(distance: f32) -> f32 {
    (NEARBY / (distance * distance + NEARBY)).powi(2) * 1000.0
}

fn full_brightness(color: FloatColor) -> FloatColor {
    color.scale(1.0 / brightest(color).max(1.0))
}

/// 0 where a colour may be nothing but capture error, 1 where it cannot be.
fn trust(color: FloatColor) -> f32 {
    let weakness = 1.0 - smoothstep(TRUSTED_SPREAD, spread(color));
    1.0 - weakness * error_likeness(color)
}

/// Lift dark regions to a faint glow in the colour of their highlights, or else of the
/// nearest part of the picture, so one light does not switch off and on while the others stay lit.
/// Brighter light is unchanged.
pub(crate) fn keep_glow(
    color: FloatColor,
    highlight: FloatColor,
    surroundings: Surroundings,
    glow: f32,
) -> FloatColor {
    let glow = glow * surroundings.light;
    if glow <= 0.0 {
        return color;
    }
    let own_colour = trust(highlight);
    let own_tint = WHITE.lerp(
        full_brightness(highlight),
        smoothstep(TINTED_LIGHT, brightest(highlight)),
    );
    let tint = surroundings.tint.lerp(own_tint, own_colour);
    let level = glow * 255.0 * (1.0 + SATURATED_LIFT * spread(tint));
    // Fade the lift out slowly: a fixed floor would show every dark area as equally bright.
    let missing = (1.0 - brightest(color) / (level * GLOW_REACH)).max(0.0);
    let lift = tint.scale(level * missing);
    FloatColor::new(color.r + lift.r, color.g + lift.g, color.b + lift.b)
}

/// Slows the response between two dark colours, where noise would otherwise make lights waver.
pub(crate) fn calm(current: FloatColor, target: FloatColor, glow: f32) -> f32 {
    if glow <= 0.0 {
        return 1.0;
    }
    let level = brightest(current).max(brightest(target)) / (glow * 255.0);
    CALM_RESPONSE + (1.0 - CALM_RESPONSE) * smoothstep(CALM_REACH, level)
}

/// 1 where green leads, as the capture error makes it; 0 for colours it cannot produce.
fn error_likeness(color: FloatColor) -> f32 {
    smoothstep(GREEN_LEAD, color.g - color.r.max(color.b))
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
    use crate::color::zones::{ColorProcessor, FloatColor, RgbColor, REFERENCE_FRAME};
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
            let dark = captured(luma, MEASURED_OFFSET);
            let color = beside(&dark, [90, 90, 90])[0];
            assert!((14..=22).contains(&color.g), "luma {luma}: {color:?}");
        }
        assert_eq!(
            light(&mut glowing(), &solid(120, 90, 60)),
            RgbColor::new(120, 90, 60)
        );
    }

    /// Lights for the left half of `dark` and for a right half filled with `lit`.
    fn beside(dark: &[u8], lit: [u8; 3]) -> Vec<RgbColor> {
        let half = |id: u8, x_min: f32| {
            let mut zone = LightZone::from_3d_position(id, "Half", [0.0, 1.0, 0.0]);
            (zone.x_min, zone.x_max, zone.y_min, zone.y_max) = (x_min, x_min + 0.5, 0.0, 1.0);
            zone
        };
        let mut sampler = ZoneSampler::new(
            vec![half(0, 0.0), half(1, 0.5)],
            1.0,
            false,
            false,
            1.0,
            0.02,
        );
        sampler.set_max_color_step(255);
        sampler.set_dark_tint_filter(1.0);
        sampler.set_dark_glow(0.06);
        let mut data = dark.to_vec();
        for (index, pixel) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if index % SIZE as usize >= SIZE as usize / 2 {
                pixel[..3].copy_from_slice(&lit);
            }
        }
        let (colors, _) = sampler.sample_frame(&data, SIZE, SIZE, false);
        colors.into_iter().map(|(_, color)| color).collect()
    }

    #[test]
    fn a_dark_region_takes_its_tint_from_the_rest_of_the_picture() {
        let dark = captured(18, MEASURED_OFFSET);
        let amber = beside(&dark, [120, 70, 20])[0];
        assert!(amber.r > amber.g && amber.g > amber.b * 2, "{amber:?}");
        let blue = beside(&dark, [20, 40, 120])[0];
        assert!(blue.b > blue.r * 2, "{blue:?}");
    }

    /// A dark sweater, a dim wall and a lit wall from one paused film frame.
    #[test]
    fn dark_areas_of_different_brightness_stay_distinguishable() {
        let level = |r, g, b| beside(&solid(r, g, b), [37, 42, 21])[0].g;
        let (sweater, wall, lit) = (level(1, 5, 3), level(12, 18, 8), level(37, 42, 21));
        assert!(sweater >= 14, "{sweater}");
        assert!(wall >= sweater + 7, "{sweater} {wall}");
        assert!(lit >= wall + 10, "{wall} {lit}");
    }

    /// Values from a paused film frame whose tan wall lit the lights white.
    #[test]
    fn weak_warm_colours_in_a_dark_picture_survive() {
        for (r, g, b) in [(20, 18, 11), (15, 14, 9), (18, 16, 10)] {
            assert_eq!(
                light(&mut sampler(1.0, 0.02), &solid(r, g, b)),
                RgbColor::new(r, g, b)
            );
        }
    }

    #[test]
    fn a_weak_green_cast_becomes_the_tint_of_the_picture_not_white() {
        let cast = beside(&solid(16, 18, 14), [60, 45, 28])[0];
        assert!(cast.r > cast.b + 4 && cast.r >= cast.g, "{cast:?}");
        let black = beside(&captured(17, MEASURED_OFFSET), [25, 21, 15])[0];
        assert!(black.r > black.b + 4, "{black:?}");
        let neutral = beside(&solid(16, 18, 14), [60, 60, 60])[0];
        assert!(neutral.r.abs_diff(neutral.b) <= 1, "{neutral:?}");
    }

    #[test]
    fn a_nearly_black_picture_glows_without_inventing_colour() {
        let mut sampler = sampler(1.0, 0.02);
        sampler.set_dark_glow(0.06);
        // Off by a few levels, as captured black is, in directions other than green.
        for (r, g, b) in [(6, 2, 4), (2, 3, 6), (6, 4, 1)] {
            let color = light(&mut sampler, &solid(r, g, b));
            let (high, low) = (
                color.r.max(color.g).max(color.b),
                color.r.min(color.g).min(color.b),
            );
            assert!(high - low <= high / 3, "{color:?}");
        }
    }

    #[test]
    fn colour_shifts_within_the_glow_are_gradual_but_a_brighter_picture_is_not_delayed() {
        let frame = |from: FloatColor, to: FloatColor| {
            let mut processor = ColorProcessor::new(0.08, false, 1.0, 0.0);
            processor.set_peak_weight(0.0);
            processor.set_max_color_step(255);
            processor.set_dark_glow(0.06);
            let next = processor.process(to, to, 1.0, from, false, REFERENCE_FRAME);
            (next.r - from.r).abs()
        };
        let (blue, red) = (
            FloatColor::new(2.0, 4.0, 10.0),
            FloatColor::new(10.0, 4.0, 2.0),
        );
        assert!(frame(blue, red) <= 0.4, "{}", frame(blue, red));
        let bright = FloatColor::new(120.0, 120.0, 120.0);
        assert!(frame(blue, bright) >= 7.9, "{}", frame(blue, bright));
    }

    #[test]
    fn a_black_picture_with_a_stray_pixel_does_not_glow_white() {
        let mut sampler = sampler(1.0, 0.02);
        sampler.set_dark_glow(0.06);
        let mut data = solid(0, 0, 0);
        data[..3].copy_from_slice(&[40, 40, 40]);
        assert_eq!(light(&mut sampler, &data), RgbColor::new(0, 0, 0));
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
        // The step limit follows real time, so a fast machine needs a moment to finish.
        std::thread::sleep(std::time::Duration::from_millis(40));
        let settled = light(&mut sampler, &captured(16, MEASURED_OFFSET));
        assert_eq!(settled, RgbColor::new(0, 0, 0));
    }
}
