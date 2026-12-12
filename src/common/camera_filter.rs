//! What the play view's world is drawn as, for level designers: Settings → Developer → Filter,
//! or the Next Filter and Previous Filter keys. The HUD and the viewmodel are never filtered.
//! Drawn by [`crate::game::camera_filter`].

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::RenderApp;
use serde::{Deserialize, Serialize};

use crate::common::app_mode::AppMode;

#[derive(Resource, ExtractResource, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[extract_app(RenderApp)]
#[serde(rename_all = "lowercase")]
pub enum CameraFilter {
    #[default]
    None,
    /// Everything as its luminance.
    Monochrome,
    /// Every surface white, so what is left is the light falling on it: the lightmap on walls,
    /// the air's light on things that move.
    Light,
    /// Red, green and blue are the absolute dot products of the surface normal with world X, Y
    /// and Z, so a face and the face opposite it are the same color.
    Normal,
    /// Everything as a gray of the same OKLab lightness, so what reads as contrast to the eye can
    /// be checked, not only the difference in luminance.
    Lightness,
    /// The map's walls as triangle edges colored by distance. Drawn by [`crate::game::wireframe`].
    Wireframe,
}

impl CameraFilter {
    pub const ALL: [CameraFilter; 6] = [
        CameraFilter::None,
        CameraFilter::Monochrome,
        CameraFilter::Light,
        CameraFilter::Normal,
        CameraFilter::Lightness,
        CameraFilter::Wireframe,
    ];

    pub fn name(self) -> &'static str {
        match self {
            CameraFilter::None => "none",
            CameraFilter::Monochrome => "monochrome",
            CameraFilter::Light => "light",
            CameraFilter::Normal => "normal",
            CameraFilter::Lightness => "lightness",
            CameraFilter::Wireframe => "wireframe",
        }
    }

    /// The number the shaders switch on. Matches `camera_filter.wesl` and `air_lit.wesl`.
    pub fn code(self) -> u32 {
        match self {
            CameraFilter::None => 0,
            CameraFilter::Monochrome => 1,
            CameraFilter::Light => 2,
            CameraFilter::Normal => 3,
            CameraFilter::Lightness => 4,
            CameraFilter::Wireframe => 5,
        }
    }

    pub fn is_post_process(self) -> bool {
        matches!(self, CameraFilter::Monochrome | CameraFilter::Normal | CameraFilter::Lightness)
    }

    pub fn stepped(self, step: i32) -> CameraFilter {
        let count = Self::ALL.len() as i32;
        let here = Self::ALL.iter().position(|filter| *filter == self).unwrap_or(0) as i32;
        Self::ALL[(here + step).rem_euclid(count) as usize]
    }
}

/// Only in Play, where the play view is up.
pub fn in_force(filter: Option<&CameraFilter>, mode: Option<&State<AppMode>>) -> CameraFilter {
    match (filter, mode) {
        (Some(filter), Some(mode)) if *mode.get() == AppMode::Play => *filter,
        _ => CameraFilter::None,
    }
}

/// The white a room's slot is painted with while [`CameraFilter::Light`] is in force.
#[derive(SystemParam)]
pub struct LightOnly<'w, 's> {
    filter: Option<Res<'w, CameraFilter>>,
    mode: Option<Res<'w, State<AppMode>>>,
    white: Local<'s, Option<Handle<crate::common::air_lit::LitMaterial>>>,
}

impl LightOnly<'_, '_> {
    /// Takes the `ResMut` rather than the assets, so a frame that makes nothing marks nothing changed.
    pub fn white(&mut self, standard: &mut ResMut<Assets<crate::common::air_lit::LitMaterial>>) -> Option<Handle<crate::common::air_lit::LitMaterial>> {
        if in_force(self.filter.as_deref(), self.mode.as_deref()) != CameraFilter::Light {
            return None;
        }
        let white = self.white.get_or_insert_with(|| {
            standard.add(crate::common::air_lit::map_lit(StandardMaterial {
                base_color: Color::WHITE,
                perceptual_roughness: 1.0,
                metallic: 0.0,
                reflectance: 0.0,
                ..default()
            }))
        });
        Some(white.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_wraps_both_ways() {
        assert_eq!(CameraFilter::None.stepped(-1), CameraFilter::Wireframe);
        assert_eq!(CameraFilter::Wireframe.stepped(1), CameraFilter::None);
        assert_eq!(CameraFilter::Monochrome.stepped(1), CameraFilter::Light);
    }
}
