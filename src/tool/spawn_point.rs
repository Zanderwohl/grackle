//! Places [`SpawnPoint`] features. The point tool with a different feature at
//! the end; the shared half is [`crate::tool::point_placement`].

use bevy::app::App;
use bevy::prelude::*;
use crate::common::app_mode::AppMode;
use crate::common::team::Side;
use crate::common::class::{TALLEST_CLASS_EYE_HEIGHT, TALLEST_CLASS_HEIGHT};
use crate::editor::editable::{FeatureTrait, PointRef};
use crate::editor::spawn_point::{SpawnPoint, SpawnPointMarker};
use crate::game::body_mesh::BodyTint;
use crate::game::player::PlayerCamera;
use crate::game::skeleton::ShowBones;
use crate::tool::postcard_bake::PostcardBake;
use crate::tool::point_placement::PlaceablePoint;
use crate::tool::Tools;

pub struct SpawnPointPlugin;

impl Plugin for SpawnPointPlugin {
    fn build(&self, app: &mut App) {
        // Ungated: it has to notice the mode changing.
        app.add_systems(Update, hide_spawn_bodies_while_playing)
            .add_systems(Update, draw_spawn_sides.run_if(in_state(AppMode::Editor)));
    }
}

/// A ring at the feet in the side's color, drawn always rather than only when selected, so which half
/// of a mirrored map is whose can be read at a glance. A ring and not a tint: the preview stays green,
/// the one color no player is.
fn draw_spawn_sides(
    spawns: Query<(&GlobalTransform, &Side), With<SpawnPointMarker>>,
    mut gizmos: Gizmos,
) {
    for (placed, side) in &spawns {
        let ground = Isometry3d::new(placed.translation(), Quat::from_rotation_x(std::f32::consts::FRAC_PI_2));
        gizmos.circle(ground, 0.6, side.0.color());
    }
}

const SPAWN_BODY_ALPHA_IN_PLAY: f32 = 0.4;

/// Meters from a spawn's feet, sideways, within which the play camera counts as inside its body.
/// Wider than the hull, since the arms reach past it.
const INSIDE_SPAWN_RADIUS: f32 = 0.8;

/// Hidden in Play, where a player spawns inside it. With `F6` on it is drawn see-through, unless the
/// play camera is inside it. Always hidden from the postcards.
fn hide_spawn_bodies_while_playing(
    mode: Res<State<AppMode>>,
    postcards: Option<Res<PostcardBake>>,
    show: Option<Res<ShowBones>>,
    cameras: Query<&GlobalTransform, With<PlayerCamera>>,
    mut bodies: Query<(&GlobalTransform, &mut Visibility, &mut BodyTint), With<SpawnPointMarker>>,
) {
    let shooting = postcards.is_some_and(|postcards| postcards.is_shooting());
    let authoring = mode.get().is_authoring();
    let shown_in_play = *mode.get() == AppMode::Play && show.is_some_and(|show| show.0);
    let eye = cameras.iter().next().map(GlobalTransform::translation);
    let alpha = if shown_in_play { SPAWN_BODY_ALPHA_IN_PLAY } else { 1.0 };
    for (placed, mut visibility, mut tint) in &mut bodies {
        let feet = placed.translation();
        let eye_inside = eye.is_some_and(|eye| {
            let rise = eye.y - feet.y;
            (eye - feet).xz().length() < INSIDE_SPAWN_RADIUS && (0.0..=TALLEST_CLASS_HEIGHT).contains(&rise)
        });
        let shown = (authoring || (shown_in_play && !eye_inside)) && !shooting;
        let wanted = if shown { Visibility::Inherited } else { Visibility::Hidden };
        // Only on a change, so it does not mark every spawn changed each frame, nor rebuild its body.
        if *visibility != wanted {
            *visibility = wanted;
        }
        if tint.0.alpha() != alpha {
            tint.0.set_alpha(alpha);
        }
    }
}

impl PlaceablePoint for SpawnPoint {
    const TOOL: Tools = Tools::SpawnPoint;

    fn from_position(position: Vec3) -> Box<dyn FeatureTrait> {
        Box::new(SpawnPoint::new(position.x, position.y, position.z))
    }

    fn from_point_ref(point_ref: PointRef) -> Box<dyn FeatureTrait> {
        Box::new(SpawnPoint::from_point_ref(point_ref))
    }

    fn normal_color() -> Color {
        Color::srgb_u8(255, 214, 0)
    }

    fn relative_color() -> Color {
        Color::srgb_u8(255, 233, 120)
    }

    fn draw_preview(gizmos: &mut Gizmos, cursor: Vec3, color: Color) {
        gizmos.sphere(Isometry3d::from_translation(cursor), 0.15, color);
        gizmos.line(cursor, cursor + Vec3::Y * TALLEST_CLASS_HEIGHT, color);
        gizmos.sphere(
            Isometry3d::from_translation(cursor + Vec3::Y * TALLEST_CLASS_EYE_HEIGHT),
            0.12,
            color,
        );
    }
}
