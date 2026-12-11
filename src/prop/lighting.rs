//! The prop editor's lights: a sun, an ambient term and three lamps, edited in the Context tab.
//! They are this machine's, not the prop's, so opening another prop keeps them; they are kept in
//! `assets/user/prop_lighting.toml` (or `prop_lighting-{n}.toml` for `--profile N`), written half
//! a second after the last change. The animation editor stands on the same stage, so it is lit
//! the same way.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::assets::USER_PACK;
use crate::common::player_settings::Profile;
use crate::common::sky::SunPosition;

/// Meters a lamp reaches. Far past anything a prop editor frames.
pub const LAMP_RANGE: f32 = 200.0;

pub const LAMPS: usize = 3;

const WHITE: [f32; 3] = [1.0, 1.0, 1.0];

/// Seconds unchanged before the lights are written, so a drag is one write.
const WRITE_AFTER_SECONDS: f32 = 0.5;

#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PropLighting {
    pub sun: SunPosition,
    /// Lux on a surface square on to it.
    pub sun_intensity: f32,
    /// In `GlobalAmbientLight::brightness` units.
    pub ambient: f32,
    pub lamps: [Lamp; LAMPS],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lamp {
    /// Meters, in prop space.
    pub at: [f32; 3],
    /// Lumens; 0 is off.
    pub intensity: f32,
    /// Linear RGB.
    pub color: [f32; 3],
}

impl Default for Lamp {
    fn default() -> Self {
        Self { at: [0.0, 2.0, 0.0], intensity: 0.0, color: WHITE }
    }
}

impl Default for PropLighting {
    fn default() -> Self {
        LightPreset::Studio.lighting()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightPreset {
    Daytime,
    Studio,
}

impl LightPreset {
    pub const ALL: [LightPreset; 2] = [LightPreset::Daytime, LightPreset::Studio];

    pub fn name(self) -> String {
        match self {
            LightPreset::Daytime => crate::get!("prop.context.presets.daytime"),
            LightPreset::Studio => crate::get!("prop.context.presets.studio"),
        }
    }

    pub fn lighting(self) -> PropLighting {
        match self {
            LightPreset::Daytime => PropLighting {
                sun: SunPosition::default(),
                sun_intensity: 8_000.0,
                ambient: 400.0,
                lamps: [
                    Lamp { at: [2.0, 3.0, 3.0], intensity: 0.0, color: WHITE },
                    Lamp { at: [-3.0, 1.0, 2.0], intensity: 0.0, color: WHITE },
                    Lamp { at: [0.0, 2.0, -3.0], intensity: 0.0, color: WHITE },
                ],
            },
            // A key, a fill from below the other side, and a rim from behind, with no sun.
            LightPreset::Studio => PropLighting {
                sun: SunPosition::default(),
                sun_intensity: 0.0,
                ambient: 100.0,
                lamps: [
                    Lamp { at: [2.0, 3.0, 3.0], intensity: 1_600_000.0, color: WHITE },
                    Lamp { at: [-3.0, -1.0, 2.0], intensity: 500_000.0, color: WHITE },
                    Lamp { at: [0.0, 2.0, -3.0], intensity: 600_000.0, color: WHITE },
                ],
            },
        }
    }
}

#[derive(Component)]
pub(crate) struct PropSun;

#[derive(Component)]
pub(crate) struct PropLamp(pub usize);

pub(crate) fn spawn_lights(commands: &mut Commands, marker: impl Bundle + Clone) {
    commands.spawn((marker.clone(), PropSun, DirectionalLight { shadow_maps_enabled: false, ..default() }));
    for index in 0..LAMPS {
        commands.spawn((
            marker.clone(),
            PropLamp(index),
            PointLight { range: LAMP_RANGE, shadow_maps_enabled: false, ..default() },
            // A light lights only its own layers.
            bevy::camera::visibility::RenderLayers::from_layers(&[
                crate::common::render_layers::WORLD,
                crate::common::render_layers::FIRST_PERSON,
            ]),
        ));
    }
}

/// A directional light reaches every render layer, so the sun is off while a thumbnail is taken.
/// The studio's camera has its own ambient.
pub(crate) fn follow_the_lighting(
    lighting: Res<PropLighting>,
    thumbnails: Option<Res<crate::prop::thumbnail::Thumbnails>>,
    mut sun: Query<(&mut DirectionalLight, &mut Transform), (With<PropSun>, Without<PropLamp>)>,
    mut lamps: Query<(&PropLamp, &mut PointLight, &mut Transform), Without<PropSun>>,
) {
    let lux = if thumbnails.is_some_and(|t| t.is_sitting()) { 0.0 } else { lighting.sun_intensity };
    for (mut light, mut transform) in &mut sun {
        if light.illuminance != lux {
            light.illuminance = lux;
        }
        let wanted = sun_transform(lighting.sun);
        if *transform != wanted {
            *transform = wanted;
        }
    }
    for (lamp, mut light, mut transform) in &mut lamps {
        let Some(settings) = lighting.lamps.get(lamp.0) else { continue };
        if light.intensity != settings.intensity {
            light.intensity = settings.intensity;
        }
        let [r, g, b] = settings.color;
        let color = Color::linear_rgb(r, g, b);
        if light.color != color {
            light.color = color;
        }
        let at = Vec3::from_array(settings.at);
        if transform.translation != at {
            transform.translation = at;
        }
    }
}

/// A directional light shines along its `-Z`.
fn sun_transform(sun: SunPosition) -> Transform {
    let toward = sun.toward();
    let up = if toward.y.abs() > 0.999 { Vec3::Z } else { Vec3::Y };
    Transform::default().looking_to(-toward, up)
}

fn path(profile: Profile) -> PathBuf {
    let file = match profile.0 {
        None => "prop_lighting.toml".to_owned(),
        Some(n) => format!("prop_lighting-{n}.toml"),
    };
    Path::new(USER_PACK).join(file)
}

/// The app binary only, so tests write nothing.
pub struct PropLightingFilePlugin;

impl Plugin for PropLightingFilePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PropLighting>()
            .init_resource::<LightingFile>()
            .add_systems(PreStartup, load_the_lighting)
            .add_systems(Update, save_the_lighting);
    }
}

