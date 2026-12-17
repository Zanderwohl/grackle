//! Hats on heads. A player's body wears what its [`Cosmetics`] say, which the authority decides;
//! any other body wears its class's hat, from `loadouts.toml`. How a hat sits is
//! the prop's [`HatSpec`](crate::prop::archetype::HatSpec). See
//! [the plan](../../documentation/prop-archetypes.md).
//!
//! Compared every frame rather than keyed on arrival, as a held weapon is: the
//! class, the catalog and the model each turn up on their own schedule.

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;

use crate::common::air_lit::LitMaterial;

use crate::common::assets::Assets as PackAssets;
use crate::common::class::Class;
use crate::common::net::NetSystems;
use crate::common::resource::sync::WornProps;
use crate::common::skeleton::clip::Clip;
use crate::common::skeleton::{Pose, Skeleton};
use crate::common::weapon::WeaponCatalog;
use crate::game::body_mesh::FirstPersonHidden;
use crate::game::player::{LocalPlayer, ViewMode};
use crate::game::skeleton::SkeletonRoot;
use crate::prop::archetype::{hat_transform, HatFit};
use crate::prop::baked::{PropCache, SurfaceMaterials};

#[derive(Component)]
pub struct HatPart;

/// What a player's body wears, decided by the authority as the body is stood up. A body with
/// none (a grid body, a portrait) wears its class's hat.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Cosmetics {
    /// A prop's file stem.
    pub hat: Option<String>,
}

impl Cosmetics {
    /// A stem that makes no path inside a pack, such as `../x`, is worn as nothing.
    pub fn wearing(hat: Option<String>) -> Self {
        Self { hat: hat.filter(|stem| is_a_prop_stem(stem)) }
    }
}

fn is_a_prop_stem(stem: &str) -> bool {
    crate::common::resource::LogicalPath::new(&format!("props/{stem}.gpp")).is_ok()
}

/// What is on a body's head, and what it was drawn for.
#[derive(Component)]
pub struct WornHat {
    model: Option<String>,
    /// The fit is per class, so a body re-rigged as another is re-fitted.
    class: Class,
    cached_at: u64,
    parts: Vec<Entity>,
    fit: HatFit,
}

pub struct HatPlugin;

impl Plugin for HatPlugin {
    fn build(&self, app: &mut App) {
        crate::common::air_lit::ensure(app);
        crate::common::net::ensure_sets(app);
        app.init_resource::<PropCache>()
            .init_resource::<SurfaceMaterials>()
            .init_resource::<WornProps>()
            .add_systems(Update, (dress_hats, note_worn_hats.in_set(NetSystems::Authority)))
            // Before propagation, with the bone meshes, or the hat trails the
            // head by a frame.
            .add_systems(PostUpdate, place_hats.before(TransformSystems::Propagate));
    }
}

