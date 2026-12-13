//! Drawing a path: points chained by [`crate::tool::map_wizard`], each span
//! drawn as the kind chosen when its end was clicked. A floor path's points
//! are clicked on whatever surface is under the cursor; a floating path's on
//! a level plane at the last point's height, which the wheel raises and
//! lowers (`MapWizard::lift`). Enter or Done ends it; a click on its first
//! point closes it. Also lays every floor path onto the floor and draws every
//! path. See `documentation/paths.md`.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use crate::common::app_mode::AppMode;
use crate::editor::editable::{insert_if_changed, FeatureTimeline, FeatureTrait, PointRef};
use crate::editor::path::{drape, EditorPath, PathCurve, PathLay, PathLine, SpanKind, LIFT, LINE_COLOR, REACH_UP};
use crate::tool::bakes::BakedRoomGeometry;
use crate::tool::map_wizard::MapPick;
use crate::tool::show::GizmoVisibility;
use crate::tool::map_wizard::MapWizard;
use crate::tool::room::{Block, MapVolumes, Room, VolumeOrder};
use crate::tool::tool_helpers::{dashed_line, surface_below};
use crate::tool::Tools;

/// Meters from the first point within which a click closes the path.
const CLOSE_RADIUS: f32 = 0.3;

/// Meters between the chevrons that show which way a path runs.
const CHEVRON_SPACING: f32 = 2.0;

/// The dashed lines from a floating path's points down to the ground.
const DROP_COLOR: Color = Color::srgb_u8(160, 160, 160);

/// A floating point within this many meters of the ground under it has no line down.
const ON_THE_GROUND: f32 = 0.05;

pub struct PathPlugin;

impl Plugin for PathPlugin {
    fn build(&self, app: &mut App) {
        // Laid onto the floor in every mode, since a round is what will follow one.
        app.add_systems(Update, drape_paths)
            .add_systems(Update, (draw_paths.after(drape_paths), draw_drops).run_if(in_state(AppMode::Editor)));
    }
}

pub fn closes(points: &[Vec3], at: Vec3) -> bool {
    points.first().is_some_and(|first| closes_on(*first, points.len(), at))
}

/// Whether a click at `at` closes a chain of `ends` points on the one at `ring`.
/// Two would retrace one line.
pub fn closes_on(ring: Vec3, ends: usize, at: Vec3) -> bool {
    ends >= 3 && ring.distance(at) <= CLOSE_RADIUS
}

/// `kinds[i]` is the kind chosen when `picks[i]` was made.
pub fn build_shaped(lay: PathLay, picks: &[MapPick], kinds: &[SpanKind]) -> Option<EditorPath> {
    let (points, kinds, closed) = chain_of(picks, kinds);
    // The first point's kind draws no span.
    EditorPath::from_chain_laid(lay, &points, kinds.get(1..).unwrap_or_default(), closed)
}

/// The points picked, the kind chosen with each point and with the close,
/// and whether the chain closes; `kinds[i]` is the kind chosen when `picks[i]` was made.
pub fn chain_of(picks: &[MapPick], kinds: &[SpanKind]) -> (Vec<(PointRef, Vec3)>, Vec<SpanKind>, bool) {
    let mut points = Vec::new();
    let mut chosen = Vec::new();
    let mut closed = false;
    for (index, pick) in picks.iter().enumerate() {
        match pick {
            MapPick::Point { at, absolute: true, .. } => points.push((PointRef::absolute(at.x, at.y, at.z), *at)),
            MapPick::Point { point, at, .. } => points.push((point.clone(), *at)),
            MapPick::Close => closed = true,
            MapPick::Feature(_) => continue,
        }
        chosen.push(kinds.get(index).copied().unwrap_or_default());
    }
    (points, chosen, closed)
}

/// Every span a line. `finish` builds the path tool with [`build_shaped`];
/// this is the entry's builder.
pub fn build(tool: &Tools, steps: &[Vec<MapPick>], _: &FeatureTimeline) -> Option<Box<dyn FeatureTrait>> {
    let lay = PathLay::of_tool(tool).unwrap_or_default();
    Some(Box::new(build_shaped(lay, steps.first()?, &[])?))
}

