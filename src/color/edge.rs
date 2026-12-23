//! Screen-edge geometry for gradient lights mounted around the TV.
//!
//! Each attached channel is projected outward from the screen centre onto the picture's
//! perimeter, then owns the stretch up to the midpoint between it and its neighbours.
//! A stretch that turns a corner becomes one region per edge.

use crate::config::LightZone;
use serde::{Deserialize, Serialize};

/// Perimeter length in edge units: top, right, bottom, left, clockwise from top-left.
const PERIMETER: f32 = 4.0;
/// Furthest a channel reaches along the perimeter when it has no close neighbour.
const MAX_REACH: f32 = 0.5;
/// Channels nearer the centre than this fraction of the layout have no meaningful edge.
const MIN_EDGE_DISTANCE: f32 = 0.25;
/// Hue room depth (+1 is the TV wall) from which a gradient light counts as TV-attached.
const TV_WALL_MIN_Y: f32 = 0.5;
const SAME_POSITION: f32 = 0.001;
const MIN_REGION_LENGTH: f32 = 0.02;
/// Weight of the innermost sampled pixels relative to those on the edge itself.
const INNER_WEIGHT: f32 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ScreenEdge {
    Top,
    Right,
    Bottom,
    Left,
}

const EDGES: [ScreenEdge; 4] = [
    ScreenEdge::Top,
    ScreenEdge::Right,
    ScreenEdge::Bottom,
    ScreenEdge::Left,
];

/// A sampled strip along one edge, in normalized active-image coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EdgeRegion {
    pub edge: ScreenEdge,
    pub x_min: f32,
    pub x_max: f32,
    pub y_min: f32,
    pub y_max: f32,
}

impl EdgeRegion {
    /// `from..to` runs clockwise along the edge.
    fn new(edge: ScreenEdge, from: f32, to: f32, width: f32) -> Self {
        let (x_min, x_max, y_min, y_max) = match edge {
            ScreenEdge::Top => (from, to, 0.0, width),
            ScreenEdge::Right => (1.0 - width, 1.0, from, to),
            ScreenEdge::Bottom => (1.0 - to, 1.0 - from, 1.0 - width, 1.0),
            ScreenEdge::Left => (0.0, width, 1.0 - to, 1.0 - from),
        };
        Self {
            edge,
            x_min,
            x_max,
            y_min,
            y_max,
        }
    }

    /// Weight for a point in active-image coordinates: 1 on the edge, falling linearly inward.
    pub(crate) fn weight(&self, x: f32, y: f32) -> f32 {
        let inward = match self.edge {
            ScreenEdge::Top => y / self.y_max,
            ScreenEdge::Right => (1.0 - x) / (1.0 - self.x_min),
            ScreenEdge::Bottom => (1.0 - y) / (1.0 - self.y_min),
            ScreenEdge::Left => x / self.x_max,
        };
        1.0 - (1.0 - INNER_WEIGHT) * inward.clamp(0.0, 1.0)
    }
}

/// Where each segment of a folded strip starts along the bottom edge, from the right.
/// The end segments are half-length and mostly overhang the TV, so they get the corners.
const FOLDED_CUTS: [f32; 8] = [0.0, 0.07, 0.14, 0.36, 0.64, 0.86, 0.93, 1.0];
/// Perimeter coordinate of the middle of the bottom edge.
const BOTTOM_CENTRE: f32 = 2.5;

