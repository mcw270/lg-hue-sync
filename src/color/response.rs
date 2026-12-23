//! Lets lights follow real picture changes quickly while small variations stay calm.

use super::zones::FloatColor;

pub const DEFAULT_ADAPTIVE_RESPONSE: f32 = 1.0;

/// Largest component difference, in encoded levels, over which the response speeds up.
/// Tuned by replaying video captured on an LG G5.
const CHANGE_LEVELS: (f32, f32) = (6.0, 30.0);
/// Smoothing factor per 30 FPS frame for a large change.
const FAST_ALPHA: f32 = 0.35;
/// How far a large change may exceed the configured colour step, so flashes stay softened.
const FAST_STEP_SCALE: f32 = 3.0;

/// Share of the fast response to use, from 0 (calm) to `strength`.
pub(crate) fn urgency(current: FloatColor, target: FloatColor, strength: f32) -> f32 {
    let change = (target.r - current.r)
        .abs()
        .max((target.g - current.g).abs())
        .max((target.b - current.b).abs());
    let (low, high) = CHANGE_LEVELS;
    let position = ((change - low) / (high - low)).clamp(0.0, 1.0);
    position * position * (3.0 - 2.0 * position) * strength
}

/// Never slower than the configured response.
pub(crate) fn alpha(base: f32, urgency: f32) -> f32 {
    base + (FAST_ALPHA - base).max(0.0) * urgency
}

pub(crate) fn step_scale(urgency: f32) -> f32 {
    1.0 + (FAST_STEP_SCALE - 1.0) * urgency
}

#[cfg(test)]
mod tests {
    use super::super::zones::{ColorProcessor, FloatColor, REFERENCE_FRAME};

    const SLOW: f32 = 0.08;

    fn grey(level: f32) -> FloatColor {
        FloatColor::new(level, level, level)
    }

    fn processor(response: f32, adaptive: f32) -> ColorProcessor {
        let mut processor = ColorProcessor::new(response, false, 1.0, 0.0);
        processor.set_peak_weight(0.0);
        processor.set_max_color_step(8);
        processor.set_adaptive_response(adaptive);
        processor
    }

    fn next(processor: &ColorProcessor, current: FloatColor, target: FloatColor) -> FloatColor {
        processor.process(target, target, 1.0, current, false, REFERENCE_FRAME)
    }

    fn frames_to_cover_most(processor: &ColorProcessor, from: f32, to: f32) -> usize {
        let mut current = grey(from);
        (1..=300)
            .find(|_| {
                current = next(processor, current, grey(to));
                (current.g - from).abs() >= (to - from).abs() * 0.9
            })
            .expect("the light never reached the picture")
    }

    #[test]
    fn large_changes_arrive_within_a_third_of_a_second_in_both_directions() {
        for (from, to) in [(20.0, 200.0), (200.0, 20.0)] {
            assert!(frames_to_cover_most(&processor(SLOW, 1.0), from, to) <= 10);
            assert!(frames_to_cover_most(&processor(SLOW, 0.0), from, to) >= 25);
        }
    }

    #[test]
    fn small_variations_are_as_calm_as_the_configured_response() {
        for change in [1.0, 3.0, 6.0] {
            let target = grey(100.0 + change);
            assert_eq!(
                next(&processor(SLOW, 1.0), grey(100.0), target),
                next(&processor(SLOW, 0.0), grey(100.0), target)
            );
        }
    }

    #[test]
    fn a_single_bright_frame_stays_softened() {
        let flash = next(&processor(SLOW, 1.0), grey(20.0), grey(255.0));
        assert!(flash.g <= 20.0 + 24.0 + 0.01, "{flash:?}");
    }

    #[test]
    fn a_faster_configured_response_is_never_slowed_down() {
        let fast = next(&processor(0.9, 1.0), grey(100.0), grey(120.0));
        let plain = next(&processor(0.9, 0.0), grey(100.0), grey(120.0));
        assert!(fast.g >= plain.g);
    }
}