#[derive(Resource, Default)]
struct LightingFile {
    path: Option<PathBuf>,
    /// What was last seen, and since when in real seconds.
    seen: Option<(PropLighting, f32)>,
    written: Option<PropLighting>,
}

fn load_the_lighting(profile: Option<Res<Profile>>, mut lighting: ResMut<PropLighting>, mut file: ResMut<LightingFile>) {
    let at = path(profile.as_deref().copied().unwrap_or_default());
    if let Ok(text) = std::fs::read_to_string(&at) {
        match toml::from_str::<PropLighting>(&text) {
            Ok(read) => *lighting = read,
            Err(e) => warn!("{} will not read, so the prop editor's lights start from the defaults: {e}", at.display()),
        }
    }
    file.written = Some(lighting.clone());
    file.path = Some(at);
}

fn save_the_lighting(lighting: Res<PropLighting>, time: Res<Time<Real>>, mut file: ResMut<LightingFile>) {
    let now = time.elapsed_secs();
    if file.seen.as_ref().is_none_or(|(seen, _)| seen != &*lighting) {
        file.seen = Some((lighting.clone(), now));
    }
    let Some((current, since)) = &file.seen else { return };
    if file.written.as_ref() == Some(current) || now - since < WRITE_AFTER_SECONDS {
        return;
    }
    let current = current.clone();
    if let Some(at) = &file.path {
        let written = toml::to_string_pretty(&current)
            .map_err(|e| e.to_string())
            .and_then(|text| std::fs::write(at, text).map_err(|e| e.to_string()));
        if let Err(e) = written {
            error!("Could not save the prop editor's lights to {}: {e}", at.display());
        }
    }
    // Not tried again until they change, whether or not the write went through.
    file.written = Some(current);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lighting_survives_its_file() {
        for preset in LightPreset::ALL {
            let lighting = preset.lighting();
            let text = toml::to_string_pretty(&lighting).unwrap();
            assert_eq!(toml::from_str::<PropLighting>(&text).unwrap(), lighting);
        }
        assert_eq!(toml::from_str::<PropLighting>("").unwrap(), PropLighting::default());
    }

    #[test]
    fn the_sun_shines_away_from_where_it_stands() {
        for altitude in [0.0, 45.0, 90.0] {
            let sun = SunPosition { altitude, azimuth: 30.0 };
            let shining = sun_transform(sun).forward();
            assert!(shining.dot(-sun.toward()) > 0.999, "at {altitude}°");
        }
    }
}
