//! What the wheel does in the editor viewports, shared by the map and prop editors.

use bevy::ecs::system::SystemParam;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::prelude::*;

use crate::common::settings::{Settings, DEFAULT_SCROLL_SPEED, SCROLL_SPEED_RANGE};

/// A trackpad reports pixels and a wheel lines; without this a trackpad flick
/// crosses the whole zoom range.
const PIXELS_PER_NOTCH: f32 = 40.0;

/// Zoom ratio per notch, about seven percent.
const ZOOM_PER_NOTCH: f32 = 1.0 / 15.0;

/// Radians, vertical.
pub const FREECAM_FOV: f32 = 35.5 * std::f32::consts::PI / 180.0;

/// Degrees.
const FOV_RANGE: std::ops::RangeInclusive<f32> = 30.0..=110.0;
const FOV_DEGREES_PER_NOTCH: f32 = 2.0;

/// Screen pixels' worth of depth an ortho view moves per notch, so a step shrinks as the view zooms in.
const DEPTH_PIXELS_PER_NOTCH: f32 = 40.0;

#[derive(SystemParam)]
pub struct Scroll<'w, 's> {
    wheel: MessageReader<'w, 's, MouseWheel>,
    settings: Option<Res<'w, Settings>>,
}

impl Scroll<'_, '_> {
    /// Notches since this system last asked, up positive, at the speeds in Settings. Ask once a
    /// frame whether or not it is used, or the unread ones all arrive later.
    ///
    /// `modify` is whether the modifier is held: macOS turns Shift and a wheel into a sideways
    /// scroll, so then whichever axis moved further counts.
    pub fn notches(&mut self, modify: bool) -> f32 {
        let speeds = self
            .settings
            .as_ref()
            .map_or((DEFAULT_SCROLL_SPEED, DEFAULT_SCROLL_SPEED), |settings| (settings.wheel_speed, settings.trackpad_speed));
        self.wheel.read().map(|event| notches_of(event, modify, speeds)).sum()
    }
}

/// `speeds` are the wheel's and the trackpad's, in percent.
fn notches_of(event: &MouseWheel, modify: bool, speeds: (u32, u32)) -> f32 {
    let along = if modify && event.x.abs() > event.y.abs() { event.x } else { event.y };
    let share = |percent: u32| percent.clamp(*SCROLL_SPEED_RANGE.start(), *SCROLL_SPEED_RANGE.end()) as f32 / 100.0;
    match event.unit {
        MouseScrollUnit::Line => along * share(speeds.0),
        MouseScrollUnit::Pixel => along / PIXELS_PER_NOTCH * share(speeds.1),
    }
}

/// What a distance or an ortho scale is multiplied by.
pub fn ratio(notches: f32) -> f32 {
    (1.0 + ZOOM_PER_NOTCH).powf(-notches)
}

pub fn narrow(perspective: &mut PerspectiveProjection, notches: f32) {
    let degrees = perspective.fov.to_degrees() - notches * FOV_DEGREES_PER_NOTCH;
    perspective.fov = degrees.clamp(*FOV_RANGE.start(), *FOV_RANGE.end()).to_radians();
}

/// `scale` is the ortho projection's.
pub fn move_in_depth(transform: &mut Transform, scale: f32, notches: f32) {
    let forward = transform.forward();
    transform.translation += forward * scale * DEPTH_PIXELS_PER_NOTCH * notches;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(unit: MouseScrollUnit, x: f32, y: f32) -> MouseWheel {
        MouseWheel { unit, x, y, window: Entity::PLACEHOLDER, phase: bevy::input::touch::TouchPhase::Moved }
    }

    #[test]
    fn each_device_has_its_own_speed() {
        let (line, pixel) = (event(MouseScrollUnit::Line, 0.0, 1.0), event(MouseScrollUnit::Pixel, 0.0, PIXELS_PER_NOTCH));
        assert_eq!(notches_of(&line, false, (100, 100)), 1.0);
        assert_eq!(notches_of(&pixel, false, (100, 100)), 1.0);
        assert_eq!(notches_of(&line, false, (200, 50)), 2.0);
        assert_eq!(notches_of(&pixel, false, (200, 50)), 0.5);
    }

    #[test]
    fn a_sideways_scroll_counts_only_with_the_modifier() {
        let sideways = event(MouseScrollUnit::Line, 1.0, 0.0);
        assert_eq!(notches_of(&sideways, false, (100, 100)), 0.0);
        assert_eq!(notches_of(&sideways, true, (100, 100)), 1.0);
    }

    #[test]
    fn the_field_of_view_stops_at_its_ends() {
        let mut perspective = PerspectiveProjection { fov: FREECAM_FOV, ..default() };
        narrow(&mut perspective, 1000.0);
        assert!((perspective.fov.to_degrees() - 30.0).abs() < 1e-3);
        narrow(&mut perspective, -1000.0);
        assert!((perspective.fov.to_degrees() - 110.0).abs() < 1e-3);
    }
}
