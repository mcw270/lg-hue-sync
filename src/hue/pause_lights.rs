//! Other room lights that take a set look while a player is paused, then return to what they were.

use super::v2_request;
use crate::config::Config;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tracing::warn;

const FADE_MS: u64 = 400;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct PauseLight {
    /// The light's V2 resource UUID.
    pub id: String,
    /// Percent.
    pub brightness: f64,
    /// Colour temperature.
    pub mirek: u16,
}

/// A light's own look from before the pause, as the bridge takes it back.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedLight {
    id: String,
    look: Value,
}

/// A synced light's own look, by its device: CIE x, y and brightness as the stream sends them.
pub type SyncedLooks = HashMap<String, (u16, u16, u16)>;

/// Reads every light once, hands over the synced lights' own looks, then applies the pause look.
/// Returns what to restore. A light that can't be read is left alone.
pub fn apply(config: &Config, show_synced: impl FnOnce(SyncedLooks)) -> Vec<SavedLight> {
    let lights = match read_lights(config) {
        Ok(lights) => lights,
        Err(error) => {
            warn!("Lights could not be read for the pause: {error}");
            return Vec::new();
        }
    };
    show_synced(synced_looks(&lights));
    let find = |id: &str| lights.iter().find(|light| light["id"] == id);
    let saved: Vec<SavedLight> = config
        .pause_lights
        .iter()
        .filter_map(|light| {
            Some(SavedLight {
                id: light.id.clone(),
                look: look_of(find(&light.id)?)?,
            })
        })
        .collect();
    let looks = config
        .pause_lights
        .iter()
        .filter(|light| saved.iter().any(|before| before.id == light.id))
        .map(|light| (light.id.as_str(), pause_look(light)));
    put_all(config, looks.collect());
    saved
}

pub fn restore(config: &Config, saved: &[SavedLight]) {
    let looks = saved
        .iter()
        .map(|light| (light.id.as_str(), light.look.clone()));
    put_all(config, looks.collect());
}

fn pause_look(light: &PauseLight) -> Value {
    json!({
        "on": { "on": true },
        "dimming": { "brightness": light.brightness },
        "color_temperature": { "mirek": light.mirek },
        "dynamics": { "duration": FADE_MS },
    })
}

fn read_lights(config: &Config) -> Result<Vec<Value>> {
    let (mut reply, _) = v2_request(
        &config.bridge_ip,
        &config.username,
        "GET",
        "/clip/v2/resource/light",
        None,
        config.hue_trust(),
    )?;
    match reply["data"].take() {
        Value::Array(lights) => Ok(lights),
        _ => Err(anyhow!("the bridge listed no lights")),
    }
}

/// All at once, so the lights change together.
fn put_all(config: &Config, looks: Vec<(&str, Value)>) {
    thread::scope(|scope| {
        for (id, look) in &looks {
            scope.spawn(move || put(config, id, look));
        }
    });
}

fn put(config: &Config, id: &str, look: &Value) {
    if let Err(error) = v2_request(
        &config.bridge_ip,
        &config.username,
        "PUT",
        &format!("/clip/v2/resource/light/{id}"),
        Some(look),
        config.hue_trust(),
    ) {
        warn!("Pause light {id} could not be set: {error}");
    }
}

/// While its area streams, the bridge still reports the look a light had before.
fn synced_looks(lights: &[Value]) -> SyncedLooks {
    let scaled = |value: f64| (value.clamp(0.0, 1.0) * f64::from(u16::MAX)).round() as u16;
    lights
        .iter()
        .filter_map(|light| {
            let xy = &light["color"]["xy"];
            let brightness = if light["on"]["on"].as_bool()? {
                light["dimming"]["brightness"].as_f64()? / 100.0
            } else {
                0.0
            };
            Some((
                light["owner"]["rid"].as_str()?.to_owned(),
                (
                    scaled(xy["x"].as_f64()?),
                    scaled(xy["y"].as_f64()?),
                    scaled(brightness),
                ),
            ))
        })
        .collect()
}

/// Fades the synced lights between the picture and their own look over the open stream.
/// Both ends are sent as xy, since a fade can't mix colour spaces.
#[derive(Default)]
pub struct PauseFade {
    looks: Option<Arc<SyncedLooks>>,
    ends: Option<Instant>,
}

impl PauseFade {
    /// True on the frame that starts a pause.
    pub fn update(&mut self, looks: Option<Arc<SyncedLooks>>, now: Instant) -> bool {
        let (was_paused, is_paused) = (self.looks.is_some(), looks.is_some());
        self.looks = looks;
        if was_paused != is_paused {
            self.ends = Some(now + Duration::from_millis(FADE_MS));
        }
        is_paused && !was_paused
    }