/// Give every TV-attached gradient channel its share of the picture's perimeter.
/// Other lights keep the geometry they already have.
pub(crate) fn assign_edge_regions(zones: &mut [LightZone], width: f32) {
    let has_folded_strip = assign_folded_strip(zones, width);
    let (below, attached): (Vec<_>, Vec<_>) = zones
        .iter()
        .enumerate()
        .filter(|(_, zone)| !is_folded_strip(&zone.hue_positions))
        .filter_map(|(index, zone)| Some((index, attached_position(zone)?)))
        .partition(|(index, _)| is_strip_below_screen(&zones[*index]));
    assign_bottom_edge(zones, below, width);
    let extent = |axis: usize| {
        attached
            .iter()
            .map(|(_, position)| position[axis].abs())
            .fold(0.0_f32, f32::max)
    };
    let (extent_x, extent_z) = (extent(0), extent(2));
    let placed: Vec<(usize, f32)> = attached
        .iter()
        .filter_map(|&(index, [x, _, z])| {
            Some((
                index,
                perimeter_point(ratio(x, extent_x), ratio(z, extent_z))?,
            ))
        })
        .collect();
    let mut points: Vec<f32> = placed.iter().map(|(_, point)| *point).collect();
    if has_folded_strip {
        points.push(BOTTOM_CENTRE);
    }
    for (index, point) in placed {
        let regions = regions_between(
            point - reach(point, &points, -1.0),
            point + reach(point, &points, 1.0),
            width,
        );
        zones[index].set_edge_regions(regions);
    }
}

/// A straight strip under the TV usually overhangs both sides, so its outer channels light
/// more wall than their Hue position suggests. Share the bottom edge evenly between them.
fn assign_bottom_edge(zones: &mut [LightZone], mut strip: Vec<(usize, [f32; 3])>, width: f32) {
    strip.sort_by(|(_, a), (_, b)| b[0].total_cmp(&a[0]));
    let share = 1.0 / strip.len().max(1) as f32;
    for (order, (index, _)) in strip.into_iter().enumerate() {
        let from = order as f32 * share;
        let region = EdgeRegion::new(ScreenEdge::Bottom, from, from + share, width);
        zones[index].set_edge_regions(vec![region]);
    }
}

/// The Bridge merges segments that land in the same coarse room cell, which leaves a level
/// strip under the TV with three channels. Drawn from the right of the TV wall to the far
/// left floor, it keeps five. The drawing is only a code: the strip itself is level.
pub(crate) fn is_folded_strip(positions: &[[f32; 3]]) -> bool {
    match positions {
        [start, end] => {
            start[0] > MIN_EDGE_DISTANCE
                && end[0] < -MIN_EDGE_DISTANCE
                && start[1] >= TV_WALL_MIN_Y
                && end[1] <= -TV_WALL_MIN_Y
                && end[2] < 0.0
        }
        _ => false,
    }
}

/// Lays a folded strip's channels along the bottom edge by segment; returns whether any exist.
fn assign_folded_strip(zones: &mut [LightZone], width: f32) -> bool {
    let mut strip: Vec<(usize, usize)> = zones
        .iter()
        .enumerate()
        .filter(|(_, zone)| is_folded_strip(&zone.hue_positions))
        .filter_map(|(index, zone)| Some((usize::from(zone.hue_segment_index?), index)))
        .filter(|(segment, _)| segment + 1 < FOLDED_CUTS.len())
        .collect();
    strip.sort_unstable();
    for (order, &(segment, index)) in strip.iter().enumerate() {
        let next = strip
            .get(order + 1)
            .map_or(FOLDED_CUTS.len() - 1, |(segment, _)| *segment);
        let region = EdgeRegion::new(
            ScreenEdge::Bottom,
            FOLDED_CUTS[segment],
            FOLDED_CUTS[next],
            width,
        );
        zones[index].set_edge_regions(vec![region]);
    }
    !strip.is_empty()
}

/// Placed in the Hue app as a level line below the middle of the screen.
fn is_strip_below_screen(zone: &LightZone) -> bool {
    match zone.hue_positions.as_slice() {
        [start, end] => {
            start[2] < 0.0
                && (start[2] - end[2]).abs() < SAME_POSITION
                && (start[0] - end[0]).abs() > MIN_EDGE_DISTANCE
        }
        _ => false,
    }
}

fn attached_position(zone: &LightZone) -> Option<[f32; 3]> {
    let is_gradient = zone.hue_device_id.is_some() && zone.hue_segment_count > Some(1);
    zone.hue_channel_position
        .filter(|position| is_gradient && position[1] >= TV_WALL_MIN_Y)
}

