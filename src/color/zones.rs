use crate::color::active_image::ActiveImageTracker;
use crate::color::edge::EdgeRegion;
use crate::color::gamut::{rgb_to_xy_brightness, HueGamut};
use crate::color::sampling::RegionSample;
use crate::color::{edge, near_black, overlay, response};
use crate::config::{apply_light_mapping, LightMapping, LightZone};
use palette::{FromColor, Hsv, Mix, Srgb};

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub(crate) const REFERENCE_FRAME: Duration = Duration::from_nanos(33_333_333);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RgbColor {
    #[schema(minimum = 0, maximum = 255)]
    pub r: u8,
    #[schema(minimum = 0, maximum = 255)]
    pub g: u8,
    #[schema(minimum = 0, maximum = 255)]
    pub b: u8,
}

impl RgbColor {
    pub fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Convert to 16-bit RGB values (0..65535) for Hue Entertainment protocol
    pub fn to_u16(self) -> (u16, u16, u16) {
        (
            ((self.r as u16) << 8) | (self.r as u16),
            ((self.g as u16) << 8) | (self.g as u16),
            ((self.b as u16) << 8) | (self.b as u16),
        )
    }

    /// Relative perceptual luminance in range [0.0, 1.0] (Rec. 709 coefficients)
    pub fn luminance(self) -> f32 {
        0.2126 * (self.r as f32 / 255.0)
            + 0.7152 * (self.g as f32 / 255.0)
            + 0.0722 * (self.b as f32 / 255.0)
    }

    /// Chroma saturation in range [0.0, 1.0]
    pub fn saturation(self) -> f32 {
        let max = self.r.max(self.g).max(self.b) as f32 / 255.0;
        let min = self.r.min(self.g).min(self.b) as f32 / 255.0;
        if max <= 0.001 {
            0.0
        } else {
            (max - min) / max
        }
    }

    pub fn scale(self, multiplier: f32) -> Self {
        Self::new(
            (self.r as f32 * multiplier).clamp(0.0, 255.0) as u8,
            (self.g as f32 * multiplier).clamp(0.0, 255.0) as u8,
            (self.b as f32 * multiplier).clamp(0.0, 255.0) as u8,
        )
    }

    /// Color difference metric (Euclidean distance in normalized RGB, range 0.0 to ~1.73)
    pub fn delta(self, other: RgbColor) -> f32 {
        let dr = (self.r as f32 - other.r as f32) / 255.0;
        let dg = (self.g as f32 - other.g as f32) / 255.0;
        let db = (self.b as f32 - other.b as f32) / 255.0;
        (dr * dr + dg * dg + db * db).sqrt()
    }
}

/// Fractional RGB in the existing encoded 0..255 domain; not HDR or linear light.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FloatColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl From<RgbColor> for FloatColor {
    fn from(color: RgbColor) -> Self {
        Self::new(color.r as f32, color.g as f32, color.b as f32)
    }
}

impl FloatColor {
    pub fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b }
    }

    pub fn to_rgb(self) -> RgbColor {
        RgbColor::new(
            self.r.round().clamp(0.0, 255.0) as u8,
            self.g.round().clamp(0.0, 255.0) as u8,
            self.b.round().clamp(0.0, 255.0) as u8,
        )
    }

    /// Hue Entertainment RGB without rounding to 8-bit steps. Light that would round to
    /// zero is off, so a fade to black finishes instead of leaving a faint glow.
    pub fn to_u16(self) -> (u16, u16, u16) {
        if self.to_rgb() == RgbColor::new(0, 0, 0) {
            return (0, 0, 0);
        }
        let encode = |level: f32| (level * 257.0).round().clamp(0.0, 65535.0) as u16;
        (encode(self.r), encode(self.g), encode(self.b))
    }

    /// CIE 1931 xy and brightness for Hue Entertainment, clamped to the lamp gamut.
    pub fn to_xy_u16(self, gamut: HueGamut) -> (u16, u16, u16) {
        let lit = if self.to_rgb() == RgbColor::new(0, 0, 0) {
            FloatColor::default()
        } else {
            self
        };
        let level = |value: f32| f64::from(value.clamp(0.0, 255.0));
        let xy = rgb_to_xy_brightness(level(lit.r), level(lit.g), level(lit.b), gamut);
        let encode = |value: f64| (value * 65535.0).clamp(0.0, 65535.0).round() as u16;
        (encode(xy.x), encode(xy.y), encode(xy.brightness))
    }

    pub fn luminance(self) -> f32 {
        (0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b) / 255.0
    }

    pub fn scale(self, multiplier: f32) -> Self {
        Self::new(
            self.r * multiplier,
            self.g * multiplier,
            self.b * multiplier,
        )
    }

    pub fn lerp(self, target: FloatColor, alpha: f32) -> Self {
        if alpha == 0.0 {
            return self;
        }
        if alpha == 1.0 {
            return target;
        }
        Self::from_encoded(self.encoded_rgb().mix(target.encoded_rgb(), alpha))
    }

    /// Legacy midtone lift; capture transfer and HDR metadata are unavailable here.
    pub fn tone_map_hdr(self) -> Self {
        let r_f = self.r / 255.0;
        let g_f = self.g / 255.0;
        let b_f = self.b / 255.0;

        let r_tm = (r_f / (r_f + 0.25) * 1.25).clamp(0.0, 1.0);
        let g_tm = (g_f / (g_f + 0.25) * 1.25).clamp(0.0, 1.0);
        let b_tm = (b_f / (b_f + 0.25) * 1.25).clamp(0.0, 1.0);

        Self {
            r: r_tm * 255.0,
            g: g_tm * 255.0,
            b: b_tm * 255.0,
        }
    }

    /// OLED near-black noise gate: clamps low-level compression noise (< 2% luminance) to absolute 0
    pub fn apply_noise_gate(self, threshold: f32) -> Self {
        let lum = self.luminance();
        if lum <= threshold {
            Self::default()
        } else {
            // Smoothly taper off between threshold and 2 * threshold
            let ramp = ((lum - threshold) / threshold).clamp(0.0, 1.0);
            Self::new(self.r * ramp, self.g * ramp, self.b * ramp)
        }
    }

    /// Keep the established encoded RGB domain; conversion does not imply capture metadata.
    fn encoded_rgb(self) -> Srgb<f32> {
        Srgb::new(self.r / 255.0, self.g / 255.0, self.b / 255.0)
    }

    fn from_encoded(rgb: Srgb<f32>) -> Self {
        Self::new(
            rgb.red.clamp(0.0, 1.0) * 255.0,
            rgb.green.clamp(0.0, 1.0) * 255.0,
            rgb.blue.clamp(0.0, 1.0) * 255.0,
        )
    }

    /// Preserve the existing multiplicative HSV saturation control, not Palette's additive one.
    pub fn boost_saturation(self, boost: f32) -> Self {
        if boost == 1.0 {
            return self;
        }
        let mut hsv = Hsv::from_color(self.encoded_rgb());
        hsv.saturation = (hsv.saturation * boost).clamp(0.0, 1.0);
        Self::from_encoded(Srgb::from_color(hsv))
    }

    /// Applies gamma contrast expansion: C_out = C_in^gamma
    pub fn apply_gamma(self, gamma: f32) -> Self {
        if (gamma - 1.0).abs() < 0.01 {
            return self;
        }
        let r_f = (self.r / 255.0).powf(gamma).clamp(0.0, 1.0);
        let g_f = (self.g / 255.0).powf(gamma).clamp(0.0, 1.0);
        let b_f = (self.b / 255.0).powf(gamma).clamp(0.0, 1.0);
        Self::new(r_f * 255.0, g_f * 255.0, b_f * 255.0)
    }
}

