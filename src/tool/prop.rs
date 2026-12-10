//! Places [`Prop`] features, and hangs the stand-in cube on the entities they
//! drive. The tool opens the prop Library first; once a model is chosen it is
//! the point tool with a translucent copy of that model at the cursor. The
//! shared half is [`crate::tool::point_placement`].

use bevy::prelude::*;

use crate::common::air_lit::LitMaterial;
use crate::common::app_mode::AppMode;
use crate::common::file_menu::FileAction;
use crate::common::library::Library;
use crate::common::recent_files::DocumentKind;
use crate::editor::editable::{FeatureTrait, PointRef};
use crate::editor::prop::{Prop, PropMarker, PropModel, PROP_SIZE};
use crate::tool::map_wizard::{MapPick, MapWizard, MapWizardRuns};
use crate::tool::point_placement::PlaceablePoint;
use crate::tool::Tools;

const GHOST_OPACITY: f32 = 0.5;

/// Shared handles for the stand-in cube.
#[derive(Resource, Default)]
struct PropAssets {
    mesh: Option<Handle<Mesh>>,
    material: Option<Handle<StandardMaterial>>,
}

pub struct PropPlugin;

impl Plugin for PropPlugin {
    fn build(&self, app: &mut App) {
        crate::common::library::ensure(app);
        app
            .init_resource::<PropAssets>()
            .init_resource::<Ghost>()
            // Ungated: a model chosen mid-match still has to take the cube away.
            .add_systems(Update, attach_prop_meshes)
            .add_systems(
                Update,
                (
                    choose_a_prop.before(MapWizardRuns).after(crate::common::library::close_on_leaving_the_mode),
                    show_the_ghost.after(MapWizardRuns),
                )
                    .run_if(in_state(AppMode::Editor)),
            )
            .add_systems(OnExit(AppMode::Editor), take_the_ghost_away)
            .add_systems(
                bevy_egui::EguiPrimaryContextPass,
                crate::prop::picker::show_prop_library
                    .run_if(in_state(AppMode::Editor))
                    .run_if(crate::common::library::showing(DocumentKind::Prop)),
            )
        ;
    }
}

pub fn placed(steps: &[Vec<MapPick>], model: String) -> Option<Box<dyn FeatureTrait>> {
    let prop = match steps.first()?.first()? {
        MapPick::Point { at, absolute: true, .. } => Prop::new(at.x, at.y, at.z),
        MapPick::Point { point, .. } => Prop::from_point_ref(point.clone()),
        _ => return None,
    };
    Some(Box::new(prop.with_model(model)))
}

/// Opens the Library when the tool is picked, or when the editor is entered again before a model
/// was chosen. Closing it with nothing chosen puts the tool down.
pub(crate) fn choose_a_prop(
    tool: Res<State<Tools>>,
    mode: Res<State<AppMode>>,
    mut wizard: ResMut<MapWizard>,
    mut library: ResMut<Library>,
    mut next_tool: ResMut<NextState<Tools>>,
) {
    if *tool.get() != Tools::Prop {
        return;
    }
    let open = |library: &mut Library| library.choose(DocumentKind::Prop, Some(crate::get!("editor.features.prop.stand_in")));
    if tool.is_changed() {
        wizard.prop_model = None;
        open(&mut library);
        return;
    }
    if wizard.prop_model.is_some() {
        return;
    }
    if mode.is_changed() {
        open(&mut library);
        return;
    }
    match library.take(DocumentKind::Prop) {
        Some(FileAction::OpenPath(path)) => {
            wizard.prop_model = Some(path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default().to_owned());
        }
        Some(_) => {}
        None if library.showing() != Some(DocumentKind::Prop) => next_tool.set(Tools::Select),
        None => {}
    }
}

/// The model under the cursor while the Prop tool waits for its point.
#[derive(Resource, Default)]
struct Ghost {
    root: Option<Entity>,
    model: String,
    generation: u64,
    /// Each part's own material and the translucent copy drawn in its place.
    materials: Vec<(AssetId<LitMaterial>, Handle<LitMaterial>)>,
}

impl Ghost {
    fn clear(&mut self, commands: &mut Commands) {
        if let Some(root) = self.root.take() {
            commands.entity(root).try_despawn();
        }
        self.materials.clear();
    }
}

