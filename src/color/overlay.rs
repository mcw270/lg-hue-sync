//! Looks past subtitles and menu text, so white lettering does not light the wall.
//!
//! Text is a short, bright, neutral feature with darker picture both above and below it.
//! Such pixels take the colour of the picture behind them instead.

use super::zones::RgbColor;

/// How far to look above and below, as a share of frame height. Covers a line of subtitles.
const REACH: f32 = 0.06;
const MIN_TEXT_LUMINANCE: f32 = 0.15;
const MAX_TEXT_SATURATION: f32 = 0.25;
const MIN_CONTRAST: f32 = 0.12;

/// `column` reads another row at the same horizontal position.
pub(crate) fn behind_text(
    pixel: RgbColor,
    row: u32,
    height: u32,
    column: impl Fn(u32) -> Option<RgbColor>,
) -> RgbColor {
    let luminance = pixel.luminance();
    if luminance < MIN_TEXT_LUMINANCE || pixel.saturation() > MAX_TEXT_SATURATION {
        return pixel;
    }
    let reach = (height as f32 * REACH).round() as u32;
    let darkest = |rows: std::ops::Range<u32>| {
        rows.filter_map(&column)
            .min_by(|a, b| a.luminance().total_cmp(&b.luminance()))
    };
    let above = darkest(row.saturating_sub(reach)..row);
    let below = darkest(row + 1..(row + 1 + reach).min(height));
    let (Some(above), Some(below)) = (above, below) else {
        return pixel;
    };
    let behind = if above.luminance() > below.luminance() {
        above
    } else {
        below
    };
    if luminance - behind.luminance() > MIN_CONTRAST {
        behind
    } else {
        pixel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEIGHT: u32 = 180;
    const DARK: RgbColor = RgbColor { r: 12, g: 10, b: 8 };
    const WHITE: RgbColor = RgbColor {
        r: 235,
        g: 235,
        b: 235,
    };

    fn seen(row: u32, picture: impl Fn(u32) -> RgbColor) -> RgbColor {
        behind_text(picture(row), row, HEIGHT, |other| Some(picture(other)))
    }

    #[test]
    fn a_line_of_text_shows_the_picture_behind_it() {
        let subtitle = |row| {
            if (160..169).contains(&row) {
                WHITE
            } else {
                DARK
            }
        };
        for row in 160..169 {
            assert_eq!(seen(row, subtitle), DARK, "row {row}");
        }
    }

    #[test]
    fn large_bright_areas_and_bright_edges_are_kept() {
        let snow = |row| if row >= 140 { WHITE } else { DARK };
        for row in 140..HEIGHT {
            assert_eq!(seen(row, snow), WHITE, "row {row}");
        }
        let sky = |row| if row < 30 { WHITE } else { DARK };
        for row in 0..30 {
            assert_eq!(seen(row, sky), WHITE, "row {row}");
        }
    }

    #[test]
    fn coloured_lights_and_gentle_texture_are_kept() {
        let neon = RgbColor::new(240, 40, 120);
        let sign = |row| {
            if (100..106).contains(&row) {
                neon
            } else {
                DARK
            }
        };
        assert_eq!(seen(102, sign), neon);
        let texture = |row: u32| {
            let level = 120 + (row % 2) as u8 * 20;
            RgbColor::new(level, level, level)
        };
        for row in 50..60 {
            assert_eq!(seen(row, texture), texture(row));
        }
    }
}