#[derive(Clone)]
pub struct ColorProcessor {
    rise: f32,
    fall: f32,
    hdr_tone_mapping: bool,
    saturation_boost: f32,
    noise_gate_threshold: f32,
    peak_weight: f32,
    gamma: f32,
    max_color_step: u8,
    strict_blackout: bool,
    spatial_blend: f32,
    room_response: bool,
    dark_tint_filter: f32,
    adaptive_response: f32,
    dark_glow: f32,
    surroundings: near_black::Surroundings,
}

impl ColorProcessor {
    pub fn new(
        smoothing: f32,
        hdr_tone_mapping: bool,
        saturation_boost: f32,
        noise_gate_threshold: f32,
    ) -> Self {
        Self {
            rise: smoothing,
            fall: smoothing,
            hdr_tone_mapping,
            saturation_boost,
            noise_gate_threshold,
            peak_weight: 0.35,
            gamma: 1.0,
            max_color_step: 12,
            strict_blackout: false,
            spatial_blend: 0.0,
            room_response: false,
            dark_tint_filter: 0.0,
            adaptive_response: 0.0,
            dark_glow: 0.0,
            surroundings: Default::default(),
        }
    }

    pub fn set_spatial_blend(&mut self, strength: f32) {
        self.spatial_blend = strength.clamp(0.0, 0.5);
    }

    /// Blend nearby screen regions without assuming channel IDs are spatially ordered.
    /// Keep black regions off, and keep the temporal state independent of this spatial pass.
    pub fn blend_spatial(&self, colors: &mut [FloatColor], center: impl Fn(usize) -> (f32, f32)) {
        if self.spatial_blend == 0.0 {
            return;
        }
        // ponytail: O(n²) over small light sets; cache neighbour weights if profiling warrants it.
        let original = colors.to_vec();
        for (i, color) in colors.iter_mut().enumerate() {
            if *color == FloatColor::default() {
                continue;
            }
            let (x, y) = center(i);
            let mut sum = FloatColor::default();
            let mut total = 0.0;
            for (j, neighbour) in original.iter().enumerate() {
                if i == j {
                    continue;
                }
                let (nx, ny) = center(j);
                let distance = ((x - nx).powi(2) + (y - ny).powi(2)).sqrt();
                let weight = (1.0 - distance / 0.35).max(0.0).powi(2);
                sum.r += neighbour.r * weight;
                sum.g += neighbour.g * weight;
                sum.b += neighbour.b * weight;
                total += weight;
            }
            if total > 0.0 {
                *color = color.lerp(sum.scale(1.0 / total), self.spatial_blend);
            }
        }
    }

    fn for_room(&self) -> Self {
        Self {
            room_response: true,
            ..self.clone()
        }
    }

    pub fn sample_weight(&self, saturation: f32) -> f32 {
        1.0 + self.saturation_boost * saturation * saturation
    }

    pub fn set_smoothing(&mut self, factor: f32) {
        let factor = factor.clamp(0.05, 1.0);
        self.rise = factor;
        self.fall = factor;
    }

    pub fn set_temporal_response(&mut self, rise: f32, fall: f32) {
        self.rise = rise.clamp(0.05, 1.0);
        self.fall = fall.clamp(0.05, 1.0);
    }

    pub fn set_strict_blackout(&mut self, enabled: bool) {
        self.strict_blackout = enabled;
    }

    pub fn set_hdr_tone_mapping(&mut self, enabled: bool) {
        self.hdr_tone_mapping = enabled;
    }

    pub fn set_saturation_boost(&mut self, boost: f32) {
        self.saturation_boost = boost.clamp(0.5, 3.0);
    }

    pub fn set_peak_weight(&mut self, weight: f32) {
        self.peak_weight = weight.clamp(0.0, 1.0);
    }

    pub fn set_gamma(&mut self, gamma: f32) {
        self.gamma = gamma.clamp(0.5, 3.0);
    }

    pub fn set_noise_gate_threshold(&mut self, threshold: f32) {
        self.noise_gate_threshold = threshold.clamp(0.0, 0.1);
    }

    pub fn set_dark_tint_filter(&mut self, strength: f32) {
        self.dark_tint_filter = strength.clamp(0.0, 2.0);
    }

    pub fn set_adaptive_response(&mut self, strength: f32) {
        self.adaptive_response = strength.clamp(0.0, 1.0);
    }

    pub fn set_dark_glow(&mut self, glow: f32) {
        self.dark_glow = glow.clamp(0.0, 0.12);
    }

    pub fn set_max_color_step(&mut self, step: u8) {
        self.max_color_step = step.max(1);
    }

    /// Shared per-colour adjustment; sampling and temporal response remain separate.
    pub fn transform_color(&self, target: FloatColor) -> FloatColor {
        self.transform_with_gate(target, target, self.noise_gate_threshold)
    }

    fn transform_with_gate(
        &self,
        target: FloatColor,
        highlight: FloatColor,
        threshold: f32,
    ) -> FloatColor {
        let mut target =
            near_black::neutralize(target, highlight, self.surroundings, self.dark_tint_filter);
        if threshold > 0.0 {
            target = target.apply_noise_gate(threshold);
        }
        if self.saturation_boost != 1.0 {
            target = target.boost_saturation(self.saturation_boost);
        }
        if (self.gamma - 1.0).abs() >= 0.01 {
            target = target.apply_gamma(self.gamma);
        }
        if self.hdr_tone_mapping {
            target = target.tone_map_hdr();
        }
        target
    }

    pub fn process(
        &self,
        mean: FloatColor,
        peak: FloatColor,
        max_luma: f32,
        current: FloatColor,
        is_scene_cut: bool,
        elapsed: Duration,
    ) -> FloatColor {
        // Preserve 30 FPS tuning without treating a capture stall as one giant color jump.
        let elapsed = elapsed.min(Duration::from_millis(100));
        // A room bulb represents the region: sparse highlights must not turn a
        // mostly black footprint into a bright, neutral target before black gating.
        let peak_weight = if self.room_response && max_luma > 0.0 {
            self.peak_weight * (mean.luminance() / max_luma).clamp(0.0, 1.0)
        } else {
            self.peak_weight
        };
        let mut target = if peak_weight > 0.0 && max_luma > 0.0 {
            mean.lerp(peak, peak_weight)
        } else {
            mean
        };
        // Require more light to leave black than to remain lit. Uniform black still stops.
        let threshold = self.noise_gate_threshold
            * if current == FloatColor::default() {
                1.2
            } else {
                0.8
            };
        target = self.transform_with_gate(target, peak, threshold);
        if !self.room_response && !self.strict_blackout {
            target = near_black::keep_glow(target, peak, self.surroundings, self.dark_glow);
        }
        if self.strict_blackout && target == FloatColor::default() {
            return target;
        }
        // Room lights keep their own gentler response.
        let urgency = if self.room_response {
            0.0
        } else {
            response::urgency(current, target, self.adaptive_response)
        };
        let paced = elapsed.mul_f32(near_black::calm(current, target, self.dark_glow));
        let alpha = if is_scene_cut {
            1.0
        } else if target.luminance() < current.luminance() {
            elapsed_alpha(response::alpha(self.fall, urgency), paced)
        } else {
            elapsed_alpha(response::alpha(self.rise, urgency), paced)
        };
        let max_step = self.max_color_step as f32
            * response::step_scale(urgency)
            * elapsed.as_secs_f32()
            * 30.0;
        let next = if self.room_response && !is_scene_cut {
            let brightness = |c: FloatColor| c.r.max(c.g).max(c.b);
            let from = brightness(current);
            let to = brightness(target);
            let base = if to < from { self.fall } else { self.rise };
            let slow_elapsed = elapsed.mul_f32(0.6);
            let brightness_alpha = elapsed_alpha(base, slow_elapsed);
            let colour_alpha = elapsed_alpha(base.min(0.25), slow_elapsed);
            let from_colour = if from > 0.0 {
                current.scale(1.0 / from)
            } else if to > 0.0 {
                target.scale(1.0 / to)
            } else {
                FloatColor::default()
            };
            let to_colour = if to > 0.0 {
                target.scale(1.0 / to)
            } else {
                from_colour
            };
            let colour = from_colour.lerp(to_colour, colour_alpha);
            let norm = brightness(colour);
            if norm > 0.0 {
                colour.scale((from + (to - from) * brightness_alpha) / norm)
            } else {
                FloatColor::default()
            }
        } else {
            current.lerp(target, alpha)
        };
        limit_color_step(current, next, max_step)
    }
}

