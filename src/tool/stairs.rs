//! The Stairs tool's four points, picked by [`crate::tool::map_wizard`]:
//! start, end, a width point and a height point, each kept where it can make
//! stairs.

use bevy::prelude::*;

use crate::common::stairs::{StairsShape, StairsStyle};
use crate::editor::editable::{FeatureTimeline, FeatureTrait, PointRef};
use crate::editor::stairs::{draw_collider, EditorStairs, STAIRS_COLOR};
use crate::tool::map_wizard::MapPick;
use crate::tool::tool_helpers::dashed_line;
use crate::tool::Tools;

/// Meters. The height point is kept at least this far above the start while picking, as a box
/// tool's corners are kept apart.
pub use crate::tool::room::LEAST_SIZE as LEAST_HEIGHT;

/// Meters. A run or width shorter than this is refused.
const SHORTEST: f32 = 1.0e-3;

/// The level distance from `a` to `b`.
fn level_distance(a: Vec3, b: Vec3) -> f32 {
    Vec2::new(b.x - a.x, b.z - a.z).length()
}

/// `point` at `level`'s height.
fn at_height_of(point: Vec3, level: Vec3) -> Vec3 {
    Vec3::new(point.x, level.y, point.z)
}

/// Where a pick at `cursor` lands, given the points before it: the end and width point level
/// with the start, and the height point at least [`LEAST_HEIGHT`] above it. `None` for an end on
/// the start or a width point in line with the run, seen from above.
pub fn placed(points: &[Vec3], cursor: Vec3) -> Option<Vec3> {
    match points {
        [start] => (level_distance(*start, cursor) >= SHORTEST).then(|| at_height_of(cursor, *start)),
        [start, end] => {
            let along = Vec2::new(end.x - start.x, end.z - start.z).normalize_or_zero();
            let off = Vec2::new(cursor.x - start.x, cursor.z - start.z);
            (along.perp_dot(off).abs() >= SHORTEST).then(|| at_height_of(cursor, *start))
        }
        [start, _, _] => Some(Vec3::new(cursor.x, cursor.y.max(start.y + LEAST_HEIGHT), cursor.z)),
        _ => Some(cursor),
    }
}

pub fn build(_: &Tools, steps: &[Vec<MapPick>], _: &FeatureTimeline) -> Option<Box<dyn FeatureTrait>> {
    let points: Vec<PointRef> = steps
        .iter()
        .filter_map(|picks| match picks.first()? {
            MapPick::Point { point, .. } => Some(point.clone()),
            _ => None,
        })
        .collect();
    let [start, end, width, height] = <[PointRef; 4]>::try_from(points).ok()?;
    Some(Box::new(EditorStairs::new(start, end, width, height)))
}

pub fn preview(gizmos: &mut Gizmos, points: &[Vec3], at: Vec3) {
    match points {
        [start] => {
            gizmos.line(*start, at, STAIRS_COLOR);
        }
        [start, end] => {
            gizmos.line(*start, *end, STAIRS_COLOR);
            if let Some(along) = (*end - *start).try_normalize() {
                let foot = *start + along * (at - *start).dot(along);
                dashed_line(gizmos, foot, at, STAIRS_COLOR, 0.15, 0.1);
            }
        }
        [start, end, width] => {
            let shape = StairsShape { start: *start, end: *end, width: *width, height: at, style: StairsStyle::default() };
            draw_collider(gizmos, &shape, STAIRS_COLOR);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_point_is_kept_level_with_the_start_but_the_height() {
        let start = Vec3::new(0.0, 1.0, 0.0);
        assert_eq!(placed(&[start], Vec3::new(4.0, 3.0, 0.0)), Some(Vec3::new(4.0, 1.0, 0.0)));
        let end = Vec3::new(4.0, 1.0, 0.0);
        assert_eq!(placed(&[start, end], Vec3::new(1.0, -2.0, 2.0)), Some(Vec3::new(1.0, 1.0, 2.0)));
        let width = Vec3::new(1.0, 1.0, 2.0);
        assert_eq!(placed(&[start, end, width], Vec3::new(2.0, 0.0, 0.0)), Some(Vec3::new(2.0, 1.0 + LEAST_HEIGHT, 0.0)));
        assert_eq!(placed(&[start, end, width], Vec3::new(2.0, 3.0, 0.0)), Some(Vec3::new(2.0, 3.0, 0.0)));
    }

    #[test]
    fn a_width_point_in_line_with_the_run_is_refused() {
        let picked = [Vec3::ZERO, Vec3::X * 4.0];
        assert!(placed(&picked, Vec3::new(2.0, 3.0, 0.0)).is_none(), "in line seen from above");
        assert!(placed(&picked, Vec3::new(2.0, 0.0, 1.0)).is_some());
        assert!(placed(&picked[..1], Vec3::ZERO).is_none());
    }
}