fn ratio(value: f32, extent: f32) -> f32 {
    if extent > SAME_POSITION {
        value / extent
    } else {
        0.0
    }
}

/// Clockwise perimeter coordinate; `u` runs left to right and `v` bottom to top, both -1..1.
fn perimeter_point(u: f32, v: f32) -> Option<f32> {
    let distance = u.abs().max(v.abs());
    if distance < MIN_EDGE_DISTANCE {
        return None;
    }
    let along = |value: f32| (value / distance + 1.0) * 0.5;
    let point = if v.abs() >= u.abs() {
        if v > 0.0 {
            along(u)
        } else {
            2.0 + along(-u)
        }
    } else if u > 0.0 {
        1.0 + along(-v)
    } else {
        3.0 + along(v)
    };
    Some(point.rem_euclid(PERIMETER))
}

/// Half the gap to the nearest different channel in one direction.
fn reach(point: f32, points: &[f32], direction: f32) -> f32 {
    points
        .iter()
        .map(|other| ((other - point) * direction).rem_euclid(PERIMETER))
        .filter(|gap| (SAME_POSITION..=PERIMETER - SAME_POSITION).contains(gap))
        .fold(MAX_REACH, |nearest, gap| nearest.min(gap * 0.5))
}

fn regions_between(start: f32, end: f32, width: f32) -> Vec<EdgeRegion> {
    let mut regions = Vec::new();
    let mut corner = start.floor();
    while corner < end {
        let from = (start - corner).max(0.0);
        let to = (end - corner).min(1.0);
        if to - from >= MIN_REGION_LENGTH {
            let edge = EDGES[corner.rem_euclid(PERIMETER) as usize];
            regions.push(EdgeRegion::new(edge, from, to, width));
        }
        corner += 1.0;
    }
    regions
}

#[cfg(test)]
mod tests {
    use super::ScreenEdge;
    use crate::color::zones::RgbColor;
    use crate::color::ZoneSampler;
    use crate::config::{apply_light_mapping, HueMapping, LightMapping, LightZone};

    const WIDTH: usize = 320;
    const HEIGHT: usize = 180;
    const BLACK: [u8; 3] = [0, 0, 0];
    const RED: [u8; 3] = [200, 0, 0];
    const GREEN: [u8; 3] = [0, 200, 0];
    const BLUE: [u8; 3] = [0, 0, 200];
    const WHITE: [u8; 3] = [255, 255, 255];

    fn gradient(channel_id: u8, device: &str, position: [f32; 3]) -> LightZone {
        let mut zone = LightZone::from_3d_position(channel_id, device, position);
        zone.hue_device_id = Some(device.into());
        zone.hue_segment_index = Some(channel_id);
        zone.hue_segment_count = Some(7);
        zone
    }

    /// Two gradient strips sharing one 3 × 3 "screen" layout, bottom row listed right to left.
    fn screen_layout() -> Vec<LightZone> {
        vec![
            gradient(0, "strip", [0.4, 0.8, -0.4]),
            gradient(1, "strip", [0.0, 0.8, -0.4]),
            gradient(2, "strip", [-0.4, 0.8, -0.4]),
            gradient(3, "backlight", [-0.4, 0.8, 0.0]),
            gradient(4, "backlight", [-0.4, 0.8, 0.4]),
            gradient(5, "backlight", [0.0, 0.8, 0.4]),
            gradient(6, "backlight", [0.4, 0.8, 0.4]),
            gradient(7, "backlight", [0.4, 0.8, 0.0]),
        ]
    }

    /// The same layout with the strip drawn as a line under the screen, as Hue reports it.
    fn strip_below_layout() -> Vec<LightZone> {
        let mut zones = screen_layout();
        for zone in &mut zones[..3] {
            zone.hue_positions = vec![[1.0, 1.0, -0.6], [-1.0, 1.0, -0.6]];
        }
        zones
    }