fn elapsed_alpha(reference_alpha: f32, elapsed: Duration) -> f32 {
    1.0 - (1.0 - reference_alpha).powf(elapsed.as_secs_f32() * 30.0)
}

/// Active viewport bounds after detecting letterbox/pillarbox bars (normalized 0.0 to 1.0)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ActiveRect {
    pub x_min: f32,
    pub x_max: f32,
    pub y_min: f32,
    pub y_max: f32,
}

impl Default for ActiveRect {
    fn default() -> Self {
        Self {
            x_min: 0.0,
            x_max: 1.0,
            y_min: 0.0,
            y_max: 1.0,
        }
    }
}

pub struct ZoneSampler {
    zones: Vec<LightZone>,
    smoothed_colors: Vec<FloatColor>,
    fine_colors: Vec<(u8, FloatColor)>,
    ignore_text: bool,
    processor: ColorProcessor,
    black_frame: super::black_frame::BlackFrameGuard,
    letterbox_detection: bool,
    active_rect: ActiveRect,
    active_image: ActiveImageTracker,
    frame_count: u64,
    last_global_color: RgbColor,
    last_sample: Option<Instant>,
}

impl ZoneSampler {
    pub fn set_light_mapping(&mut self, mapping: LightMapping) {
        apply_light_mapping(&mut self.zones, mapping);
    }

    pub fn new(
        zones: Vec<LightZone>,
        smoothing_factor: f32,
        hdr_tone_mapping: bool,
        letterbox_detection: bool,
        saturation_boost: f32,
        noise_gate_threshold: f32,
    ) -> Self {
        let len = zones.len();
        Self {
            zones,
            smoothed_colors: vec![FloatColor::default(); len],
            fine_colors: Vec::new(),
            ignore_text: false,
            processor: ColorProcessor::new(
                smoothing_factor,
                hdr_tone_mapping,
                saturation_boost,
                noise_gate_threshold,
            ),
            black_frame: Default::default(),
            letterbox_detection,
            active_rect: ActiveRect::default(),
            active_image: ActiveImageTracker::default(),
            frame_count: 0,
            last_global_color: RgbColor::new(0, 0, 0),
            last_sample: None,
        }
    }

    pub fn set_spatial_blend(&mut self, strength: f32) {
        self.processor.set_spatial_blend(strength);
    }

    /// Dynamically update smoothing factor based on Hue mobile app sync intensity
    pub fn set_smoothing_factor(&mut self, factor: f32) {
        self.processor.set_smoothing(factor);
    }

    pub fn set_temporal_response(&mut self, rise: f32, fall: f32) {
        self.processor.set_temporal_response(rise, fall);
    }

    pub fn set_strict_blackout(&mut self, enabled: bool) {
        self.processor.set_strict_blackout(enabled);
    }

    pub fn set_black_frame_timing(&mut self, hold_ms: u32, fade_ms: u32) {
        self.black_frame.configure(hold_ms, fade_ms);
    }

    pub fn reset_black_frame(&mut self) {
        self.black_frame.reset();
        self.smoothed_colors.fill(FloatColor::default());
        self.last_sample = None;
    }

    pub fn set_hdr_tone_mapping(&mut self, enabled: bool) {
        self.processor.set_hdr_tone_mapping(enabled);
    }

    pub fn set_letterbox_detection(&mut self, enabled: bool) {
        self.letterbox_detection = enabled;
        if !enabled {
            self.active_rect = ActiveRect::default();
            self.active_image = ActiveImageTracker::default();
        }
    }

    pub fn set_saturation_boost(&mut self, boost: f32) {
        self.processor.set_saturation_boost(boost);
    }

    pub fn set_peak_weight(&mut self, weight: f32) {
        self.processor.set_peak_weight(weight);
    }

    pub fn set_gamma(&mut self, gamma: f32) {
        self.processor.set_gamma(gamma);
    }

    pub fn set_noise_gate_threshold(&mut self, threshold: f32) {
        self.processor.set_noise_gate_threshold(threshold);
    }

    pub fn set_dark_tint_filter(&mut self, strength: f32) {
        self.processor.set_dark_tint_filter(strength);
    }

    pub fn set_adaptive_response(&mut self, strength: f32) {
        self.processor.set_adaptive_response(strength);
    }

    pub fn set_dark_glow(&mut self, glow: f32) {
        self.processor.set_dark_glow(glow);
    }

    pub fn set_ignore_text(&mut self, enabled: bool) {
        self.ignore_text = enabled;
    }

    pub fn set_max_color_step(&mut self, step: u8) {
        self.processor.set_max_color_step(step);
    }

