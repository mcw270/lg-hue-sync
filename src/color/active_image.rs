//! Tracks the picture inside letterbox and pillarbox bars.
//!
//! A crop only changes when repeated checks agree, so dark scenes, subtitles and menus
//! do not move the sampled edges.

use super::zones::ActiveRect;

/// Encoded component level at or below which a pixel counts as part of a black bar.
const BAR_LEVEL: u8 = 12;
const PIXEL_STEP: usize = 4;
const MAX_LETTERBOX: f32 = 1.0 / 3.0;
/// 4:3 leaves 12.5% each side; centred credits leave far more and must not crop.
const MAX_PILLARBOX: f32 = 0.15;
const MIN_BAR: u32 = 2;
/// Paired bars may differ by this much after downscaling.
const PAIR_TOLERANCE: u32 = 6;
/// Consecutive agreeing checks before a crop grows or appears.
const GROW_CHECKS: u8 = 4;
/// Picture in both bars is strong evidence, so the crop opens sooner.
const OPEN_CHECKS: u8 = 2;

/// Bar thickness in pixels at the start and end of one axis.
type Bars = (u32, u32);

#[derive(Default)]
struct AxisTracker {
    accepted: Bars,
    candidate: Bars,
    agreeing_checks: u8,
    has_settled: bool,
}

impl AxisTracker {
    /// `measured` is `None` when no picture was found within the largest allowed bar.
    fn update(&mut self, measured: Option<Bars>) {
        let Some(target) = measured.and_then(|bars| self.target(bars)) else {
            self.agreeing_checks = 0;
            return;
        };
        if near(target, self.accepted) {
            self.agreeing_checks = 0;
            self.has_settled = true;
            return;
        }
        self.agreeing_checks = if near(target, self.candidate) {
            self.agreeing_checks.saturating_add(1)
        } else {
            1
        };
        self.candidate = target;
        let opens = target.0 <= self.accepted.0 && target.1 <= self.accepted.1;
        let needed = match (self.has_settled, opens) {
            (false, _) => 1,
            (true, true) => OPEN_CHECKS,
            (true, false) => GROW_CHECKS,
        };
        if self.agreeing_checks >= needed {
            self.accepted = target;
            self.agreeing_checks = 0;
            self.has_settled = true;
        }
    }

    /// Paired bars crop, two clear edges mean full picture, anything one-sided is inconclusive.
    fn target(&self, (start, end): Bars) -> Option<Bars> {
        if start.max(end) < MIN_BAR {
            return Some((0, 0));
        }
        let tolerance = if start.min(end) < 4 {
            1
        } else {
            PAIR_TOLERANCE
        };
        if start.min(end) >= MIN_BAR && start.abs_diff(end) <= tolerance {
            return Some((start, end));
        }
        let has_crop = self.accepted != (0, 0);
        let clears_both = start + 1 < self.accepted.0 && end + 1 < self.accepted.1;
        (!has_crop || clears_both).then_some((0, 0))
    }
}

fn near(a: Bars, b: Bars) -> bool {
    a.0.abs_diff(b.0) <= 1 && a.1.abs_diff(b.1) <= 1
}

#[derive(Default)]
pub(crate) struct ActiveImageTracker {
    vertical: AxisTracker,
    horizontal: AxisTracker,
    size: (u32, u32),
}

impl ActiveImageTracker {
    /// Pixel component order is immaterial: a bar pixel is dark in every component.
    pub fn update(&mut self, data: &[u8], width: u32, height: u32) -> ActiveRect {
        if self.size != (width, height) {
            *self = Self {
                size: (width, height),
                ..Self::default()
            };
        }
        let (columns, rows) = (width as usize, height as usize);
        let is_dark = |x: usize, y: usize| {
            let offset = (y * columns + x) * 4;
            data.get(offset..offset + 3)
                .is_none_or(|pixel| pixel.iter().all(|&component| component <= BAR_LEVEL))
        };
        self.vertical.update(measure(rows, MAX_LETTERBOX, |y| {
            (0..columns).step_by(PIXEL_STEP).all(|x| is_dark(x, y))
        }));
        let (top, bottom) = self.vertical.accepted;
        let picture_rows = top as usize..rows - bottom as usize;
        self.horizontal.update(measure(columns, MAX_PILLARBOX, |x| {
            picture_rows
                .clone()
                .step_by(PIXEL_STEP)
                .all(|y| is_dark(x, y))
        }));
        let (left, right) = self.horizontal.accepted;
        ActiveRect {
            x_min: left as f32 / width as f32,
            x_max: (width - right) as f32 / width as f32,
            y_min: top as f32 / height as f32,
            y_max: (height - bottom) as f32 / height as f32,
        }
    }
}