pub fn preview(gizmos: &mut Gizmos, points: &[Vec3], next: Vec3) {
    let Some(first) = points.first() else { return };
    preview_shaped(gizmos, PathLay::Floor, None, points, next, &[], SpanKind::Line, (*first, points.len()));
}

/// Each pick's kind draws the span ending at it. `false` when the picks add nothing.
pub fn extend_with(path: &mut EditorPath, picks: &[MapPick], kinds: &[SpanKind]) -> bool {
    let (points, kinds, closed) = chain_of(picks, kinds);
    if points.is_empty() && !closed {
        return false;
    }
    path.extend(&points, &kinds, closed);
    true
}

/// `points` are those picked, run on from `base`'s end when extending it.
/// `ring` is where a click closes the chain and how many points it has, as
/// [`closes_on`] takes them.
#[allow(clippy::too_many_arguments)]
pub fn preview_shaped(gizmos: &mut Gizmos, lay: PathLay, base: Option<&EditorPath>, points: &[Vec3], next: Vec3, kinds: &[SpanKind], kind: SpanKind, ring: (Vec3, usize)) {
    let Some(start) = base.and_then(|path| path.node_at(path.end())).or(points.first().copied()) else { return };
    let closing = closes_on(ring.0, ring.1, next);
    let placed = |at: Vec3| MapPick::Point { point: PointRef::absolute(at.x, at.y, at.z), at, absolute: true };
    let mut picks: Vec<MapPick> = points.iter().copied().map(placed).collect();
    picks.push(if closing { MapPick::Close } else { placed(next) });
    let mut kinds = kinds.to_vec();
    kinds.resize(points.len(), SpanKind::Line);
    kinds.push(kind);
    // Built as finishing would build it, so a curve leaves an extended path's end as it will.
    let built = match base {
        Some(path) => {
            let mut path = path.clone();
            extend_with(&mut path, &picks, &kinds).then_some(path)
        }
        None => build_shaped(lay, &picks, &kinds),
    };
    let pending = Color::srgb_u8(60, 120, 255);
    if let Some(path) = built {
        for run in path.curve() {
            gizmos.linestrip(run.iter().copied(), LINE_COLOR);
        }
    } else {
        dashed_line(gizmos, points.last().copied().unwrap_or(start), next, pending, 0.15, 0.1);
    }
    let circle = Isometry3d::new(ring.0, Quat::from_rotation_arc(Vec3::Z, Vec3::Y));
    gizmos.circle(circle, CLOSE_RADIUS, if closing { Color::srgb_u8(100, 255, 100) } else { pending });
}

/// Re-lays a path when its curve changes or a room it is over, or was over,
/// is baked again.
fn drape_paths(
    paths: Query<(Entity, &PathCurve, Option<&PathLay>)>,
    changed: Query<(), Or<(Changed<PathCurve>, Changed<PathLay>)>>,
    rooms: Query<&BakedRoomGeometry>,
    rebaked: Query<(Entity, &BakedRoomGeometry), Changed<BakedRoomGeometry>>,
    mut unbaked: RemovedComponents<BakedRoomGeometry>,
    mut seen: Local<HashMap<Entity, (Vec3, Vec3)>>,
    mut commands: Commands,
) {
    // A room's old box counts too: a path on a room that moved away must come off it.
    let mut moved: Vec<(Vec3, Vec3)> = Vec::new();
    for (entity, baked) in &rebaked {
        moved.extend(match baked.bounds {
            Some(bounds) => seen.insert(entity, bounds),
            None => seen.remove(&entity),
        });
        moved.extend(baked.bounds);
    }
    for entity in unbaked.read() {
        moved.extend(seen.remove(&entity));
    }
    for (entity, curve, lay) in &paths {
        let floating = lay == Some(&PathLay::Floating);
        let over_a_change = !floating && moved.iter().any(|bounds| curve.0.iter().any(|run| reaches(run, *bounds)));
        if !over_a_change && !changed.contains(entity) {
            continue;
        }
        let line = match floating {
            // Lifted as a draped line is, so one drawn along a floor stays above it.
            true => PathLine(curve.0.iter().map(|run| run.iter().map(|at| *at + Vec3::Y * LIFT).collect()).collect()),
            false => PathLine(curve.0.iter().map(|run| drape(run, floors_under(run, &rooms).into_iter())).collect()),
        };
        insert_if_changed(&mut commands.entity(entity), line);
    }
}