fn translucent(source: &LitMaterial) -> LitMaterial {
    let mut ghost = source.clone();
    let alpha = ghost.base.base_color.alpha() * GHOST_OPACITY;
    ghost.base.base_color.set_alpha(alpha);
    ghost.base.alpha_mode = AlphaMode::Blend;
    ghost
}

#[allow(clippy::too_many_arguments)]
fn show_the_ghost(
    tool: Res<State<Tools>>,
    wizard: Res<MapWizard>,
    mut ghost: ResMut<Ghost>,
    mut cache: ResMut<crate::prop::baked::PropCache>,
    packs: Res<crate::common::assets::Assets>,
    mut surfaces: ResMut<crate::prop::baked::SurfaceMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut clips: ResMut<Assets<crate::common::skeleton::clip::Clip>>,
    mut changed: MessageReader<AssetEvent<LitMaterial>>,
    mut roots: Query<(&mut Transform, &mut Visibility)>,
    mut gizmos: Gizmos,
    mut commands: Commands,
) {
    let wanted = match (*tool.get() == Tools::Prop, wizard.prop_model.as_ref()) {
        (true, Some(model)) => model,
        _ => {
            changed.clear();
            ghost.clear(&mut commands);
            return;
        }
    };
    // The stand-in has no model, so its cube is drawn instead.
    if wanted.is_empty() {
        ghost.clear(&mut commands);
        if let Some(at) = wizard.cursor() {
            gizmos.cube(Transform::from_translation(at).with_scale(Vec3::splat(PROP_SIZE)), Prop::normal_color());
        }
        return;
    }
    if ghost.root.is_none() || ghost.model != *wanted || ghost.generation != cache.generation() {
        ghost.clear(&mut commands);
        ghost.model = wanted.clone();
        ghost.generation = cache.generation();
        let Some(baked) = cache.ensure(wanted, &packs, &mut meshes, &mut materials, &mut surfaces, &mut clips) else { return };
        let parts = baked.parts.clone();
        let lift = Transform::from_xyz(0.0, crate::game::world_prop::authoring_lift(baked), 0.0);
        let editor_only = crate::editor::multicam::editor_only();
        let root = commands
            .spawn((Transform::default(), Visibility::Hidden, editor_only.clone(), crate::game::sunlit::LitWhereItStands))
            .id();
        for part in parts {
            let Some(source) = materials.get(&part.material).map(translucent) else { continue };
            let copy = materials.add(source);
            ghost.materials.push((part.material.id(), copy.clone()));
            commands.spawn((
                lift,
                Mesh3d(part.mesh),
                MeshMaterial3d(copy),
                bevy::light::NotShadowCaster,
                editor_only.clone(),
                ChildOf(root),
            ));
        }
        ghost.root = Some(root);
    }
    // A texture laid on a part's material after the copy was made is copied over too.
    for event in changed.read() {
        let AssetEvent::Modified { id } = event else { continue };
        let Some((_, copy)) = ghost.materials.iter().find(|(source, _)| source == id) else { continue };
        if let Some(source) = materials.get(*id).map(translucent) {
            materials.insert(copy.id(), source).ok();
        }
    }
    let Some(root) = ghost.root else { return };
    let Ok((mut transform, mut visibility)) = roots.get_mut(root) else { return };
    match wizard.cursor() {
        Some(at) => {
            transform.translation = at;
            visibility.set_if_neq(Visibility::Inherited);
        }
        None => {
            visibility.set_if_neq(Visibility::Hidden);
        }
    }
}

fn take_the_ghost_away(mut ghost: ResMut<Ghost>, mut commands: Commands) {
    ghost.clear(&mut commands);
}