    /// Fast letterbox / pillarbox detector. Evaluates top/bottom row luminance to find black bars.
    pub fn detect_active_rect(data: &[u8], width: u32, height: u32, is_bgra: bool) -> ActiveRect {
        let luma_threshold = 12u32; // Below this is considered black letterbox bar
        let sample_step_x = 4usize;

        // Top bar detection
        let mut top_bar_height = 0u32;
        let max_bar_y = height / 3; // Never crop more than 33% of screen
        for y in 0..max_bar_y {
            let row_offset = (y * width * 4) as usize;
            let mut row_luma_sum = 0u32;
            let mut sample_count = 0u32;

            for x in (0..width as usize).step_by(sample_step_x) {
                let pixel_offset = row_offset + (x * 4);
                if pixel_offset + 2 < data.len() {
                    let (r, g, b) = if is_bgra {
                        (
                            data[pixel_offset + 2] as u32,
                            data[pixel_offset + 1] as u32,
                            data[pixel_offset] as u32,
                        )
                    } else {
                        (
                            data[pixel_offset] as u32,
                            data[pixel_offset + 1] as u32,
                            data[pixel_offset + 2] as u32,
                        )
                    };
                    let luma = (r * 299 + g * 587 + b * 114) / 1000;
                    row_luma_sum += luma;
                    sample_count += 1;
                }
            }

            if sample_count > 0 && (row_luma_sum / sample_count) <= luma_threshold {
                top_bar_height = y + 1;
            } else {
                break;
            }
        }

        // Bottom bar detection
        let mut bottom_bar_height = 0u32;
        for y in 0..max_bar_y {
            let actual_y = height - 1 - y;
            let row_offset = (actual_y * width * 4) as usize;
            let mut row_luma_sum = 0u32;
            let mut sample_count = 0u32;

            for x in (0..width as usize).step_by(sample_step_x) {
                let pixel_offset = row_offset + (x * 4);
                if pixel_offset + 2 < data.len() {
                    let (r, g, b) = if is_bgra {
                        (
                            data[pixel_offset + 2] as u32,
                            data[pixel_offset + 1] as u32,
                            data[pixel_offset] as u32,
                        )
                    } else {
                        (
                            data[pixel_offset] as u32,
                            data[pixel_offset + 1] as u32,
                            data[pixel_offset + 2] as u32,
                        )
                    };
                    let luma = (r * 299 + g * 587 + b * 114) / 1000;
                    row_luma_sum += luma;
                    sample_count += 1;
                }
            }

            if sample_count > 0 && (row_luma_sum / sample_count) <= luma_threshold {
                bottom_bar_height = y + 1;
            } else {
                break;
            }
        }

        // Thin bars can differ by a row after downscaling. Crop only paired edges.
        let thinner_bar = top_bar_height.min(bottom_bar_height);
        let tolerance = if thinner_bar < 4 { 1 } else { 6 };
        if thinner_bar < 2 || top_bar_height.abs_diff(bottom_bar_height) > tolerance {
            return ActiveRect::default();
        }

        ActiveRect {
            y_min: top_bar_height as f32 / height as f32,
            y_max: (height - bottom_bar_height) as f32 / height as f32,
            ..ActiveRect::default()
        }
    }

    /// Samples frame buffer (assumed 4 bytes per pixel: BGRA or RGBA).
    /// Returns sampled channel colors and a boolean indicating whether a hard scene cut occurred.
    pub fn sample_frame(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        is_bgra: bool,
    ) -> (Vec<(u8, RgbColor)>, bool) {
        let now = Instant::now();
        let elapsed = self
            .last_sample
            .replace(now)
            .map(|last| now.duration_since(last))
            .unwrap_or(REFERENCE_FRAME);
        let mut output = self.smoothed_colors.clone();
        if self
            .black_frame
            .apply(data, width, height, &mut output, now)
        {
            return (self.output_colors(output), false);
        }
        self.frame_count += 1;

        // Run letterbox detector periodically (every 15 frames) or on first frame
        if self.letterbox_detection
            && (self.frame_count == 1 || self.frame_count.is_multiple_of(15))
        {
            self.active_rect = self.active_image.update(data, width, height);
        }

        // 1. Calculate overall global average color to detect sudden scene cuts
        let mut global_r: u64 = 0;
        let mut global_g: u64 = 0;
        let mut global_b: u64 = 0;
        let mut global_count: u64 = 0;

        // Sample center 50% grid for fast global scene change detection
        let g_ystart = (height / 4) as usize;
        let g_yend = (3 * height / 4) as usize;
        let g_xstart = (width / 4) as usize;
        let g_xend = (3 * width / 4) as usize;

        for y in (g_ystart..g_yend).step_by(4) {
            let row_offset = y * (width as usize) * 4;
            for x in (g_xstart..g_xend).step_by(4) {
                let pixel_offset = row_offset + (x * 4);
                if pixel_offset + 2 < data.len() {
                    let (r, g, b) = if is_bgra {
                        (
                            data[pixel_offset + 2] as u64,
                            data[pixel_offset + 1] as u64,
                            data[pixel_offset] as u64,
                        )
                    } else {
                        (
                            data[pixel_offset] as u64,
                            data[pixel_offset + 1] as u64,
                            data[pixel_offset + 2] as u64,
                        )
                    };
                    global_r += r;
                    global_g += g;
                    global_b += b;
                    global_count += 1;
                }
            }
        }

        let current_global_color = RgbColor::new(
            global_r.checked_div(global_count).unwrap_or(0) as u8,
            global_g.checked_div(global_count).unwrap_or(0) as u8,
            global_b.checked_div(global_count).unwrap_or(0) as u8,
        );

        // If global frame difference exceeds 0.35, classify as a sudden scene cut
        let is_scene_cut =
            self.frame_count > 1 && current_global_color.delta(self.last_global_color) > 0.35;
        self.last_global_color = current_global_color;

        let act_x_min = self.active_rect.x_min;
        let act_x_range = (self.active_rect.x_max - act_x_min).max(0.1);
        let act_y_min = self.active_rect.y_min;
        let act_y_range = (self.active_rect.y_max - act_y_min).max(0.1);

        let mut samples = Vec::with_capacity(self.zones.len());
        for zone in &self.zones {
            // Remap normalized coordinates to the active viewport
            let room = zone.uses_room_sampling();
            let (center_x, center_y) = zone
                .hue_channel_position
                .filter(|_| room)
                .map(|pos| {
                    (
                        pos[0].clamp(-1.0, 1.0) * 0.5 + 0.5,
                        0.5 - pos[2].clamp(-1.0, 1.0) * 0.5,
                    )
                })
                .unwrap_or((
                    (zone.x_min + zone.x_max) * 0.5,
                    (zone.y_min + zone.y_max) * 0.5,
                ));
            let half_x = (center_x - zone.x_min)
                .abs()
                .max((zone.x_max - center_x).abs());
            let half_y = (center_y - zone.y_min)
                .abs()
                .max((zone.y_max - center_y).abs());
            let mapped_x_min = act_x_min + zone.x_min * act_x_range;
            let mapped_x_max = act_x_min + zone.x_max * act_x_range;
            let mapped_y_min = act_y_min + zone.y_min * act_y_range;
            let mapped_y_max = act_y_min + zone.y_max * act_y_range;

            let x_start = (mapped_x_min * width as f32).clamp(0.0, (width - 1) as f32) as u32;
            let x_end = (mapped_x_max * width as f32).clamp(0.0, width as f32) as u32;
            let y_start = (mapped_y_min * height as f32).clamp(0.0, (height - 1) as f32) as u32;
            let y_end = (mapped_y_max * height as f32).clamp(0.0, height as f32) as u32;

            let mut region = RegionSample::default();
            for edge in &zone.edge_regions {
                self.sample_edge(edge, data, (width, height), is_bgra, &mut region);
            }
            // Edge strips replace the enclosing box rather than adding to it.
            let y_end = if zone.edge_regions.is_empty() {
                y_end
            } else {
                y_start
            };

            let x_weights: Vec<f32> = if room {
                (x_start..x_end)
                    .step_by(2)
                    .map(|x| {
                        let nx = ((x as f32 / width as f32 - act_x_min) / act_x_range - center_x)
                            / half_x.max(0.001);
                        (-2.0 * nx * nx).exp()
                    })
                    .collect()
            } else {
                Vec::new()
            };
            for y in (y_start..y_end).step_by(2) {
                let y_weight = if room {
                    let ny = ((y as f32 / height as f32 - act_y_min) / act_y_range - center_y)
                        / half_y.max(0.001);
                    (-2.0 * ny * ny).exp()
                } else {
                    1.0
                };
                let row_offset = (y * width * 4) as usize;
                for x in (x_start..x_end).step_by(2) {
                    let pixel_offset = row_offset + (x * 4) as usize;
                    if pixel_offset + 3 < data.len() {
                        let (r, g, b) = if is_bgra {
                            (
                                data[pixel_offset + 2],
                                data[pixel_offset + 1],
                                data[pixel_offset],
                            )
                        } else {
                            (
                                data[pixel_offset],
                                data[pixel_offset + 1],
                                data[pixel_offset + 2],
                            )
                        };

                        let pix = RgbColor::new(r, g, b);

                        // Saturation weighting: vivid accents get higher weight so they aren't diluted by grey
                        let sat = pix.saturation();
                        let spatial = if room {
                            x_weights[((x - x_start) / 2) as usize] * y_weight
                        } else {
                            1.0
                        };
                        let weight = self.processor.sample_weight(sat) * spatial;

                        region.add(pix, weight);
                    }
                }
            }

            samples.push((room, region.finish()));
        }

        let colors: Vec<_> = samples
            .iter()
            .map(|(_, sample)| (sample.0, sample.1))
            .collect();
        for (i, (room, (mean_color, highlight, max_luma))) in samples.into_iter().enumerate() {
            let current = self.smoothed_colors[i];
            let mut processor = if room {
                self.processor.for_room()
            } else {
                self.processor.clone()
            };
            let distances = self
                .zones
                .iter()
                .map(|other| edge::distance(&self.zones[i], other));
            processor.surroundings = near_black::Surroundings::of(
                colors
                    .iter()
                    .zip(distances)
                    .map(|((mean, highlight), distance)| (*mean, *highlight, distance)),
            );
            let smoothed = processor.process(
                mean_color,
                highlight,
                max_luma,
                current,
                is_scene_cut,
                elapsed,
            );
            self.smoothed_colors[i] = smoothed;
        }

        output.clone_from(&self.smoothed_colors);
        (self.output_colors(output), is_scene_cut)
    }