/// Whether `bounds` is across the floor from `run` and not wholly above its reach.
fn reaches(run: &[Vec3], (min, max): (Vec3, Vec3)) -> bool {
    let (low, high) = run.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
    min.x <= high.x && max.x >= low.x && min.z <= high.z && max.z >= low.z && min.y <= high.y + REACH_UP
}

fn floors_under<'a>(run: &[Vec3], rooms: &'a Query<&BakedRoomGeometry>) -> Vec<&'a crate::common::world_surface::Face> {
    rooms
        .iter()
        .filter(|room| room.bounds.is_some_and(|bounds| reaches(run, bounds)))
        .flat_map(|room| room.faces.iter())
        .collect()
}

/// The ground under each point last asked about. Each is a ray cast against
/// the map, so a point is cast again only when it moves or the map changes.
#[derive(Default)]
struct Drops {
    grounds: Vec<(Vec3, Option<Vec3>)>,
    /// Rooms, blocks and flights last seen, so a removal is a change.
    volumes: usize,
}

/// What a drop line is cast against: the rooms, blocks and flights of stairs.
#[derive(bevy::ecs::system::SystemParam)]
struct MapShape<'w, 's> {
    volumes: MapVolumes<'w, 's>,
    counted: Query<'w, 's, (), Or<(With<Room>, With<Block>, With<crate::common::stairs::Stairs>)>>,
    changed: Query<'w, 's, (), Or<(Changed<Room>, Changed<Block>, Changed<crate::common::stairs::Stairs>, Changed<VolumeOrder>)>>,
}

/// Each point of the selected floating path, and each point placed so far by
/// the Floating Path tool, with a gray dashed line down to the ground under it.
fn draw_drops(
    features: Res<FeatureTimeline>,
    tool: Option<Res<State<Tools>>>,
    wizard: Option<Res<MapWizard>>,
    visibility: Res<GizmoVisibility>,
    map: MapShape,
    mut drops: Local<Drops>,
    mut gizmos: Gizmos,
) {
    if !visibility.paths {
        return;
    }
    let selected = features
        .selected_feature()
        .and_then(|id| features.get_feature(&id))
        .and_then(|feature| feature.object().path())
        .filter(|path| path.lay() == PathLay::Floating);
    let mut points: Vec<Vec3> = selected.map(|path| path.handles().into_iter().map(|(_, at, _)| at).collect()).unwrap_or_default();
    if let (Some(tool), Some(wizard)) = (tool, wizard)
        && *tool.get() == Tools::FloatingPath
    {
        points.extend(wizard.chain_points(&features));
    }
    if points.is_empty() {
        return;
    }
    let counted = map.counted.iter().len();
    let map_changed = !map.changed.is_empty() || counted != drops.volumes;
    let known = |at: &Vec3| (!map_changed).then(|| drops.grounds.iter().find(|(seen, _)| seen == at).map(|(_, ground)| *ground)).flatten();
    if points.len() != drops.grounds.len() || map_changed || points.iter().zip(&drops.grounds).any(|(at, (seen, _))| at != seen) {
        let mut cast: Option<(Vec<_>, Vec<_>)> = None;
        let grounds = points
            .iter()
            .map(|at| {
                let ground = known(at).unwrap_or_else(|| {
                    let (volumes, stairs) = cast.get_or_insert_with(|| (map.volumes.volumes(), map.volumes.stairs_faces()));
                    surface_below(volumes, stairs, *at).filter(|ground| at.y - ground.y > ON_THE_GROUND)
                });
                (*at, ground)
            })
            .collect();
        *drops = Drops { grounds, volumes: counted };
    }
    for (at, ground) in &drops.grounds {
        if let Some(ground) = ground {
            dashed_line(&mut gizmos, *at, *ground, DROP_COLOR, 0.15, 0.1);
        }
    }
}