    #[test]
    fn a_strip_below_the_screen_shares_the_bottom_edge_evenly() {
        let mut zones = strip_below_layout();
        apply_light_mapping(&mut zones, edge_mapping());
        for (channel, left) in [(0, 2.0 / 3.0), (1, 1.0 / 3.0), (2, 0.0)] {
            let [region] = zones[channel].edge_regions[..] else {
                panic!("channel {channel}: {:?}", zones[channel].edge_regions);
            };
            assert_eq!(region.edge, ScreenEdge::Bottom);
            assert!((region.x_min - left).abs() < 0.001, "{region:?}");
            assert!(
                (region.x_max - left - 1.0 / 3.0).abs() < 0.001,
                "{region:?}"
            );
        }
        for (channel, edge) in [(3, ScreenEdge::Left), (7, ScreenEdge::Right)] {
            let [side] = zones[channel].edge_regions[..] else {
                panic!("channel {channel}: {:?}", zones[channel].edge_regions);
            };
            assert_eq!(side.edge, edge);
            assert!(
                side.y_max > 0.999,
                "the side reaches the lower corner: {side:?}"
            );
        }
    }

    /// The strip drawn as a diagonal so the Bridge keeps five of its sections apart.
    fn folded_layout() -> Vec<LightZone> {
        let mut zones = vec![
            gradient(0, "backlight", [0.4, 0.8, 0.0]),
            gradient(1, "backlight", [0.4, 0.8, -0.4]),
            gradient(2, "strip", [0.0, 0.8, -0.4]),
            gradient(3, "strip", [0.0, -0.8, 0.0]),
            gradient(4, "strip", [-0.8, -0.8, 0.0]),
            gradient(5, "backlight", [-0.4, 0.8, -0.4]),
            gradient(6, "backlight", [-0.4, 0.8, 0.0]),
            gradient(7, "backlight", [-0.4, 0.8, 0.4]),
            gradient(8, "backlight", [0.0, 0.8, 0.4]),
            gradient(9, "backlight", [0.4, 0.8, 0.4]),
        ];
        for (channel, segment) in [(2, 3), (3, 4), (4, 5)] {
            zones[channel].hue_segment_index = Some(segment);
            zones[channel].hue_positions = vec![[1.0, 1.0, 0.0], [-0.9, -1.0, -1.0]];
        }
        zones
    }

    #[test]
    fn a_folded_strip_follows_the_bottom_edge_from_right_to_left() {
        for (left, right, expected) in [
            (0.45, 0.55, vec![2]),
            (0.27, 0.33, vec![3]),
            (0.0, 0.04, vec![4, 5]),
            (0.77, 0.88, vec![1]),
        ] {
            let data = frame(|x, y| {
                if y > 0.9 && y < 0.98 && (left..right).contains(&x) {
                    RED
                } else {
                    BLUE
                }
            });
            let lit: Vec<usize> = sample(folded_layout(), edge_mapping(), &data)
                .iter()
                .enumerate()
                .filter(|(_, color)| color.r > 10)
                .map(|(channel, _)| channel)
                .collect();
            assert_eq!(lit, expected, "{left}..{right}");
        }
    }

    fn edge_mapping() -> LightMapping {
        LightMapping {
            mode: HueMapping::ScreenEdge,
            edge_width: 0.12,
            depth_influence: 0.5,
        }
    }

