//! The Model tab: the prop a body is drawn from, and which of its bodies rides which bone. While the
//! tab is up the View draws the model see-through over the bones in place of the body, a click on a
//! prop body picks it, and a click on a bone then binds it there. See
//! `documentation/character-editing.md`.

use bevy::camera::visibility::RenderLayers;
use bevy::mesh::{Indices, VertexAttributeValues};
use bevy::prelude::*;

use super::{CharacterBody, CharacterCamera, CharacterEditor, CharacterGizmos, Pane, FOV};
use crate::common::render_layers;
use crate::common::skeleton::rig::{Build, Part, Pose, Skeleton};
use crate::prop::archetype::Archetype;
use crate::prop::document::{self, PropDoc};
use crate::prop::feature::BodyRef;
use crate::prop::surface::Surface;

/// The model's opacity while its parts are edited, so the bones show through it.
const SEE_THROUGH: f32 = 0.35;
const PICKED: Color = Color::srgba(1.0, 0.85, 0.2, 0.6);
/// A body that rides no bone, which a match does not draw.
const UNBOUND: Color = Color::srgba(0.95, 0.15, 0.1, 0.5);
/// Points from a bone that a click still lands on it.
const BONE_PICK_POINTS: f32 = 8.0;

/// A click in the View while parts are edited, for [`pick_in_the_view`], which has the camera.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewClick {
    /// From `-1` at the left and bottom to `1` at the right and top.
    pub at: Vec2,
    /// The View's width over its height.
    pub aspect: f32,
    /// The View's height in egui points.
    pub points_high: f32,
}

/// A prop body as the tab shows it.
pub struct Piece {
    pub body: BodyRef,
    pub name: String,
    meshes: Vec<(Surface, Mesh)>,
    /// In the prop's frame, which is the body's: feet at the origin, facing `-Z`.
    triangles: Vec<[Vec3; 3]>,
    /// The middle of its surface, by area.
    pub center: Vec3,
}

#[derive(Resource, Default)]
pub struct CharacterModel {
    /// The model last read, and its bodies or why it could not be read.
    read: Option<(String, Result<Vec<Piece>, String>)>,
    /// Every pack's character props, read when the mode opens.
    choices: Option<Vec<String>>,
    /// Overlay entities, each a surface of a piece by index.
    overlay: Vec<(Entity, usize, Handle<StandardMaterial>)>,
    overlay_of: Option<String>,
    picked_look: Option<Handle<StandardMaterial>>,
    unbound_look: Option<Handle<StandardMaterial>>,
}

impl CharacterModel {
    /// The bodies of `name`, once read; `Err` names why it could not be.
    pub fn pieces(&self, name: &str) -> Option<&Result<Vec<Piece>, String>> {
        self.read.as_ref().filter(|(read, _)| read == name).map(|(_, pieces)| pieces)
    }

    pub fn choices(&self) -> &[String] {
        self.choices.as_deref().unwrap_or_default()
    }
}

/// The part riding `body`, if any.
pub fn bone_of<'a>(build: &'a Build, body: BodyRef) -> Option<&'a str> {
    build.parts.iter().find(|part| names(part, body)).map(|part| part.bone.as_str())
}

pub fn names(part: &Part, body: BodyRef) -> bool {
    (part.feature, part.index, part.of) == (body.feature.0, body.index, body.of)
}

pub fn body_of(part: &Part) -> BodyRef {
    BodyRef { feature: crate::prop::feature::PropFeatureId(part.feature), index: part.index, of: part.of }
}

/// Puts `body` on `bone`, or on none, replacing whatever it rode.
pub fn bind(build: &mut Build, body: BodyRef, bone: Option<&str>) {
    build.parts.retain(|part| !names(part, body));
    if let Some(bone) = bone {
        build.parts.push(Part { feature: body.feature.0, index: body.index, of: body.of, bone: bone.to_owned() });
    }
}

/// For each piece, the bone whose rest segment is nearest its center.
pub fn nearest_bones(skeleton: &Skeleton, pieces: &[Piece]) -> Vec<&'static str> {
    let rest = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY);
    pieces
        .iter()
        .filter_map(|piece| {
            rest.iter()
                .map(|bone| (bone.name, distance_to_segment(piece.center, bone.head, bone.tail)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(name, _)| name)
        })
        .collect()
}

fn distance_to_segment(point: Vec3, a: Vec3, b: Vec3) -> f32 {
    let along = b - a;
    let t = ((point - a).dot(along) / along.length_squared().max(f32::EPSILON)).clamp(0.0, 1.0);
    point.distance(a + along * t)
}