    fn sample_edge(
        &self,
        edge: &EdgeRegion,
        data: &[u8],
        (width, height): (u32, u32),
        is_bgra: bool,
        region: &mut RegionSample,
    ) {
        let rect = self.active_rect;
        let x_range = (rect.x_max - rect.x_min).max(0.1);
        let y_range = (rect.y_max - rect.y_min).max(0.1);
        let pixels = |start: f32, range: f32, bounds: (f32, f32), size: u32| {
            let pixel = |value: f32| ((start + value * range) * size as f32).round() as u32;
            pixel(bounds.0).min(size - 1)..pixel(bounds.1).min(size)
        };
        let columns = pixels(rect.x_min, x_range, (edge.x_min, edge.x_max), width);
        let rows = pixels(rect.y_min, y_range, (edge.y_min, edge.y_max), height);
        let read = |x: u32, y: u32| {
            let offset = (y as usize * width as usize + x as usize) * 4;
            match data.get(offset..offset + 3) {
                Some(&[b, g, r]) if is_bgra => Some(RgbColor::new(r, g, b)),
                Some(&[r, g, b]) => Some(RgbColor::new(r, g, b)),
                _ => None,
            }
        };
        for y in rows.step_by(2) {
            let ny = ((y as f32 + 0.5) / height as f32 - rect.y_min) / y_range;
            for x in columns.clone().step_by(2) {
                let Some(mut pixel) = read(x, y) else {
                    continue;
                };
                if self.ignore_text {
                    pixel = overlay::behind_text(pixel, y, height, |row| read(x, row));
                }
                let nx = ((x as f32 + 0.5) / width as f32 - rect.x_min) / x_range;
                let weight = self.processor.sample_weight(pixel.saturation()) * edge.weight(nx, ny);
                region.add(pixel, weight);
            }
        }
    }

    fn output_colors(&mut self, mut results: Vec<FloatColor>) -> Vec<(u8, RgbColor)> {
        self.processor.blend_spatial(&mut results, |i| {
            let z = &self.zones[i];
            ((z.x_min + z.x_max) * 0.5, (z.y_min + z.y_max) * 0.5)
        });
        let channels = self.zones.iter().map(|zone| zone.channel_id);
        self.fine_colors = channels.zip(results).collect();
        self.fine_colors
            .iter()
            .map(|(channel, color)| (*channel, color.to_rgb()))
            .collect()
    }

    /// The latest sampled colours before rounding to 8-bit, for Hue output.
    pub fn fine_colors(&self) -> &[(u8, FloatColor)] {
        &self.fine_colors
    }

    #[allow(dead_code)]
    pub fn active_rect(&self) -> ActiveRect {
        self.active_rect
    }
}

fn limit_color_step(current: FloatColor, target: FloatColor, max_step: f32) -> FloatColor {
    let cap = |from: f32, to: f32| from + (to - from).clamp(-max_step, max_step);
    FloatColor::new(
        cap(current.r, target.r),
        cap(current.g, target.g),
        cap(current.b, target.b),
    )
}

#[cfg(test)]
mod tests {
    fn room_mapping(depth_influence: f32) -> LightMapping {
        LightMapping {
            mode: crate::config::HueMapping::Room,
            edge_width: 0.12,
            depth_influence,
        }
    }

    #[test]
    fn sparse_white_highlights_cannot_wake_a_black_room_region() {
        let mut sample = crate::color::sampling::RegionSample::default();
        for _ in 0..1000 {
            sample.add(RgbColor::new(0, 0, 0), 1.0);
        }
        for _ in 0..20 {
            sample.add(RgbColor::new(255, 255, 255), 1.0);
        }
        let (mean, highlight, max_luma) = sample.finish();
        let mut edge = ColorProcessor::new(0.35, false, 1.1, 0.025);
        edge.set_peak_weight(0.4);
        edge.set_saturation_boost(1.8);
        edge.set_hdr_tone_mapping(true);
        edge.set_strict_blackout(true);
        edge.set_max_color_step(12);
        let room = edge.for_room();
        assert!(mean.luminance() < 0.025 * 0.8);
        assert_eq!(highlight.to_rgb(), RgbColor::new(255, 255, 255));
        for current in [FloatColor::default(), FloatColor::new(100.0, 20.0, 0.0)] {
            for cut in [false, true] {
                assert_eq!(
                    room.process(mean, highlight, max_luma, current, cut, REFERENCE_FRAME),
                    FloatColor::default(),
                    "sparse highlight must not defeat the regional black gate"
                );
            }
        }
        // Perimeter highlights retain their independent response.
        assert!(
            edge.process(
                mean,
                highlight,
                max_luma,
                FloatColor::default(),
                false,
                REFERENCE_FRAME
            )
            .luminance()
                > 0.0
        );
        // A genuinely bright neutral region remains allowed to produce white.
        let white = FloatColor::new(200.0, 200.0, 200.0);
        let lit = room.process(
            white,
            white,
            white.luminance(),
            FloatColor::default(),
            false,
            REFERENCE_FRAME,
        );
        assert!(lit.r > 0.0 && lit.r == lit.g && lit.g == lit.b);
    }