/// Lists each worn hat no class's loadout references, so clients are sent it. A class's own hat
/// is in the manifest already, and listing it would rebuild the manifest as each round starts.
fn note_worn_hats(bodies: Query<&Cosmetics, Added<Cosmetics>>, catalog: Res<WeaponCatalog>, mut worn: ResMut<WornProps>) {
    for hat in bodies.iter().filter_map(|cosmetics| cosmetics.hat.as_deref()) {
        let a_classes = Class::known().into_iter().any(|class| catalog.loadout(class).is_some_and(|loadout| loadout.hat.as_deref() == Some(hat)));
        if !a_classes && !worn.contains(hat) {
            worn.add(hat);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn dress_hats(
    mut commands: Commands,
    catalog: Res<WeaponCatalog>,
    packs: Res<PackAssets>,
    mut cache: ResMut<PropCache>,
    mut surfaces: ResMut<SurfaceMaterials>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut clips: ResMut<Assets<Clip>>,
    view: Res<ViewMode>,
    bodies: Query<
        (Entity, Option<&Class>, Option<&crate::game::ragdoll::Ragdoll>, Option<&Cosmetics>, Has<crate::game::player::Player>, Has<LocalPlayer>, Has<crate::game::player::Watched>, Option<&WornHat>, Option<&RenderLayers>),
        With<Skeleton>,
    >,
) {
    for (body, class, corpse, cosmetics, player, ours, watched, worn, own_layers) in &bodies {
        let Some(class) = class.or_else(|| corpse.and_then(|r| r.class.as_ref())) else { continue };
        let cosmetics = corpse.map(|r| &r.cosmetics).or(cosmetics);
        let ours = ours || watched;
        let named = match cosmetics {
            // Checked here too: on a client the stem came off the wire.
            Some(cosmetics) => cosmetics.hat.as_deref().filter(|stem| is_a_prop_stem(stem)),
            // Replication may bring a player's cosmetics after its class, and the class's hat
            // drawn meanwhile would be the wrong one.
            None if player => continue,
            None => catalog.loadout(*class).and_then(|loadout| loadout.hat.as_deref()),
        };
        // The sculpted head fits and colors its own signature hat.
        let signature = crate::character_editor::cast::slot(*class)
            .and_then(crate::character_editor::cast::signature_hat);
        let named = named.filter(|name| Some(*name) != signature);
        if let Some(worn) = worn
            && worn.model.as_deref() == named
            && worn.class == *class
            && worn.cached_at == cache.generation()
        {
            continue;
        }
        let wanted = named.map(str::to_owned);

        if let Some(worn) = worn {
            for part in &worn.parts {
                commands.entity(*part).try_despawn();
            }
        }

        let mut parts = Vec::new();
        let mut fit = HatFit::default();
        let baked = wanted.as_deref().and_then(|model| {
            cache.ensure(model, &packs, &mut meshes, &mut materials, &mut surfaces, &mut clips)
        });
        if let Some(baked) = baked {
            fit = baked.hat.for_class(Some(*class));
            let meshes = baked.parts.clone();
            for crate::prop::baked::BakedPart { mesh, material, .. } in meshes {
                parts.push(
                    commands.spawn((
                        HatPart,
                        FirstPersonHidden,
                        // Spawned out of the eye's way: `hide_own_body` would only
                        // catch it a frame later, a brim across the view.
                        crate::common::render_layers::part_layers(own_layers, ours && !view.shows_own_body()),
                        Mesh3d(mesh),
                        MeshMaterial3d(material),
                        Transform::IDENTITY,
                    ))
                    .id(),
                );
            }
        }
        let worn = WornHat { model: wanted, class: *class, cached_at: cache.generation(), parts: parts.clone(), fit };
        crate::game::body_mesh::hang_parts(&mut commands, body, parts, worn);
    }
}

fn place_hats(
    // `commit_poses` marks a pose changed only when it differs from the one last shown.
    bodies: Query<(&Skeleton, &Pose, Option<&SkeletonRoot>, &WornHat), Or<(Changed<Pose>, Changed<SkeletonRoot>, Changed<WornHat>, Changed<Skeleton>)>>,
    mut parts: Query<&mut Transform, With<HatPart>>,
) {
    for (skeleton, pose, offset, worn) in &bodies {
        if worn.parts.is_empty() {
            continue;
        }
        let root = Transform::from_translation(offset.map_or(Vec3::ZERO, |offset| offset.0));
        let Some(placed) = hat_transform(skeleton, pose, &root, &worn.fit) else { continue };
        for part in &worn.parts {
            if let Ok(mut transform) = parts.get_mut(*part) {
                transform.set_if_neq(placed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::skeleton::default_humanoid;
    use crate::common::weapon::Loadout;

    /// The shipped loadout's hat, from the file to a head. Fails if the
    /// loadout's key, the bake or the crown frame stop meeting up.
    #[test]
    fn a_class_with_a_hat_wears_it_on_its_head() {
        if std::fs::metadata("assets/default/props/top_hat.gpp").is_err() {
            // Not run from the repo root.
            return;
        }
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::render::mesh::MeshPlugin,
        ));
        app.init_asset::<StandardMaterial>();
        app.add_plugins(crate::common::skeleton::ClipAssetsPlugin);
        let mut catalog = WeaponCatalog::default();
        catalog.set_loadout(Class::Mercenary, Loadout { hat: Some("top_hat".into()), ..default() });
        app.insert_resource(catalog)
            .init_resource::<PackAssets>()
            .init_resource::<ViewMode>()
            .add_plugins(HatPlugin);

        let skeleton = default_humanoid();
        let head = skeleton.index_of(crate::common::skeleton::rig::bone::HEAD).unwrap();
        let crown = skeleton.posed_bone(&Pose::rest(), &Transform::IDENTITY, head).tail;
        let body = app.world_mut().spawn((skeleton.clone(), Pose::rest(), Class::Mercenary)).id();
        let bare = app.world_mut().spawn((default_humanoid().clone(), Pose::rest(), Class::Heavy)).id();
        app.update();
        app.update();

        let worn = app.world().get::<WornHat>(body).expect("no hat was put on");
        assert!(!worn.parts.is_empty(), "the hat has no parts");
        let placed = app.world().get::<Transform>(worn.parts[0]).unwrap();
        assert!((placed.translation - crown).length() < 0.1, "the hat is not on the head");

        let bare = app.world().get::<WornHat>(bare).unwrap();
        assert!(bare.parts.is_empty(), "a class with no hat wore one");
    }

    /// Fails if a player's body wears its class's hat whatever the authority gave it, or the hat
    /// it wears is left out of what clients are sent.
    #[test]
    fn a_body_wears_what_its_cosmetics_say_and_not_its_classes_hat() {
        if std::fs::metadata("assets/default/props/top_hat.gpp").is_err() {
            return;
        }
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default(), bevy::render::mesh::MeshPlugin));
        app.init_asset::<StandardMaterial>();
        app.add_plugins(crate::common::skeleton::ClipAssetsPlugin);
        let mut catalog = WeaponCatalog::default();
        catalog.set_loadout(Class::Mercenary, Loadout { hat: Some("crate".into()), ..default() });
        app.insert_resource(catalog).init_resource::<PackAssets>().init_resource::<ViewMode>().add_plugins(HatPlugin);

        let bare = app.world_mut().spawn((default_humanoid().clone(), Pose::rest(), Class::Mercenary, Cosmetics { hat: None })).id();
        let hatted = app.world_mut().spawn((default_humanoid().clone(), Pose::rest(), Class::Heavy, Cosmetics { hat: Some("top_hat".into()) })).id();
        app.world_mut().spawn((default_humanoid().clone(), Pose::rest(), Class::Mercenary, Cosmetics { hat: Some("crate".into()) }));
        let waiting = app.world_mut().spawn((default_humanoid().clone(), Pose::rest(), Class::Mercenary, crate::game::player::Player::default())).id();
        app.update();
        app.update();

        assert!(app.world().get::<WornHat>(bare).unwrap().parts.is_empty(), "a bare head wore its class's hat");
        assert!(!app.world().get::<WornHat>(hatted).unwrap().parts.is_empty(), "the hat given was not worn");
        assert!(app.world().get::<WornHat>(waiting).is_none(), "a player's body was dressed before its cosmetics came");
        let listed = app.world().resource::<WornProps>();
        assert!(listed.contains("top_hat"), "the worn hat is not listed for clients");
        assert!(!listed.contains("crate"), "a class's own hat was listed again");
    }

    #[test]
    fn a_hat_stem_that_leaves_its_pack_is_worn_as_nothing() {
        assert_eq!(Cosmetics::wearing(Some("top_hat".into())).hat.as_deref(), Some("top_hat"));
        assert_eq!(Cosmetics::wearing(Some("../../secret".into())).hat, None);
        assert_eq!(Cosmetics::wearing(None).hat, None);
    }

    /// Whether each part is drawn only from outside the head.
    fn worn_parts(app: &App, body: Entity) -> Vec<bool> {
        let worn = app.world().get::<WornHat>(body).expect("no hat was put on");
        assert!(!worn.parts.is_empty(), "the hat has no parts");
        let inside = bevy::camera::visibility::RenderLayers::layer(crate::common::render_layers::INSIDE_HEAD);
        worn.parts
            .iter()
            .map(|part| app.world().get::<bevy::camera::visibility::RenderLayers>(*part).is_some_and(|layers| *layers == inside))
            .collect()
    }

    /// Your own hat is hidden from inside your head, where its brim would cut
    /// across the view, and drawn in third person. Fails if the hat loses the
    /// marker `hide_own_body` goes by, or is hung somewhere it does not look.
    #[test]
    fn your_own_hat_shows_in_third_person_and_not_in_first() {
        if std::fs::metadata("assets/default/props/top_hat.gpp").is_err() {
            return;
        }
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::render::mesh::MeshPlugin,
        ));
        app.init_asset::<StandardMaterial>();
        app.add_plugins(crate::common::skeleton::ClipAssetsPlugin);
        let mut catalog = WeaponCatalog::default();
        catalog.set_loadout(Class::Mercenary, Loadout { hat: Some("top_hat".into()), ..default() });
        app.insert_resource(catalog)
            .init_resource::<PackAssets>()
            .insert_resource(ViewMode::FirstPerson)
            .add_plugins(HatPlugin)
            .add_systems(Update, crate::game::body_mesh::hide_own_body.after(dress_hats));

        let ours = app
            .world_mut()
            .spawn((default_humanoid().clone(), Pose::rest(), Class::Mercenary, crate::game::player::Player::default(), Cosmetics::wearing(Some("top_hat".into())), LocalPlayer))
            .id();
        let theirs =
            app.world_mut().spawn((default_humanoid().clone(), Pose::rest(), Class::Mercenary, crate::game::player::Player::default(), Cosmetics::wearing(Some("top_hat".into())))).id();
        app.update();
        app.update();

        assert!(worn_parts(&app, ours).iter().all(|inside| *inside), "our hat is in our eyes");
        assert!(worn_parts(&app, theirs).iter().all(|inside| !inside), "their hat vanished");

        *app.world_mut().resource_mut::<ViewMode>() = ViewMode::ThirdPerson;
        app.update();
        assert!(worn_parts(&app, ours).iter().all(|inside| !inside), "our hat is missing in third person");

        *app.world_mut().resource_mut::<ViewMode>() = ViewMode::FirstPerson;
        app.update();
        assert!(worn_parts(&app, ours).iter().all(|inside| *inside), "our hat came back into view");
    }
}