/// Where a piece is drawn relative to the body's root: carried by its bone from the rest pose, or
/// where it was modeled when it rides none.
fn placement(skeleton: &Skeleton, pose: &Pose, build: &Build, body: BodyRef) -> Transform {
    let Some(index) = bone_of(build, body).and_then(|bone| skeleton.index_of(bone)) else {
        return Transform::IDENTITY;
    };
    let rest = skeleton.posed_bone(&Pose::rest(), &Transform::IDENTITY, index);
    let posed = skeleton.posed_bone(pose, &Transform::IDENTITY, index);
    let rest = Transform::from_translation(rest.head).with_rotation(rest.rotation);
    let posed = Transform::from_translation(posed.head).with_rotation(posed.rotation);
    Transform::from_matrix(posed.to_matrix() * rest.to_matrix().inverse())
}

/// A prop's bodies, named by their features.
pub fn pieces(doc: &PropDoc) -> Vec<Piece> {
    let evaluated = doc.evaluate();
    evaluated
        .bodies
        .iter()
        .map(|(body, solid)| {
            let meshes = solid.meshes();
            let triangles: Vec<[Vec3; 3]> = meshes.iter().flat_map(|(_, mesh)| triangles_of(mesh)).collect();
            let (weighted, area) = triangles.iter().fold((Vec3::ZERO, 0.0), |(sum, total), [a, b, c]| {
                let area = (*b - *a).cross(*c - *a).length() * 0.5;
                (sum + (*a + *b + *c) / 3.0 * area, total + area)
            });
            let feature = doc.features.iter().find(|feature| feature.id == body.feature);
            let mut name = feature
                .map(|feature| feature.name.clone())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| crate::get!("character_editor.model.body_number", "id", body.feature.0));
            if body.of > 1 {
                name = crate::get!("character_editor.model.body_of", "name", name, "index", body.index + 1);
            }
            Piece { body: *body, name, meshes, triangles, center: weighted / area.max(f32::EPSILON) }
        })
        .collect()
}

fn triangles_of(mesh: &Mesh) -> Vec<[Vec3; 3]> {
    let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
        return Vec::new();
    };
    let corner = |i: usize| Vec3::from_array(positions[i]);
    let order: Vec<usize> = match mesh.indices() {
        Some(Indices::U32(indices)) => indices.iter().map(|i| *i as usize).collect(),
        Some(Indices::U16(indices)) => indices.iter().map(|i| *i as usize).collect(),
        None => (0..positions.len()).collect(),
    };
    order.chunks_exact(3).map(|t| [corner(t[0]), corner(t[1]), corner(t[2])]).collect()
}

/// Forgets what was read, so a prop saved in the prop editor is read again.
pub fn forget_the_model(mut model: ResMut<CharacterModel>) {
    model.read = None;
    model.choices = None;
}

pub fn read_the_model(editor: Res<CharacterEditor>, assets: Res<crate::common::assets::Assets>, mut model: ResMut<CharacterModel>) {
    if model.choices.is_none() {
        model.choices = Some(character_props(&assets));
    }
    let Some(name) = editor.build.model.as_deref() else {
        if model.read.is_some() {
            model.read = None;
        }
        return;
    };
    if model.read.as_ref().is_some_and(|(read, _)| read == name) {
        return;
    }
    let pieces = match document::from_the_packs(&assets, name, document::load) {
        Some((doc, _)) => Ok(pieces(&doc)),
        None => Err(crate::get!("character_editor.model.not_found")),
    };
    model.read = Some((name.to_owned(), pieces));
}

/// Every pack's props whose archetype is a character, sorted.
fn character_props(assets: &crate::common::assets::Assets) -> Vec<String> {
    let mut names: Vec<String> = assets
        .packs()
        .iter()
        .flat_map(|pack| assets.stems(pack, document::PROPS_DIR, document::PROP_EXTENSION))
        .collect();
    names.sort();
    names.dedup();
    names.retain(|name| {
        document::from_the_packs(assets, name, document::load).is_some_and(|(doc, _)| doc.archetype == Archetype::Character)
    });
    names
}

