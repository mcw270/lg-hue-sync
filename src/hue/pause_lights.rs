//! Other room lights that take a set look while a player is paused, then return to what they were.

use super::v2_request;
use crate::config::Config;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use tracing::warn;

const FADE_MS: u64 = 800;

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

/// Applies the pause look and returns what to restore. A light that can't be read is left alone.
pub fn apply(config: &Config) -> Vec<SavedLight> {
    let mut saved = Vec::new();
    for light in &config.pause_lights {
        let look = json!({
            "on": { "on": true },
            "dimming": { "brightness": light.brightness },
            "color_temperature": { "mirek": light.mirek },
            "dynamics": { "duration": FADE_MS },
        });
        match read_look(config, &light.id) {
            Ok(before) => {
                saved.push(SavedLight {
                    id: light.id.clone(),
                    look: before,
                });
                put(config, &light.id, &look);
            }
            Err(error) => warn!("Pause light {} could not be read: {error}", light.id),
        }
    }
    saved
}

pub fn restore(config: &Config, saved: &[SavedLight]) {
    for light in saved {
        put(config, &light.id, &light.look);
    }
}

fn read_look(config: &Config, id: &str) -> Result<Value> {
    let (reply, _) = v2_request(
        &config.bridge_ip,
        &config.username,
        "GET",
        &path(id),
        None,
        config.hue_trust(),
    )?;
    look_of(&reply["data"][0]).ok_or_else(|| anyhow!("the bridge sent no usable state"))
}

fn put(config: &Config, id: &str, look: &Value) {
    if let Err(error) = v2_request(
        &config.bridge_ip,
        &config.username,
        "PUT",
        &path(id),
        Some(look),
        config.hue_trust(),
    ) {
        warn!("Pause light {id} could not be set: {error}");
    }
}

fn path(id: &str) -> String {
    format!("/clip/v2/resource/light/{id}")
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
}