fn draw_paths(paths: Query<&PathLine>, visibility: Res<GizmoVisibility>, mut gizmos: Gizmos) {
    if !visibility.paths {
        return;
    }
    for run in paths.iter().flat_map(|line| line.0.iter()) {
        gizmos.linestrip(run.iter().copied(), LINE_COLOR);
        for (at, along) in chevrons(run) {
            // Level across the run, or along `x` where the run is straight up.
            let across = Vec3::new(-along.z, 0.0, along.x).try_normalize().unwrap_or(Vec3::X) * 0.15;
            let back = at - along * 0.2;
            gizmos.line(back + across, at, LINE_COLOR);
            gizmos.line(back - across, at, LINE_COLOR);
        }
    }
}

/// Every [`CHEVRON_SPACING`] meters and at the end, with the run's direction.
fn chevrons(run: &[Vec3]) -> Vec<(Vec3, Vec3)> {
    let mut out = Vec::new();
    let mut until = CHEVRON_SPACING;
    let mut walked = 0.0;
    for pair in run.windows(2) {
        let step = pair[0].distance(pair[1]);
        let Some(along) = (pair[1] - pair[0]).try_normalize() else {
            walked += step;
            continue;
        };
        while walked + step >= until {
            out.push((pair[0].lerp(pair[1], (until - walked) / step), along));
            until += CHEVRON_SPACING;
        }
        walked += step;
    }
    if let Some(pair) = run.windows(2).last()
        && let Some(along) = (pair[1] - pair[0]).try_normalize()
    {
        out.push((pair[1], along));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(at: Vec3) -> MapPick {
        MapPick::Point { point: PointRef::absolute(at.x, at.y, at.z), at, absolute: true }
    }

    #[test]
    fn each_span_is_drawn_as_the_kind_chosen_when_its_end_was_clicked() {
        let picks = [point(Vec3::ZERO), point(Vec3::new(4.0, 0.0, 0.0)), point(Vec3::new(8.0, 0.0, 4.0))];
        let path = build_shaped(PathLay::Floor, &picks, &[SpanKind::Arc, SpanKind::Line, SpanKind::Arc]).unwrap();
        let kinds: Vec<SpanKind> = path.spans().iter().map(|span| span.shape.kind()).collect();
        assert_eq!(kinds, vec![SpanKind::Line, SpanKind::Arc], "the first point's kind is no span's");
    }

    #[test]
    fn extending_takes_each_picks_kind_for_its_span_and_closes_on_the_start() {
        let mut path = build_shaped(PathLay::Floor, &[point(Vec3::ZERO), point(Vec3::X * 4.0)], &[]).unwrap();
        assert!(!extend_with(&mut path, &[], &[]), "no picks add nothing");
        let picks = [point(Vec3::new(4.0, 0.0, 4.0)), MapPick::Close];
        assert!(extend_with(&mut path, &picks, &[SpanKind::Arc, SpanKind::Line]));
        let kinds: Vec<SpanKind> = path.spans().iter().map(|span| span.shape.kind()).collect();
        assert_eq!(kinds, vec![SpanKind::Line, SpanKind::Arc, SpanKind::Line], "the first pick's kind is its own span's");
        assert!(path.is_closed());
    }

    #[test]
    fn a_click_on_the_first_point_closes_once_there_are_three() {
        assert!(!closes(&[Vec3::ZERO, Vec3::X * 4.0], Vec3::ZERO), "two would retrace one line");
        assert!(closes(&[Vec3::ZERO, Vec3::X * 4.0, Vec3::Z * 4.0], Vec3::new(0.1, 0.0, 0.1)));
        let path = build_shaped(PathLay::Floor, &[point(Vec3::ZERO), point(Vec3::X * 4.0), point(Vec3::new(4.0, 0.0, 4.0)), MapPick::Close], &[]).unwrap();
        assert_eq!(path.end(), path.start());
        assert_eq!(path.spans().len(), 3);
    }

    #[test]
    fn chevrons_run_along_a_path_and_mark_its_end() {
        let run = [Vec3::ZERO, Vec3::new(5.0, 0.0, 0.0)];
        let marks = chevrons(&run);
        assert_eq!(marks.len(), 3, "at 2 m, 4 m and the end");
        assert!(marks.iter().all(|(_, along)| *along == Vec3::X));
        assert_eq!(marks.last().unwrap().0, Vec3::new(5.0, 0.0, 0.0));
    }
}
