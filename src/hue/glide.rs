//! Moves Hue output from one result to the next in small steps instead of one jump.

use super::stream::HueColorSpace;
use std::time::{Duration, Instant};

const COLOR_SPACE_OFFSET: usize = 14;
const V2_HEADER: usize = 16 + 36;
/// Channel id followed by three big-endian 16-bit components.
const CHANNEL_SIZE: usize = 7;

/// A packet to reach, and the one the lights were showing when it arrived.
pub(crate) struct Glide {
    from: Vec<u8>,
    to: Vec<u8>,
    started: Instant,
    duration: Duration,
}

impl Glide {
    /// A zero `duration` shows `to` unchanged straight away.
    pub fn new(previous: Option<&Self>, to: &[u8], now: Instant, duration: Duration) -> Self {
        let from = match previous {
            Some(glide) if !duration.is_zero() => glide.packet_at(now),
            _ => to.to_vec(),
        };
        Self {
            from,
            to: to.to_vec(),
            started: now,
            duration,
        }
    }

    pub fn packet_at(&self, now: Instant) -> Vec<u8> {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= self.duration || !same_layout(&self.from, &self.to) {
            return self.to.clone();
        }
        let progress = elapsed.as_secs_f32() / self.duration.as_secs_f32();
        let is_xy = self.to[COLOR_SPACE_OFFSET] == HueColorSpace::XyBrightness as u8;
        let mut packet = self.to.clone();
        let channels = packet[V2_HEADER..].as_chunks_mut::<CHANNEL_SIZE>().0;
        let sources = self.from[V2_HEADER..].as_chunks::<CHANNEL_SIZE>().0;
        for (channel, source) in channels.iter_mut().zip(sources) {
            let color = blend(components(source), components(channel), progress, is_xy);
            let values = channel[1..].as_chunks_mut::<2>().0;
            for (bytes, value) in values.iter_mut().zip(color) {
                *bytes = value.to_be_bytes();
            }
        }
        packet
    }
}

/// Only packets for the same channels in the same colour space can be mixed.
fn same_layout(a: &[u8], b: &[u8]) -> bool {
    let channel_ids = |packet: &[u8]| -> Vec<u8> {
        packet[V2_HEADER..]
            .chunks(CHANNEL_SIZE)
            .map(|channel| channel[0])
            .collect()
    };
    a.len() == b.len()
        && a.len() > V2_HEADER
        && a[COLOR_SPACE_OFFSET] == b[COLOR_SPACE_OFFSET]
        && a[16..V2_HEADER] == b[16..V2_HEADER]
        && channel_ids(a) == channel_ids(b)
}

fn components(channel: &[u8]) -> [u16; 3] {
    [1, 3, 5].map(|offset| u16::from_be_bytes([channel[offset], channel[offset + 1]]))
}

fn blend(mut from: [u16; 3], mut to: [u16; 3], progress: f32, is_xy: bool) -> [u16; 3] {
    // Black has no hue of its own, so only brightness moves when fading to or from it.
    if is_xy && from[2] == 0 {
        (from[0], from[1]) = (to[0], to[1]);
    } else if is_xy && to[2] == 0 {
        (to[0], to[1]) = (from[0], from[1]);
    }
    std::array::from_fn(|index| {
        let (start, end) = (f32::from(from[index]), f32::from(to[index]));
        (start + (end - start) * progress).round() as u16
    })
}

#[cfg(test)]
mod tests {
    use super::super::stream::HueStreamPacketBuilder;
    use super::*;

    const AREA: &str = "12345678-1234-1234-1234-123456789abc";
    const STEP: Duration = Duration::from_millis(40);

    fn packet(is_xy: bool, channels: &[(u8, (u16, u16, u16))]) -> Vec<u8> {
        let mut builder = HueStreamPacketBuilder::new(Some(AREA.into()));
        if is_xy {
            builder.build_xy_packet(channels)
        } else {
            builder.build_rgb_packet(channels)
        }
    }

    /// Colour of each channel, `millis` after the second packet arrived.
    fn shown(from: &[u8], to: &[u8], millis: u64) -> Vec<[u16; 3]> {
        let now = Instant::now();
        let first = Glide::new(None, from, now, STEP);
        let glide = Glide::new(Some(&first), to, now + STEP, STEP);
        glide.packet_at(now + STEP + Duration::from_millis(millis))[V2_HEADER..]
            .chunks_exact(CHANNEL_SIZE)
            .map(components)
            .collect()
    }

    #[test]
    fn colours_move_evenly_and_arrive_exactly() {
        let from = packet(false, &[(0, (0, 40000, 1000)), (4, (500, 500, 500))]);
        let to = packet(false, &[(0, (20000, 0, 1000)), (4, (500, 500, 700))]);
        assert_eq!(shown(&from, &to, 0)[0], [0, 40000, 1000]);
        assert_eq!(shown(&from, &to, 10)[0], [5000, 30000, 1000]);
        assert_eq!(shown(&from, &to, 20)[1], [500, 500, 600]);
        assert_eq!(shown(&from, &to, 40)[0], [20000, 0, 1000]);
        assert_eq!(shown(&from, &to, 900)[0], [20000, 0, 1000]);
    }

    #[test]
    fn a_new_result_continues_from_the_colour_on_the_lights() {
        let now = Instant::now();
        let at = |millis| now + Duration::from_millis(millis);
        let level = |value| packet(false, &[(0, (value, value, value))]);
        let first = Glide::new(None, &level(0), now, STEP);
        let second = Glide::new(Some(&first), &level(1000), at(40), STEP);
        let third = Glide::new(Some(&second), &level(0), at(60), STEP);
        assert_eq!(components(&third.packet_at(at(60))[V2_HEADER..]), [500; 3]);
        assert_eq!(components(&third.packet_at(at(80))[V2_HEADER..]), [250; 3]);
    }

    #[test]
    fn fading_to_or_from_black_keeps_the_hue_in_xy_mode() {
        let black = packet(true, &[(0, (0, 0, 0))]);
        let red = packet(true, &[(0, (45000, 20000, 8000))]);
        assert_eq!(shown(&black, &red, 20)[0], [45000, 20000, 4000]);
        assert_eq!(shown(&red, &black, 20)[0], [45000, 20000, 4000]);
        assert_eq!(shown(&red, &black, 40)[0], [0, 0, 0]);
    }

    #[test]
    fn a_different_layout_or_colour_mode_is_shown_straight_away() {
        let old = packet(false, &[(0, (0, 0, 0))]);
        for new in [
            packet(false, &[(1, (900, 900, 900))]),
            packet(true, &[(0, (900, 900, 900))]),
            packet(false, &[(0, (900, 900, 900)), (1, (900, 900, 900))]),
        ] {
            assert_eq!(shown(&old, &new, 0)[0], [900; 3]);
        }
    }

    #[test]
    fn without_a_duration_packets_pass_through_untouched() {
        let now = Instant::now();
        let first = Glide::new(None, &[1, 2, 3], now, Duration::ZERO);
        let second = Glide::new(Some(&first), &[4, 5], now, Duration::ZERO);
        assert_eq!(second.packet_at(now), [4, 5]);
    }
}