    pub fn uses_xy(&self, now: Instant) -> bool {
        self.looks.is_some() || !self.remaining(now).is_zero()
    }

    pub fn remaining(&self, now: Instant) -> Duration {
        self.ends
            .map_or(Duration::ZERO, |end| end.saturating_duration_since(now))
    }

    pub fn look(&self, device: Option<&str>) -> Option<(u16, u16, u16)> {
        self.looks.as_ref()?.get(device?).copied()
    }
}

/// A light that is off takes no brightness or colour, so only that is kept.
fn look_of(light: &Value) -> Option<Value> {
    let is_on = light["on"]["on"].as_bool()?;
    let mut look = json!({ "on": { "on": is_on }, "dynamics": { "duration": FADE_MS } });
    if !is_on {
        return Some(look);
    }
    if let Some(brightness) = light["dimming"]["brightness"].as_f64() {
        look["dimming"] = json!({ "brightness": brightness });
    }
    let temperature = &light["color_temperature"];
    if let (Some(true), Some(mirek)) = (
        temperature["mirek_valid"].as_bool(),
        temperature["mirek"].as_u64(),
    ) {
        look["color_temperature"] = json!({ "mirek": mirek });
    } else if light["color"]["xy"].is_object() {
        look["color"] = json!({ "xy": light["color"]["xy"] });
    }
    Some(look)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_white_colour_and_off_looks_apart() {
        let white = json!({ "on": { "on": true }, "dimming": { "brightness": 40.0 },
            "color_temperature": { "mirek": 416, "mirek_valid": true },
            "color": { "xy": { "x": 0.48, "y": 0.41 } } });
        let look = look_of(&white).unwrap();
        assert_eq!(look["color_temperature"]["mirek"], 416);
        assert_eq!(look["dimming"]["brightness"], 40.0);
        assert!(look.get("color").is_none());

        let coloured = json!({ "on": { "on": true }, "dimming": { "brightness": 10.0 },
            "color_temperature": { "mirek": null, "mirek_valid": false },
            "color": { "xy": { "x": 0.2, "y": 0.5 } } });
        let look = look_of(&coloured).unwrap();
        assert_eq!(look["color"]["xy"]["y"], 0.5);
        assert!(look.get("color_temperature").is_none());

        let off = json!({ "on": { "on": false }, "dimming": { "brightness": 80.0 } });
        let look = look_of(&off).unwrap();
        assert_eq!(look["on"]["on"], false);
        assert!(look.get("dimming").is_none());

        assert!(look_of(&Value::Null).is_none());
    }

    #[test]
    fn synced_looks_follow_the_device_and_an_off_light_is_dark() {
        let lights = [
            json!({ "owner": { "rid": "strip" }, "on": { "on": true },
                "dimming": { "brightness": 50.0 }, "color": { "xy": { "x": 0.5, "y": 0.25 } } }),
            json!({ "owner": { "rid": "dark" }, "on": { "on": false },
                "dimming": { "brightness": 50.0 }, "color": { "xy": { "x": 0.5, "y": 0.25 } } }),
            json!({ "owner": { "rid": "white-only" }, "on": { "on": true },
                "dimming": { "brightness": 50.0 } }),
        ];
        let looks = synced_looks(&lights);
        assert_eq!(looks["strip"], (32768, 16384, 32768));
        assert_eq!(looks["dark"].2, 0);
        assert!(!looks.contains_key("white-only"));
    }

    #[test]
    fn fades_once_into_and_once_out_of_a_pause() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let looks = Some(Arc::new(HashMap::from([("strip".to_owned(), (1, 2, 3))])));
        let mut fade = PauseFade::default();
        assert!(!fade.update(None, start) && !fade.uses_xy(start));
        assert!(fade.update(looks.clone(), start));
        assert!(!fade.update(looks, at(100)));
        assert_eq!(
            fade.remaining(at(100)),
            Duration::from_millis(FADE_MS - 100)
        );
        assert_eq!(fade.look(Some("strip")), Some((1, 2, 3)));
        assert_eq!(fade.look(Some("other")), None);
        assert!(fade.uses_xy(at(5000)) && fade.remaining(at(5000)).is_zero());
        assert!(!fade.update(None, at(6000)));
        assert!(fade.uses_xy(at(6100)) && fade.look(Some("strip")).is_none());
        assert!(!fade.uses_xy(at(6000 + FADE_MS)));
    }
}