fn measure(size: usize, max_fraction: f32, is_bar: impl Fn(usize) -> bool) -> Option<Bars> {
    let limit = (size as f32 * max_fraction) as usize;
    let start = (0..=limit).position(|offset| !is_bar(offset));
    let end = (0..=limit).position(|offset| !is_bar(size - 1 - offset));
    match (start, end) {
        (None, None) => None,
        // A side dark beyond any real bar must never pair with a measured one.
        (start, end) => Some((start.unwrap_or(size) as u32, end.unwrap_or(size) as u32)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: u32 = 320;
    const HEIGHT: u32 = 180;

    /// Grey picture with the given black margins: top, bottom, left, right.
    fn frame(top: u32, bottom: u32, left: u32, right: u32) -> Vec<u8> {
        let mut data = Vec::new();
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let inside =
                    (top..HEIGHT - bottom).contains(&y) && (left..WIDTH - right).contains(&x);
                data.extend_from_slice(&[if inside { 90 } else { 2 }; 4]);
            }
        }
        data
    }

    fn feed(tracker: &mut ActiveImageTracker, data: &[u8], checks: usize) -> ActiveRect {
        let mut rect = ActiveRect::default();
        for _ in 0..checks {
            rect = tracker.update(data, WIDTH, HEIGHT);
        }
        rect
    }

    fn cinema() -> ActiveRect {
        ActiveRect {
            y_min: 23.0 / 180.0,
            y_max: 157.0 / 180.0,
            ..ActiveRect::default()
        }
    }

    fn cinema_tracker() -> ActiveImageTracker {
        let mut tracker = ActiveImageTracker::default();
        assert_eq!(feed(&mut tracker, &frame(23, 23, 0, 0), 1), cinema());
        tracker
    }

    #[test]
    fn four_by_three_pictures_are_cropped_at_the_sides() {
        let rect = feed(&mut ActiveImageTracker::default(), &frame(0, 0, 40, 40), 1);
        assert_eq!((rect.x_min, rect.x_max), (0.125, 0.875));
        assert_eq!((rect.y_min, rect.y_max), (0.0, 1.0));
    }

    #[test]
    fn a_dark_scene_does_not_deepen_an_existing_crop() {
        let mut tracker = cinema_tracker();
        for margin in [40, 45, 38, 50, 42, 55] {
            assert_eq!(
                feed(&mut tracker, &frame(margin, margin, 0, 0), 1),
                cinema()
            );
        }
        assert_eq!(feed(&mut tracker, &frame(90, 90, 0, 0), 20), cinema());
    }

    #[test]
    fn subtitles_or_a_menu_in_one_bar_keep_the_crop() {
        let mut tracker = cinema_tracker();
        assert_eq!(feed(&mut tracker, &frame(23, 5, 0, 0), 30), cinema());
        assert_eq!(feed(&mut tracker, &frame(0, 23, 0, 0), 30), cinema());
    }

    #[test]
    fn full_screen_picture_reopens_the_crop_after_two_checks() {
        let mut tracker = cinema_tracker();
        let full = frame(0, 0, 0, 0);
        assert_eq!(feed(&mut tracker, &full, 1), cinema());
        assert_eq!(feed(&mut tracker, &full, 1), ActiveRect::default());
    }

    #[test]
    fn new_bars_crop_only_once_they_have_held_steady() {
        let mut tracker = ActiveImageTracker::default();
        feed(&mut tracker, &frame(0, 0, 0, 0), 1);
        let bars = frame(23, 23, 0, 0);
        assert_eq!(feed(&mut tracker, &bars, 3), ActiveRect::default());
        assert_eq!(feed(&mut tracker, &bars, 1), cinema());
    }

    #[test]
    fn centred_credits_do_not_look_like_pillarbox_bars() {
        let rect = feed(
            &mut ActiveImageTracker::default(),
            &frame(0, 0, 110, 110),
            20,
        );
        assert_eq!((rect.x_min, rect.x_max), (0.0, 1.0));
    }

    #[test]
    fn one_dark_side_never_pairs_with_a_measured_bar() {
        let rect = feed(
            &mut ActiveImageTracker::default(),
            &frame(0, 0, 48, 200),
            20,
        );
        assert_eq!((rect.x_min, rect.x_max), (0.0, 1.0));
    }
}