    fn frame(pixel: impl Fn(f32, f32) -> [u8; 3]) -> Vec<u8> {
        let mut data = Vec::with_capacity(WIDTH * HEIGHT * 4);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let [r, g, b] = pixel(
                    (x as f32 + 0.5) / WIDTH as f32,
                    (y as f32 + 0.5) / HEIGHT as f32,
                );
                data.extend_from_slice(&[r, g, b, 255]);
            }
        }
        data
    }

    fn sample(mut zones: Vec<LightZone>, mapping: LightMapping, data: &[u8]) -> Vec<RgbColor> {
        apply_light_mapping(&mut zones, mapping);
        let ids: Vec<u8> = zones.iter().map(|zone| zone.channel_id).collect();
        let mut sampler = ZoneSampler::new(zones, 1.0, false, true, 1.0, 0.0);
        sampler.set_peak_weight(0.0);
        sampler.set_max_color_step(255);
        let (colors, _) = sampler.sample_frame(data, WIDTH as u32, HEIGHT as u32, false);
        assert_eq!(colors.iter().map(|(id, _)| *id).collect::<Vec<_>>(), ids);
        colors.into_iter().map(|(_, color)| color).collect()
    }

    #[test]
    fn each_coloured_edge_lights_only_the_channels_on_that_side() {
        for (name, pixel, expected) in [
            (
                "left",
                (|x, _| if x < 0.04 { WHITE } else { BLACK }) as fn(f32, f32) -> [u8; 3],
                vec![2, 3, 4],
            ),
            (
                "right",
                |x, _| if x > 0.96 { WHITE } else { BLACK },
                vec![0, 6, 7],
            ),
            (
                "top",
                |_, y| if y < 0.04 { WHITE } else { BLACK },
                vec![4, 5, 6],
            ),
            (
                "bottom",
                |_, y| if y > 0.96 { WHITE } else { BLACK },
                vec![0, 1, 2],
            ),
        ] {
            let mut mapping = edge_mapping();
            mapping.edge_width = 0.05;
            // A lit edge must not be cropped away as a bar, so compare without detection.
            let mut zones = screen_layout();
            apply_light_mapping(&mut zones, mapping);
            let mut sampler = ZoneSampler::new(zones, 1.0, false, false, 1.0, 0.0);
            sampler.set_peak_weight(0.0);
            sampler.set_max_color_step(255);
            let (colors, _) =
                sampler.sample_frame(&frame(pixel), WIDTH as u32, HEIGHT as u32, false);
            let colors: Vec<_> = colors.into_iter().map(|(_, color)| color).collect();
            let bright: Vec<usize> = (0..8).filter(|&i| colors[i].r > 80).collect();
            assert_eq!(bright, expected, "{name}: {colors:?}");
        }
    }

    #[test]
    fn a_bright_centre_never_reaches_edge_channels() {
        let data = frame(|x, y| {
            if (0.15..0.85).contains(&x) && (0.15..0.85).contains(&y) {
                WHITE
            } else {
                BLACK
            }
        });
        let mut zones = screen_layout();
        apply_light_mapping(&mut zones, edge_mapping());
        let mut sampler = ZoneSampler::new(zones, 1.0, false, false, 1.0, 0.0);
        let (colors, _) = sampler.sample_frame(&data, WIDTH as u32, HEIGHT as u32, false);
        assert!(colors
            .iter()
            .all(|(_, color)| *color == RgbColor::new(0, 0, 0)));
    }

    #[test]
    fn colours_along_one_edge_reach_the_matching_segments() {
        let colors = sample(
            screen_layout(),
            edge_mapping(),
            &frame(|x, _| match x {
                x if x < 0.25 => RED,
                x if x < 0.75 => GREEN,
                _ => BLUE,
            }),
        );
        for (channel, expected) in [
            (4, RED),
            (5, GREEN),
            (6, BLUE),
            (2, RED),
            (1, GREEN),
            (0, BLUE),
            (3, RED),
            (7, BLUE),
        ] {
            let [r, g, b] = expected;
            assert_eq!(colors[channel], RgbColor::new(r, g, b), "channel {channel}");
        }
    }

    #[test]
    fn corners_mix_both_adjacent_edges_about_equally() {
        // Top edge red, left edge blue: the shared corner square is the only ambiguity.
        let colors = sample(
            screen_layout(),
            edge_mapping(),
            &frame(|x, y| if y < x { RED } else { BLUE }),
        );
        let corner = colors[4];
        assert!(corner.r > 70 && corner.b > 70, "{corner:?}");
        assert!(corner.r.abs_diff(corner.b) < 30, "{corner:?}");
        assert_eq!(colors[5].b, 0);
        assert_eq!(colors[3].r, 0);
    }

    #[test]
    fn pixels_on_the_edge_outweigh_pixels_further_in() {
        let colors = sample(
            screen_layout(),
            edge_mapping(),
            &frame(|x, _| if x < 0.06 { RED } else { BLUE }),
        );
        assert!(colors[3].r > colors[3].b + 40, "{:?}", colors[3]);
    }

    #[test]
    fn top_and_bottom_channels_follow_the_picture_inside_letterbox_bars() {
        let data = frame(|_, y| match y {
            y if !(0.128..0.872).contains(&y) => BLACK,
            y if y < 0.24 => RED,
            y if y > 0.76 => BLUE,
            _ => GREEN,
        });
        let colors = sample(screen_layout(), edge_mapping(), &data);
        assert!(colors[5].r > 190 && colors[5].g < 5, "{:?}", colors[5]);
        assert!(colors[1].b > 190 && colors[1].g < 5, "{:?}", colors[1]);
    }

    #[test]
    fn room_lights_and_other_gradient_lights_keep_room_projection() {
        let mut bulb = gradient(8, "bulb", [-0.9, 0.9, 0.0]);
        bulb.hue_segment_count = Some(1);
        let rear = gradient(9, "rear lamp", [-0.9, -0.8, 0.0]);
        let mut manual = gradient(10, "manual", [0.0; 3]);
        manual.hue_channel_position = None;
        let mut zones = screen_layout();
        zones.extend([bulb, rear, manual]);
        let mut room = zones.clone();
        apply_light_mapping(&mut zones, edge_mapping());
        apply_light_mapping(
            &mut room,
            LightMapping {
                mode: HueMapping::Room,
                ..edge_mapping()
            },
        );
        for (edge, room) in zones[8..].iter().zip(&room[8..]) {
            assert!(edge.edge_regions.is_empty(), "{}", edge.name);
            assert_eq!(
                [edge.x_min, edge.x_max, edge.y_min, edge.y_max],
                [room.x_min, room.x_max, room.y_min, room.y_max]
            );
        }
        assert!(zones[..8].iter().all(|zone| !zone.edge_regions.is_empty()));
    }

    #[test]
    fn switching_back_to_room_restores_the_original_geometry_and_identity() {
        let mut zones = screen_layout();
        let room = LightMapping {
            mode: HueMapping::Room,
            ..edge_mapping()
        };
        apply_light_mapping(&mut zones, room);
        let original = serde_json::to_value(&zones).unwrap();
        apply_light_mapping(&mut zones, edge_mapping());
        assert_ne!(serde_json::to_value(&zones).unwrap(), original);
        apply_light_mapping(&mut zones, room);
        assert_eq!(serde_json::to_value(&zones).unwrap(), original);
    }

    #[test]
    fn a_backlight_without_a_bottom_strip_keeps_its_side_channels_on_the_sides() {
        let mut zones = screen_layout().split_off(3);
        apply_light_mapping(&mut zones, edge_mapping());
        let data = frame(|x, y| match (x, y) {
            (x, y) if x < 0.12 && (0.3..0.7).contains(&y) => RED,
            _ => BLUE,
        });
        let colors = sample(zones, edge_mapping(), &data);
        let red: Vec<usize> = (0..5).filter(|&index| colors[index].r > 0).collect();
        assert_eq!(red, vec![0], "{colors:?}");
    }

    #[test]
    fn a_wider_edge_reaches_further_into_the_picture() {
        let data = frame(|x, _| {
            if (0.15..0.2).contains(&x) {
                WHITE
            } else {
                BLACK
            }
        });
        let narrow = sample(screen_layout(), edge_mapping(), &data)[3];
        let wide = sample(
            screen_layout(),
            LightMapping {
                edge_width: 0.25,
                ..edge_mapping()
            },
            &data,
        )[3];
        assert_eq!(narrow, RgbColor::new(0, 0, 0));
        assert!(wide.r > 0);
    }
}