/// While parts are edited the View draws the floor and the model, not the body, so the bones show.
pub fn hide_the_body_while_modeling(editor: Res<CharacterEditor>, mut cameras: Query<(&CharacterCamera, &mut RenderLayers)>) {
    let wanted = match editor.editing_parts {
        true => RenderLayers::layer(render_layers::CHARACTER_VIEW),
        false => RenderLayers::from_layers(&[render_layers::CHARACTER, render_layers::CHARACTER_VIEW]),
    };
    for (CharacterCamera(pane), mut layers) in &mut cameras {
        // The constraint cameras stacked over the View are marked as it too, and draw layers of
        // their own.
        let draws_the_view = layers.intersects(&RenderLayers::layer(render_layers::CHARACTER_VIEW));
        if *pane == Pane::View && draws_the_view && *layers != wanted {
            *layers = wanted.clone();
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_the_model(
    mut commands: Commands,
    editor: Res<CharacterEditor>,
    mut model: ResMut<CharacterModel>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    bodies: Query<(&Skeleton, &Pose, &Transform), With<CharacterBody>>,
    mut placed: Query<(&mut Transform, &mut Visibility, &mut MeshMaterial3d<StandardMaterial>), Without<CharacterBody>>,
    mut gizmos: Gizmos<CharacterGizmos>,
) {
    let name = editor.build.model.clone();
    if model.overlay_of != name || (name.is_some() && model.overlay.is_empty() && model.pieces(name.as_deref().unwrap_or("")).is_some()) {
        clear_the_overlay(&mut commands, &mut model);
        if let Some(Ok(pieces)) = name.as_deref().and_then(|name| model.pieces(name)) {
            let mut overlay = Vec::new();
            for (index, piece) in pieces.iter().enumerate() {
                for (surface, mesh) in &piece.meshes {
                    let mut look = surface.material();
                    look.base_color = look.base_color.with_alpha(SEE_THROUGH);
                    look.alpha_mode = AlphaMode::Blend;
                    look.cull_mode = None;
                    let look = materials.add(look);
                    let entity = commands
                        .spawn((
                            Mesh3d(meshes.add(mesh.clone())),
                            MeshMaterial3d(look.clone()),
                            Transform::default(),
                            Visibility::Hidden,
                            RenderLayers::layer(render_layers::CHARACTER_VIEW),
                            Name::new("Character editor model"),
                        ))
                        .id();
                    overlay.push((entity, index, look));
                }
            }
            model.overlay = overlay;
        }
        model.overlay_of = name.clone();
        return;
    }
    let Some(name) = name else { return };
    let Some((skeleton, pose, root)) = bodies.iter().next() else { return };
    let flat = |color: Color| StandardMaterial { base_color: color, alpha_mode: AlphaMode::Blend, cull_mode: None, unlit: true, ..default() };
    let picked_look = model.picked_look.get_or_insert_with(|| materials.add(flat(PICKED))).clone();
    let unbound_look = model.unbound_look.get_or_insert_with(|| materials.add(flat(UNBOUND))).clone();
    let Some(Ok(pieces)) = model.pieces(&name) else { return };
    let shown = if editor.editing_parts { Visibility::Inherited } else { Visibility::Hidden };
    for (entity, index, look) in &model.overlay {
        let Ok((mut transform, mut visibility, mut material)) = placed.get_mut(*entity) else { continue };
        visibility.set_if_neq(shown);
        if !editor.editing_parts {
            continue;
        }
        let body = pieces[*index].body;
        transform.set_if_neq(Transform::from_matrix(root.to_matrix() * placement(skeleton, pose, &editor.build, body).to_matrix()));
        let wanted = match (editor.part == Some(body), bone_of(&editor.build, body).is_some()) {
            (true, _) => picked_look.clone(),
            (false, false) => unbound_look.clone(),
            (false, true) => look.clone(),
        };
        if material.0 != wanted {
            material.0 = wanted;
        }
    }

    // The picked piece's bone, so a binding can be read off the View.
    if editor.editing_parts
        && let Some(index) = editor.part.and_then(|body| bone_of(&editor.build, body)).and_then(|bone| skeleton.index_of(bone))
    {
        let bone = skeleton.posed_bone(pose, root, index);
        gizmos.line(bone.head, bone.tail, PICKED.with_alpha(1.0));
    }
}

fn clear_the_overlay(commands: &mut Commands, model: &mut CharacterModel) {
    for (entity, ..) in model.overlay.drain(..) {
        commands.entity(entity).despawn();
    }
}

pub fn clear_the_model(mut commands: Commands, mut model: ResMut<CharacterModel>) {
    clear_the_overlay(&mut commands, &mut model);
    model.overlay_of = None;
}

/// With a piece picked, a click on a bone binds it there; otherwise a click on a piece picks it.
pub fn pick_in_the_view(
    mut editor: ResMut<CharacterEditor>,
    model: Res<CharacterModel>,
    cameras: Query<(&CharacterCamera, &GlobalTransform)>,
    bodies: Query<(&Skeleton, &Pose, &Transform), With<CharacterBody>>,
) {
    let Some(click) = editor.click.take() else { return };
    let Some(camera) = cameras.iter().find(|(CharacterCamera(pane), _)| *pane == Pane::View).map(|(_, at)| at.compute_transform()) else {
        return;
    };
    let Some((skeleton, pose, root)) = bodies.iter().next() else { return };
    let Some(Ok(pieces)) = editor.build.model.as_deref().and_then(|name| model.pieces(name)) else { return };

    let reach = (FOV * 0.5).tan();
    let origin = camera.translation;
    let direction = (camera.rotation * Vec3::new(click.at.x * reach * click.aspect, click.at.y * reach, -1.0)).normalize();

    if let Some(body) = editor.part {
        let bones = skeleton.posed_bones(pose, root);
        let nearest = bones
            .iter()
            .filter_map(|bone| {
                let on = crate::prop::reference::closest_on_segment(origin, direction, bone.head, bone.tail);
                let depth = (on - origin).dot(direction);
                let off = on.distance(origin + direction * depth);
                let meters_per_point = 2.0 * depth * reach / click.points_high.max(1.0);
                (depth > 0.0 && off < BONE_PICK_POINTS * meters_per_point).then_some((bone.name, off / meters_per_point))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((bone, _)) = nearest {
            bind(&mut editor.build, body, Some(bone));
            editor.part = None;
            return;
        }
    }

    let hit = pieces
        .iter()
        .filter_map(|piece| {
            let to_world = root.to_matrix() * placement(skeleton, pose, &editor.build, piece.body).to_matrix();
            piece
                .triangles
                .iter()
                .filter_map(|[a, b, c]| {
                    let [a, b, c] = [a, b, c].map(|corner| to_world.transform_point3(*corner));
                    crate::prop::feature::ray_triangle(origin, direction, a, b, c)
                })
                .min_by(f32::total_cmp)
                .map(|distance| (piece.body, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(body, _)| body);
    editor.part = match hit {
        Some(body) if editor.part == Some(body) => None,
        other => other,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::rig::humanoid;

    fn piece_at(feature: u32, center: Vec3) -> Piece {
        let body = BodyRef::whole(crate::prop::feature::PropFeatureId(feature));
        Piece { body, name: String::new(), meshes: Vec::new(), triangles: Vec::new(), center }
    }

    /// Fails if Auto puts a piece on a bone other than the one it was modeled round.
    #[test]
    fn each_piece_goes_to_the_bone_it_surrounds() {
        let skeleton = humanoid(Build::default());
        let rest = skeleton.posed_bones(&Pose::rest(), &Transform::IDENTITY);
        let middle = |name: &str| {
            let bone = rest.iter().find(|bone| bone.name == name).unwrap();
            (bone.head + bone.tail) * 0.5
        };
        let names = ["head", "thigh.l", "forearm.r"];
        let pieces: Vec<Piece> = names.iter().enumerate().map(|(at, name)| piece_at(at as u32, middle(name))).collect();
        assert_eq!(nearest_bones(&skeleton, &pieces), names);
    }

    /// Fails if binding a body twice leaves two parts, or unbinding leaves one.
    #[test]
    fn a_body_rides_one_bone_at_most() {
        let body = BodyRef::whole(crate::prop::feature::PropFeatureId(4));
        let mut build = Build::default();
        bind(&mut build, body, Some("head"));
        bind(&mut build, body, Some("neck"));
        assert_eq!(bone_of(&build, body), Some("neck"));
        assert_eq!(build.parts.len(), 1);
        bind(&mut build, body, None);
        assert!(build.parts.is_empty());
    }

    /// Fails if a bound piece is not carried by its bone, so the overlay and picking would stand
    /// it apart from the body drawn with it.
    #[test]
    fn a_bound_piece_follows_its_bone() {
        let skeleton = humanoid(Build::default());
        let body = BodyRef::whole(crate::prop::feature::PropFeatureId(1));
        let mut build = Build::default();
        assert_eq!(placement(&skeleton, &Pose::rest(), &build, body), Transform::IDENTITY);
        bind(&mut build, body, Some("forearm.r"));
        assert!(placement(&skeleton, &Pose::rest(), &build, body).translation.length() < 1e-5, "a bound piece moved at rest");

        let index = skeleton.index_of("forearm.r").unwrap();
        let mut pose = Pose::rest();
        skeleton.set_joint(&mut pose, index, Quat::from_rotation_x(1.0));
        let rest = skeleton.posed_bone(&Pose::rest(), &Transform::IDENTITY, index);
        let posed = skeleton.posed_bone(&pose, &Transform::IDENTITY, index);
        let carried = placement(&skeleton, &pose, &build, body).transform_point(rest.tail);
        assert!(carried.distance(posed.tail) < 1e-4, "the tail was carried to {carried}, the bone's is at {}", posed.tail);
    }
}