/// The placeholder cube on every [`PropMarker`] entity that names no model,
/// and off one that has come to name one; a named model is drawn by
/// [`crate::game::world_prop`]. Editor viewports only: it marks where a model
/// will go, which is nothing to show a player. Separate because
/// `apply_to_entity` only has `Commands` and cannot reach `Assets`.
fn attach_prop_meshes(
    props: Query<(Entity, &PropModel, Has<Mesh3d>), (With<PropMarker>, Changed<PropModel>)>,
    mut assets: ResMut<PropAssets>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut commands: Commands,
) {
    for (entity, model, has_mesh) in &props {
        match (model.0.is_empty(), has_mesh) {
            (true, false) => {
                let mesh = assets
                    .mesh
                    .get_or_insert_with(|| meshes.add(Cuboid::from_length(PROP_SIZE)))
                    .clone();
                let material = assets
                    .material
                    .get_or_insert_with(|| {
                        materials.add(StandardMaterial {
                            base_color: Color::srgb_u8(90, 220, 200),
                            ..default()
                        })
                    })
                    .clone();
                commands.entity(entity).insert((
                    Mesh3d(mesh),
                    MeshMaterial3d(material),
                    crate::editor::multicam::editor_only(),
                ));
            }
            (false, true) => {
                commands.entity(entity).remove::<(
                    Mesh3d,
                    MeshMaterial3d<StandardMaterial>,
                    bevy::camera::visibility::RenderLayers,
                )>();
            }
            _ => {}
        }
    }
}

impl PlaceablePoint for Prop {
    const TOOL: Tools = Tools::Prop;

    fn from_position(position: Vec3) -> Box<dyn FeatureTrait> {
        Box::new(Prop::new(position.x, position.y, position.z))
    }

    fn from_point_ref(point_ref: PointRef) -> Box<dyn FeatureTrait> {
        Box::new(Prop::from_point_ref(point_ref))
    }

    fn normal_color() -> Color {
        Color::srgb_u8(90, 220, 200)
    }

    fn relative_color() -> Color {
        Color::srgb_u8(160, 240, 230)
    }

    /// The model itself is drawn at the cursor by [`show_the_ghost`].
    fn draw_preview(_: &mut Gizmos, _: Vec3, _: Color) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::sunlit::LitWhereItStands;

    fn ghosts(app: &mut App) -> Vec<(Entity, Transform, Visibility)> {
        let world = app.world_mut();
        world
            .query_filtered::<(Entity, &Transform, &Visibility), With<LitWhereItStands>>()
            .iter(world)
            .map(|(entity, transform, visibility)| (entity, *transform, *visibility))
            .collect()
    }

    #[test]
    fn the_chosen_model_follows_the_cursor_and_goes_with_the_tool() {
        if std::fs::metadata("assets/default/props/crate.gpp").is_err() {
            // Not run from the repo root.
            return;
        }
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::state::app::StatesPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::render::mesh::MeshPlugin,
            bevy::gizmos::GizmoPlugin,
        ));
        app.init_asset::<StandardMaterial>();
        app.add_plugins(crate::common::skeleton::ClipAssetsPlugin);
        app.init_state::<AppMode>()
            .insert_state(Tools::Prop)
            .init_resource::<crate::common::assets::Assets>()
            .init_resource::<crate::game::collision::CollisionWorld>()
            .init_resource::<crate::common::weapon::WeaponCatalog>()
            .add_plugins(crate::game::world_prop::WorldPropPlugin)
            .init_resource::<MapWizard>()
            .init_resource::<Ghost>()
            .add_systems(Update, show_the_ghost);
        let at = Vec3::new(1.0, 0.0, 2.0);
        {
            let mut wizard = app.world_mut().resource_mut::<MapWizard>();
            wizard.prop_model = Some("crate".into());
            wizard.set_cursor(Some(at));
        }
        app.update();
        app.update();
        let shown = ghosts(&mut app);
        assert_eq!(shown.len(), 1, "no ghost of the chosen model");
        let (root, transform, visibility) = shown[0];
        assert_eq!(transform.translation, at);
        assert_eq!(visibility, Visibility::Inherited);
        assert!(app.world().get::<Children>(root).is_some_and(|parts| !parts.is_empty()), "the ghost has no parts");

        app.world_mut().resource_mut::<MapWizard>().set_cursor(None);
        app.update();
        assert_eq!(ghosts(&mut app)[0].2, Visibility::Hidden, "shown with no cursor");

        app.world_mut().resource_mut::<NextState<Tools>>().set(Tools::Select);
        app.update();
        app.update();
        assert!(ghosts(&mut app).is_empty(), "the ghost outlived the tool");
    }
}