    #[test]
    fn room_response_is_gentler_than_edges_and_keeps_black_immediate() {
        let mut edge = ColorProcessor::new(0.35, false, 1.0, 0.0);
        edge.set_peak_weight(0.0);
        edge.set_max_color_step(255);
        edge.set_strict_blackout(true);
        let room = edge.for_room();
        let current = FloatColor::new(100.0, 100.0, 100.0);
        let target = FloatColor::new(200.0, 0.0, 0.0);
        let fast = edge.process(target, target, 1.0, current, false, REFERENCE_FRAME);
        let gentle = room.process(target, target, 1.0, current, false, REFERENCE_FRAME);
        assert!(gentle.r < fast.r);
        assert!(gentle.g > fast.g);
        let red = FloatColor::new(100.0, 0.0, 0.0);
        let green = FloatColor::new(0.0, 100.0, 0.0);
        let shifted = room.process(green, green, 1.0, red, false, REFERENCE_FRAME);
        assert!((shifted.r.max(shifted.g).max(shifted.b) - 100.0).abs() < 0.001);
        assert_eq!(
            room.process(
                FloatColor::default(),
                FloatColor::default(),
                0.0,
                current,
                false,
                REFERENCE_FRAME
            ),
            FloatColor::default()
        );
    }

    #[test]
    fn black_hysteresis_requires_more_light_to_wake_than_to_remain_lit() {
        let mut processor = ColorProcessor::new(1.0, false, 1.0, 0.02);
        processor.set_peak_weight(0.0);
        processor.set_strict_blackout(true);
        let target = FloatColor::new(6.0, 6.0, 6.0);
        assert_eq!(
            processor.process(
                target,
                target,
                0.1,
                FloatColor::default(),
                false,
                REFERENCE_FRAME
            ),
            FloatColor::default()
        );
        let lit = processor.process(
            target,
            target,
            0.1,
            FloatColor::new(3.0, 3.0, 3.0),
            false,
            REFERENCE_FRAME,
        );
        assert!(lit.r > 0.0);
    }

    #[test]
    fn single_channel_room_footprints_expand_without_moving_gradient_channels() {
        let mut room = LightZone::from_3d_position(2, "Fixture", [0.0, 0.0, 0.0]);
        room.hue_device_id = Some("fixture-device".into());
        room.hue_segment_count = Some(1);
        let mut gradient = room.clone();
        gradient.hue_segment_count = Some(7);
        apply_light_mapping(std::slice::from_mut(&mut room), room_mapping(0.5));
        apply_light_mapping(std::slice::from_mut(&mut gradient), room_mapping(0.5));
        assert!(room.uses_room_sampling());
        assert!(!gradient.uses_room_sampling());
        assert!(
            (room.x_max - room.x_min - 1.5 * (gradient.x_max - gradient.x_min)).abs() < 0.00001
        );
        assert_eq!(room.hue_channel_position, gradient.hue_channel_position);
        assert_eq!(room.channel_id, 2);
        room.hue_segment_count = None;
        assert!(!room.uses_room_sampling());

        let mut corner = LightZone::from_3d_position(2, "Fixture", [-1.0, 0.0, 1.0]);
        corner.hue_device_id = Some("fixture-device".into());
        corner.hue_segment_count = Some(1);
        apply_light_mapping(std::slice::from_mut(&mut corner), room_mapping(0.5));
        let mut uniform = corner.clone();
        uniform.hue_device_id = None;
        let mut gaussian = ZoneSampler::new(vec![corner], 1.0, false, false, 1.0, 0.0);
        let mut box_sample = ZoneSampler::new(vec![uniform], 1.0, false, false, 1.0, 0.0);
        gaussian.set_peak_weight(0.0);
        box_sample.set_peak_weight(0.0);
        gaussian.set_max_color_step(255);
        box_sample.set_max_color_step(255);
        let mut pixels = vec![0u8; 64 * 64 * 4];
        for y in 0..64 {
            for x in 0..64 {
                pixels[(y * 64 + x) * 4 + if x < 4 { 0 } else { 2 }] = 180;
            }
        }
        let g = gaussian.sample_frame(&pixels, 64, 64, false).0[0].1;
        let b = box_sample.sample_frame(&pixels, 64, 64, false).0[0].1;
        assert!(
            g.r > b.r && g.b < b.b,
            "Gaussian must favour the true corner: {g:?} vs {b:?}"
        );
    }

    #[test]
    fn whole_screen_black_holds_before_strict_black_and_resets_without_stale_colours() {
        let zone = LightZone::from_3d_position(7, "Fixture", [0.0, -1.0, 0.0]);
        let mut sampler = ZoneSampler::new(vec![zone], 1.0, false, true, 1.0, 0.02);
        sampler.set_strict_blackout(true);
        sampler.set_black_frame_timing(750, 2000);
        sampler
            .smoothed_colors
            .fill(FloatColor::new(80.0, 40.0, 20.0));
        let (held, cut) = sampler.sample_frame(&[0; 64], 4, 4, false);
        assert_eq!(held, vec![(7, RgbColor::new(80, 40, 20))]);
        sampler.set_black_frame_timing(0, 1);
        sampler.sample_frame(&[0; 64], 4, 4, false);
        std::thread::sleep(Duration::from_millis(3));
        let (faded, _) = sampler.sample_frame(&[0; 64], 4, 4, false);
        assert_eq!(faded, vec![(7, RgbColor::new(0, 0, 0))]);
        assert_eq!(
            sampler.smoothed_colors,
            vec![FloatColor::new(80.0, 40.0, 20.0)]
        );
        assert!(!cut);
        assert_eq!(sampler.active_rect, ActiveRect::default());
        sampler.reset_black_frame();
        let (black, _) = sampler.sample_frame(&[0; 64], 4, 4, true);
        assert_eq!(black, vec![(7, RgbColor::new(0, 0, 0))]);
        sampler
            .smoothed_colors
            .fill(FloatColor::new(80.0, 40.0, 20.0));
        sampler.set_black_frame_timing(0, 0);
        let (disabled, _) = sampler.sample_frame(&[0; 64], 4, 4, false);
        assert_eq!(disabled, vec![(7, RgbColor::new(0, 0, 0))]);
    }

    #[test]
    fn live_depth_changes_sampling_without_replacing_channel_state() {
        let zone = LightZone::from_3d_position(7, "Gradient", [0.0, -1.0, 0.0]);
        let mut sampler = ZoneSampler::new(vec![zone], 1.0, false, false, 1.0, 0.0);
        let mut pixels = vec![0u8; 64 * 64 * 4];
        for y in 0..64 {
            for x in 20..24 {
                pixels[(y * 64 + x) * 4] = 255;
            }
        }
        sampler.set_light_mapping(room_mapping(0.0));
        let (off, _) = sampler.sample_frame(&pixels, 64, 64, false);
        sampler.set_light_mapping(room_mapping(1.0));
        sampler.last_sample = Some(Instant::now() - std::time::Duration::from_millis(34));
        let (strong, _) = sampler.sample_frame(&pixels, 64, 64, false);
        assert_eq!(off[0].1.r, 0);
        assert!(strong[0].1.r > 0);
        assert_eq!(sampler.zones[0].channel_id, 7);
    }
    use super::*;

