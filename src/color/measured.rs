//! Section boundaries measured from a photo of the installed lights, for a wrap-around
//! backlight with a level strip below it. Generic edge geometry assumes even spacing.

use super::edge::regions_between;
use crate::config::LightZone;

const SEGMENTS: usize = 7;
/// Clockwise perimeter span of each backlight segment, lower left to lower right. Units as in
/// `edge`: 0 top-left, 1 top-right, 2 bottom-right, 3 bottom-left. The last one is wired to
/// the strip section right of centre, so it covers both stretches.
const BACKLIGHT_SPANS: [(f32, f32); SEGMENTS] = [
    (3.0, 3.42),
    (3.42, 3.82),
    (3.82, 4.365),
    (4.365, 4.635),
    (4.635, 5.18),
    (5.18, 5.58),
    (5.58, 6.37),
];
/// Where each strip segment starts along the bottom edge, from the right, then the far end.
/// The half-length end segments mostly overhang the TV.
const STRIP_CUTS: [f32; SEGMENTS + 1] = [0.0, 0.05, 0.095, 0.37, 0.65, 0.92, 0.96, 1.0];
const BOTTOM_RIGHT: f32 = 2.0;

/// The Bridge merges segments that land in the same coarse room cell, which leaves a level
/// strip under the TV with three channels. Drawn from the right of the TV wall to the far
/// left floor, it keeps five. The drawing is only a code: the strip itself is level.
pub(crate) fn is_folded_strip(positions: &[[f32; 3]]) -> bool {
    match positions {
        [start, end] => {
            start[0] > 0.5 && end[0] < -0.5 && start[1] >= 0.5 && end[1] <= -0.5 && end[2] < 0.0
        }
        _ => false,
    }
}

/// Applies the measured layout when a folded strip is present; returns whether it did.
pub(super) fn assign_measured_regions(zones: &mut [LightZone], width: f32) -> bool {
    let mut strip = segments_where(zones, is_folded_strip);
    if strip.is_empty() {
        return false;
    }
    strip.sort_unstable();
    for (order, &(segment, index)) in strip.iter().enumerate() {
        let next = strip.get(order + 1).map_or(SEGMENTS, |(next, _)| *next);
        let (from, to) = (STRIP_CUTS[segment], STRIP_CUTS[next]);
        let regions = regions_between(BOTTOM_RIGHT + from, BOTTOM_RIGHT + to, width);
        zones[index].set_edge_regions(regions);
    }
    // A strip placed "behind a TV" in the Hue app has a single position.
    for (segment, index) in segments_where(zones, |positions| positions.len() == 1) {
        let (from, to) = BACKLIGHT_SPANS[segment];
        zones[index].set_edge_regions(regions_between(from, to, width));
    }
    true
}

/// `(segment, zone index)` of the seven-segment channels whose light is drawn like that.
fn segments_where(
    zones: &[LightZone],
    is_drawn_so: impl Fn(&[[f32; 3]]) -> bool,
) -> Vec<(usize, usize)> {
    zones
        .iter()
        .enumerate()
        .filter(|(_, zone)| zone.hue_segment_count.map(usize::from) == Some(SEGMENTS))
        .filter(|(_, zone)| is_drawn_so(&zone.hue_positions))
        .filter_map(|(index, zone)| Some((usize::from(zone.hue_segment_index?), index)))
        .filter(|(segment, _)| *segment < SEGMENTS)
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::color::edge::tests::{edge_mapping, frame, gradient, sample};
    use crate::color::ZoneSampler;
    use crate::config::{apply_light_mapping, LightZone};

    /// Channels as the Bridge reports them: (device, segment) in channel order.
    fn installed_layout() -> Vec<LightZone> {
        let channels = [
            ("backlight", 5),
            ("backlight", 6),
            ("strip", 3),
            ("strip", 4),
            ("strip", 5),
            ("backlight", 0),
            ("backlight", 1),
            ("backlight", 2),
            ("backlight", 3),
            ("backlight", 4),
        ];
        (0u8..)
            .zip(channels)
            .map(|(channel, (device, segment))| {
                let mut zone = gradient(channel, device, [0.0, 0.8, 0.0]);
                zone.hue_segment_index = Some(segment);
                zone.hue_positions = match device {
                    "strip" => vec![[1.0, 1.0, 0.0], [-0.9, -1.0, -1.0]],
                    _ => vec![[0.0, 0.8, 0.0]],
                };
                zone
            })
            .collect()
    }

    /// Sunset over blue hills behind black trees; colours as captured from the TV.
    #[test]
    fn black_trees_under_blue_hills_do_not_glow_like_the_sky() {
        let mut zones = installed_layout();
        apply_light_mapping(&mut zones, edge_mapping());
        let mut sampler = ZoneSampler::new(zones, 1.0, false, false, 1.0, 0.02);
        sampler.set_max_color_step(255);
        sampler.set_dark_tint_filter(1.0);
        sampler.set_dark_glow(0.06);
        let picture: Vec<u8> = (0..180 * 320)
            .flat_map(|pixel| match (pixel % 320, pixel / 320) {
                (..160, ..28) | (160.., ..50) => [70, 56, 38, 255],
                (_, ..90) => [16, 21, 24, 255],
                (160.., ..130) => [0, 9, 13, 255],
                _ => [0, 4, 2, 255],
            })
            .collect();
        let (colors, _) = sampler.sample_frame(&picture, 320, 180, false);
        let hills = colors[1].1;
        for channel in [2, 3, 4, 5] {
            let trees = colors[channel].1;
            assert!(trees.b > trees.r, "channel {channel}: {trees:?}");
            assert!(hills.b <= trees.b + 8, "{hills:?} {trees:?}");
        }
    }

    /// Picture spots next to each colour block in the photo of the lights.
    #[test]
    fn each_section_follows_the_picture_beside_it() {
        for (spot, x, y, expected) in [
            ("bottom centre", 0.49, 0.95, 2),
            ("bottom, left of centre", 0.22, 0.95, 3),
            ("bottom, right of centre", 0.77, 0.95, 1),
            ("lower right side", 0.96, 0.75, 1),
            ("right side", 0.96, 0.38, 0),
            ("top right", 0.80, 0.05, 9),
            ("top centre", 0.50, 0.05, 8),
            ("top left", 0.20, 0.05, 7),
            ("left side", 0.04, 0.38, 6),
            ("lower left side", 0.04, 0.75, 5),
        ] {
            let data = frame(|px, py| {
                if (px - x).abs() < 0.04 && (py - y).abs() < 0.08 {
                    [255, 0, 0]
                } else {
                    [0, 0, 200]
                }
            });
            let colors = sample(installed_layout(), edge_mapping(), &data);
            let lit: Vec<usize> = (0..colors.len()).filter(|&id| colors[id].r > 10).collect();
            assert_eq!(lit, [expected], "{spot}");
        }
    }
}