    #[test]
    fn test_saturation_weighting_favors_vivid_colors() {
        let zone = LightZone {
            hue_channel_position: None,
            channel_id: 0,
            name: "Test".to_string(),
            hue_device_id: None,
            hue_segment_index: None,
            hue_segment_count: None,
            hue_positions: Vec::new(),
            edge_regions: Vec::new(),
            x_min: 0.0,
            x_max: 1.0,
            y_min: 0.0,
            y_max: 1.0,
        };
        let mut sampler = ZoneSampler::new(vec![zone], 1.0, false, false, 2.0, 0.0);
        sampler.set_peak_weight(0.0);
        sampler.set_max_color_step(255);

        // Frame with half dull grey (100, 100, 100) and half bright red (255, 0, 0)
        let width = 4u32;
        let height = 2u32;
        let mut data = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                if x < 2 {
                    data[idx] = 100;
                    data[idx + 1] = 100;
                    data[idx + 2] = 100;
                } else {
                    data[idx] = 255; // Red
                    data[idx + 1] = 0;
                    data[idx + 2] = 0;
                }
                data[idx + 3] = 255;
            }
        }

        let (results, _) = sampler.sample_frame(&data, width, height, false);
        let color = results[0].1;
        assert!(color.r > 200, "sampled color: {color:?}");
        assert!(color.g < 80);
    }

    #[test]
    fn test_letterbox_detection_detects_black_bars() {
        let width = 16u32;
        let height = 16u32;
        let mut data = vec![0u8; (width * height * 4) as usize];

        // Fill center rows 4..12 with bright white (y=0..3 and y=12..15 are black)
        for y in 4..12 {
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                data[idx] = 200;
                data[idx + 1] = 200;
                data[idx + 2] = 200;
                data[idx + 3] = 255;
            }
        }

        let rect = ZoneSampler::detect_active_rect(&data, width, height, false);
        assert_eq!(rect.y_min, 0.25); // 4 / 16 = 0.25
        assert_eq!(rect.y_max, 0.75); // 12 / 16 = 0.75
    }

    #[test]
    fn letterbox_detection_crops_paired_thin_bars() {
        let (width, height) = (320, 180);
        for (top, bottom) in [
            (6, 6),
            (4, 3),
            (3, 4),
            (2, 2),
            (4, 0),
            (4, 1),
            (8, 2),
            (0, 0),
        ] {
            let stride = width as usize * 4;
            let mut data = vec![0; stride * height as usize];
            data[top * stride..(height as usize - bottom) * stride].fill(100);
            let expected = match (top, bottom) {
                (6, 6) | (4, 3) | (3, 4) | (2, 2) => ActiveRect {
                    y_min: top as f32 / height as f32,
                    y_max: (height as usize - bottom) as f32 / height as f32,
                    ..ActiveRect::default()
                },
                _ => ActiveRect::default(),
            };
            assert_eq!(
                ZoneSampler::detect_active_rect(&data, width, height, false),
                expected,
                "top={top}, bottom={bottom}"
            );
        }
    }

    #[test]
    fn test_noise_gate_suppresses_faint_artifacts() {
        let faint_noise = FloatColor::new(4.0, 4.0, 4.0);
        let gated = faint_noise.apply_noise_gate(0.02);
        assert_eq!(gated, FloatColor::new(0.0, 0.0, 0.0));

        let bright = FloatColor::new(100.0, 100.0, 100.0);
        let not_gated = bright.apply_noise_gate(0.02);
        assert_eq!(not_gated, bright);
    }

    #[test]
    fn strict_blackout_does_not_leave_a_black_afterglow() {
        let zone = LightZone {
            hue_channel_position: None,
            channel_id: 0,
            name: "Test".to_string(),
            hue_device_id: None,
            hue_segment_index: None,
            hue_segment_count: None,
            hue_positions: Vec::new(),
            edge_regions: Vec::new(),
            x_min: 0.0,
            x_max: 1.0,
            y_min: 0.0,
            y_max: 1.0,
        };
        let mut sampler = ZoneSampler::new(vec![zone], 0.35, false, false, 1.0, 0.02);
        sampler.set_strict_blackout(true);
        let bright = vec![255; 16];
        sampler.sample_frame(&bright, 2, 2, false);

        let black = vec![0; 16];
        let (colors, _) = sampler.sample_frame(&black, 2, 2, false);
        assert_eq!(colors[0].1, RgbColor::new(0, 0, 0));
    }

    #[test]
    fn test_scene_cut_is_limited() {
        assert_eq!(
            limit_color_step(
                FloatColor::new(0.0, 0.0, 0.0),
                FloatColor::new(255.0, 255.0, 255.0),
                12.0
            ),
            FloatColor::new(12.0, 12.0, 12.0)
        );
    }

    #[test]
    fn smoothing_tracks_elapsed_time_across_frame_rates() {
        let mut processor = ColorProcessor::new(0.05, false, 1.0, 0.0);
        processor.set_peak_weight(0.0);
        processor.set_max_color_step(255);
        let target = FloatColor::new(200.0, 200.0, 200.0);
        assert!((elapsed_alpha(0.05, REFERENCE_FRAME) - 0.05).abs() < 0.000_01);
        for (start, end) in [
            (FloatColor::new(0.0, 0.0, 0.0), target),
            (target, FloatColor::new(0.0, 0.0, 0.0)),
        ] {
            let mut outputs = Vec::new();
            for fps in [20, 30, 60] {
                let mut current = start;
                for _ in 0..(fps / 2) {
                    current = processor.process(
                        end,
                        end,
                        1.0,
                        current,
                        false,
                        Duration::from_secs_f32(1.0 / fps as f32),
                    );
                }
                outputs.push(current.r);
            }
            assert!(
                outputs
                    .iter()
                    .all(|value| (*value - outputs[1]).abs() < 0.01),
                "{outputs:?}"
            );
        }
    }

    #[test]
    fn large_color_steps_have_the_same_half_second_response() {
        let mut processor = ColorProcessor::new(1.0, false, 1.0, 0.0);
        processor.set_peak_weight(0.0);
        let black = FloatColor::new(0.0, 0.0, 0.0);
        let white = FloatColor::new(255.0, 255.0, 255.0);
        let outputs: Vec<f32> = [20, 30, 60]
            .into_iter()
            .map(|fps| {
                let mut current = black;
                for _ in 0..(fps / 2) {
                    current = processor.process(
                        white,
                        white,
                        1.0,
                        current,
                        false,
                        Duration::from_secs_f32(1.0 / fps as f32),
                    );
                }
                current.r
            })
            .collect();
        assert!(outputs.iter().all(|v| (*v - 180.0).abs() < 0.001));
        assert_eq!(
            processor.process(white, white, 1.0, black, false, Duration::from_secs(10)),
            FloatColor::new(36.0, 36.0, 36.0)
        );
    }

    #[test]
    fn elapsed_smoothing_preserves_zero_time_scene_cuts_and_blackout() {
        let mut processor = ColorProcessor::new(0.35, false, 1.0, 0.0);
        processor.set_peak_weight(0.0);
        let black = FloatColor::new(0.0, 0.0, 0.0);
        let white = FloatColor::new(255.0, 255.0, 255.0);
        assert_eq!(
            processor.process(white, white, 1.0, black, false, Duration::ZERO),
            black
        );
        assert_eq!(
            processor
                .process(white, white, 1.0, black, true, REFERENCE_FRAME)
                .to_rgb(),
            RgbColor::new(12, 12, 12)
        );
        assert_eq!(
            processor.process(white, white, 1.0, black, true, Duration::ZERO),
            black
        );
        processor.set_strict_blackout(true);
        assert_eq!(
            processor.process(black, black, 0.0, white, false, Duration::ZERO),
            black
        );
    }

    #[test]
    fn legacy_midtone_lift_leaves_black_and_white_unchanged() {
        let mut processor = ColorProcessor::new(1.0, false, 1.0, 0.0);
        processor.set_peak_weight(0.0);
        processor.set_max_color_step(255);
        let black = FloatColor::new(0.0, 0.0, 0.0);
        let gray = FloatColor::new(128.0, 128.0, 128.0);
        let white = FloatColor::new(255.0, 255.0, 255.0);
        for input in [black, gray, white] {
            assert_eq!(
                processor
                    .process(input, input, 1.0, black, true, REFERENCE_FRAME)
                    .to_rgb(),
                input.to_rgb()
            );
        }
        processor.set_hdr_tone_mapping(true);
        assert_eq!(
            processor
                .process(black, black, 1.0, white, true, REFERENCE_FRAME)
                .to_rgb(),
            black.to_rgb()
        );
        assert_eq!(
            processor
                .process(white, white, 1.0, black, true, REFERENCE_FRAME)
                .to_rgb(),
            white.to_rgb()
        );
        let lifted = processor.process(gray, gray, 1.0, black, true, REFERENCE_FRAME);
        assert!(lifted.r > gray.r);
        assert_eq!(lifted.r, lifted.g);
        assert_eq!(lifted.g, lifted.b);
    }

    #[test]
    fn fractional_fades_converge_without_stalling_and_tiny_steps_accumulate() {
        let mut processor = ColorProcessor::new(0.05, false, 1.0, 0.0);
        processor.set_peak_weight(0.0);
        processor.set_max_color_step(1);
        let target = FloatColor::new(1.0, 1.0, 1.0);
        for (mut current, end) in [
            (FloatColor::default(), target),
            (target, FloatColor::default()),
        ] {
            for _ in 0..180 {
                current = processor.process(end, end, 1.0, current, false, REFERENCE_FRAME);
            }
            assert_eq!(current.to_rgb(), end.to_rgb());
            assert!((current.r - end.r).abs() < 0.001);
        }
        let mut current = FloatColor::default();
        let white = FloatColor::new(255.0, 255.0, 255.0);
        for _ in 0..60 {
            current = processor.process(
                white,
                white,
                1.0,
                current,
                false,
                Duration::from_secs_f32(1.0 / 60.0),
            );
        }
        assert!((current.r - 30.0).abs() < 0.001);
        assert_eq!(
            FloatColor::new(0.49, 0.5, 300.0).to_rgb(),
            RgbColor::new(0, 1, 255)
        );
    }

    #[test]
    fn spatial_blend_uses_geometry_preserves_black_and_does_not_mutate_inputs() {
        let mut processor = ColorProcessor::new(1.0, false, 1.0, 0.0);
        let original = [
            FloatColor::new(255.0, 0.0, 0.0),
            FloatColor::new(0.0, 0.0, 255.0),
            FloatColor::default(),
        ];
        let center = |i| [(0.0, 0.0), (0.1, 0.0), (1.0, 1.0)][i];
        let mut output = original;
        processor.blend_spatial(&mut output, center);
        assert_eq!(output, original);
        processor.set_spatial_blend(0.5);
        processor.blend_spatial(&mut output, center);
        assert_eq!(output[0], FloatColor::new(127.5, 0.0, 127.5));
        assert_eq!(output[1], output[0]);
        assert_eq!(output[2], FloatColor::default());
        let mut isolated = original;
        processor.blend_spatial(&mut isolated, |i| (i as f32, 0.0));
        assert_eq!(isolated, original);
        // Permuting IDs/order with their geometry cannot change spatial results.
        let mut reordered = [original[1], original[0], original[2]];
        processor.blend_spatial(&mut reordered, |i| center([1, 0, 2][i]));
        assert_eq!(reordered, [output[1], output[0], output[2]]);
    }

    #[test]
    fn hue_sampler_retains_sub_byte_fades_between_frames() {
        let zone = LightZone {
            hue_channel_position: None,
            channel_id: 7,
            name: "Test".into(),
            hue_device_id: None,
            hue_segment_index: None,
            hue_segment_count: None,
            hue_positions: Vec::new(),
            edge_regions: Vec::new(),
            x_min: 0.0,
            x_max: 1.0,
            y_min: 0.0,
            y_max: 1.0,
        };
        let mut sampler = ZoneSampler::new(vec![zone], 0.05, false, false, 1.0, 0.0);
        sampler.set_peak_weight(0.0);
        let pixels = vec![1; 16];
        let mut result = Vec::new();
        for _ in 0..180 {
            sampler.last_sample = Some(Instant::now() - REFERENCE_FRAME);
            result = sampler.sample_frame(&pixels, 2, 2, false).0;
        }
        assert_eq!(result, vec![(7, RgbColor::new(1, 1, 1))]);
        assert!(sampler.smoothed_colors[0].r > 0.999);
    }

    #[test]
    fn palette_preserves_encoded_mixing_and_multiplicative_hsv_saturation() {
        let colors = [
            FloatColor::default(),
            FloatColor::new(255.0, 255.0, 255.0),
            FloatColor::new(255.0, 0.0, 0.0),
            FloatColor::new(0.0, 255.0, 128.0),
            FloatColor::new(12.25, 80.5, 220.75),
            FloatColor::new(1.0, 1.001, 0.999),
        ];
        for color in colors {
            for boost in [0.5_f32, 1.0, 1.5, 2.5, 3.0] {
                let max = color.r.max(color.g).max(color.b);
                let min = color.r.min(color.g).min(color.b);
                let factor = if max > min {
                    boost.min(max / (max - min))
                } else {
                    1.0
                };
                let expected = [color.r, color.g, color.b].map(|c| max - (max - c) * factor);
                let actual = color.boost_saturation(boost);
                let mut processor = ColorProcessor::new(1.0, false, 1.0, 0.0);
                processor.set_saturation_boost(boost);
                let transformed = processor.transform_color(color);
                assert!((transformed.r - actual.r).abs() < 0.001);
                assert!((transformed.g - actual.g).abs() < 0.001);
                assert!((transformed.b - actual.b).abs() < 0.001);
                for (value, expected) in [actual.r, actual.g, actual.b].into_iter().zip(expected) {
                    assert!((value - expected).abs() < 0.001, "{color:?}, boost={boost}");
                    assert!((0.0..=255.0).contains(&value));
                }
            }
            for alpha in [0.0, 0.05, 0.5, 1.0] {
                let target = FloatColor::new(100.0, 200.0, 50.0);
                let mixed = color.lerp(target, alpha);
                for (actual, (a, b)) in [mixed.r, mixed.g, mixed.b].into_iter().zip([
                    (color.r, target.r),
                    (color.g, target.g),
                    (color.b, target.b),
                ]) {
                    assert!((actual - (a + (b - a) * alpha)).abs() < 0.0001);
                }
            }
        }
        assert_eq!(
            FloatColor::new(-10.0, 300.0, f32::NAN).to_rgb(),
            RgbColor::new(0, 255, 0)
        );
    }

    #[test]
    fn hue_output_keeps_fractional_levels_and_still_reaches_black() {
        let dim = |level: f32| FloatColor::new(level, level, level).to_u16().1;
        assert!(dim(10.0) < dim(10.25) && dim(10.25) < dim(10.5));
        assert_eq!(dim(255.0), 65535);
        assert_eq!(dim(0.49), 0);
        for level in [1, 10, 128, 254] {
            let color = RgbColor::new(level, level, level);
            assert_eq!(FloatColor::from(color).to_u16(), color.to_u16());
        }
    }
}
