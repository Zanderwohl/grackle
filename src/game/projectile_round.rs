//! A projectile whose weapon's prop has a round bone flies as that round's parts. The round's
//! tail is at the projectile's position, so a trail, which starts behind the projectile, starts
//! behind the round. Without a round it stays the ball.

use bevy::prelude::*;

use crate::common::air_lit::LitMaterial;
use crate::common::weapon::WeaponCatalog;
use crate::game::player::PhysicsBody;
use crate::game::projectile::{along_the_flight, dress_projectiles, DrawnAsRound, Projectile};
use crate::prop::baked::PropCache;

/// Added in `launch.rs`: the game's tests have no `Assets<Mesh>`.
pub struct ProjectileRoundPlugin;

impl Plugin for ProjectileRoundPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PropCache>()
            .add_systems(Update, draw_projectiles_as_their_rounds.before(dress_projectiles));
    }
}

/// The weapon's model was baked with no round, as of this [`PropCache::generation`].
#[derive(Component)]
struct NoRound(u64);

/// Keyed on absence: the catalog, the model and the weapon id may each arrive after the
/// projectile. Bakes nothing, since a bake here would stall a frame mid-round; holding a weapon
/// bakes its prop.
#[allow(clippy::type_complexity)]
fn draw_projectiles_as_their_rounds(
    mut commands: Commands,
    catalog: Option<Res<WeaponCatalog>>,
    cache: Res<PropCache>,
    meshes: Res<Assets<Mesh>>,
    mut shots: Query<
        (Entity, &Projectile, Option<&PhysicsBody>, Option<&mut Transform>, Option<&NoRound>),
        Without<DrawnAsRound>,
    >,
) {
    let Some(catalog) = catalog else { return };
    let generation = cache.generation();
    for (entity, projectile, body, transform, settled) in &mut shots {
        if settled.is_some_and(|NoRound(seen)| *seen == generation) {
            continue;
        }
        let Some(model) = projectile.weapon.and_then(|id| catalog.get(id)).and_then(|weapon| weapon.model.as_deref())
        else {
            continue;
        };
        let Some(baked) = cache.get(model) else { continue };
        let inside = baked.rig.in_a_round();
        let parts: Vec<_> = baked
            .parts
            .iter()
            .filter(|part| part.bone.is_some_and(|bone| inside.get(bone).copied().unwrap_or(false)))
            .collect();
        let Some(tail) = tail_of(parts.iter().map(|part| &part.mesh), &meshes) else {
            commands.entity(entity).insert(NoRound(generation));
            continue;
        };

        let rotation = projectile.velocity.try_normalize().map_or(Quat::IDENTITY, along_the_flight);
        match transform {
            Some(mut transform) => {
                transform.scale = Vec3::ONE;
                transform.rotation = rotation;
            }
            None => {
                let at = body.map_or(Vec3::ZERO, |body| body.current);
                commands.entity(entity).insert(Transform::from_translation(at).with_rotation(rotation));
            }
        }
        let mut root = commands.entity(entity);
        root.remove::<(Mesh3d, MeshMaterial3d<LitMaterial>, NoRound)>()
            .insert((DrawnAsRound, Visibility::default()));
        for part in parts {
            root.with_child((
                Mesh3d(part.mesh.clone()),
                MeshMaterial3d(part.material.clone()),
                Transform::from_translation(-tail),
            ));
        }
    }
}

/// In prop space, the middle of the back face of the box round the meshes: a weapon fires down
/// `-Z`, so the back is its largest `z`. `None` for no meshes.
fn tail_of<'a>(parts: impl Iterator<Item = &'a Handle<Mesh>>, meshes: &Assets<Mesh>) -> Option<Vec3> {
    let mut bounds: Option<(Vec3, Vec3)> = None;
    let positions = parts
        .filter_map(|handle| meshes.get(handle)?.attribute(Mesh::ATTRIBUTE_POSITION)?.as_float3())
        .flatten();
    for &point in positions {
        let point = Vec3::from_array(point);
        bounds = Some(bounds.map_or((point, point), |(low, high)| (low.min(point), high.max(point))));
    }
    bounds.map(|(min, max)| Vec3::new((min.x + max.x) / 2.0, (min.y + max.y) / 2.0, max.z))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::assets::Assets as PackAssets;
    use crate::common::projectile::ProjectileSpec;
    use crate::common::skeleton::clip::Clip;
    use crate::common::weapon::{Weapon, WeaponId};
    use crate::game::projectile::fired;
    use crate::prop::baked::SurfaceMaterials;
    use bevy::ecs::system::RunSystemOnce;

    fn bake(world: &mut World, model: &str) {
        let mut meshes = world.remove_resource::<Assets<Mesh>>().unwrap_or_default();
        let mut cache = world.remove_resource::<PropCache>().unwrap_or_default();
        let mut materials = Assets::<LitMaterial>::default();
        let mut clips = Assets::<Clip>::default();
        let mut surfaces = SurfaceMaterials::default();
        cache.ensure(model, &PackAssets::default(), &mut meshes, &mut materials, &mut surfaces, &mut clips).unwrap();
        world.insert_resource(meshes);
        world.insert_resource(cache);
    }

    fn world_with_baked(models: &[&str]) -> World {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<PropCache>();
        for model in models {
            bake(&mut world, model);
        }
        world
    }

    fn shot(world: &mut World, name: &str, along: Dir3) -> Entity {
        let projectile = Projectile { weapon: Some(WeaponId::of(name)), ..fired(ProjectileSpec::default(), Vec3::ZERO, along, None, None) };
        world.spawn((projectile, Transform::default())).id()
    }

    #[test]
    fn a_pill_in_flight_uses_one_drum_slots_meshes() {
        let mut world = world_with_baked(&["pill_launcher"]);
        let mut catalog = WeaponCatalog::default();
        catalog.insert(Weapon::bare("pill_launcher", Some("pill_launcher")));
        world.insert_resource(catalog);
        let pill = shot(&mut world, "pill_launcher", Dir3::X);
        world.run_system_once(draw_projectiles_as_their_rounds).unwrap();
        let baked = world.resource::<PropCache>().get("pill_launcher").unwrap();
        let round = baked.rig.index_of("pill_1").unwrap();
        let expected = baked.parts.iter().filter(|part| part.bone == Some(round)).count();
        assert!(expected > 0);
        assert_eq!(world.get::<Children>(pill).unwrap().len(), expected);
    }

    /// Fails if the shipped RPG's rocket stops flying as its round, tail on the projectile and
    /// nose first, or a prop with no round bone stops flying as the ball.
    #[test]
    fn the_rpgs_rocket_flies_as_its_round() {
        let mut world = world_with_baked(&["rpg", "rocket_launcher", "pistol"]);
        let mut catalog = WeaponCatalog::default();
        catalog.insert(Weapon::bare("rpg", Some("rpg")));
        catalog.insert(Weapon::bare("launcher", Some("rocket_launcher")));
        catalog.insert(Weapon::bare("fallback", Some("pistol")));
        world.insert_resource(catalog);

        let rocket = shot(&mut world, "rpg", Dir3::X);
        let firework = shot(&mut world, "launcher", Dir3::X);
        let ball = shot(&mut world, "fallback", Dir3::X);
        world.run_system_once(draw_projectiles_as_their_rounds).unwrap();

        assert!(world.get::<DrawnAsRound>(firework).is_some());
        assert!(world.get::<Children>(firework).unwrap().len() >= 8);
        assert!(world.get::<DrawnAsRound>(ball).is_none(), "a prop with no round bone stopped flying as the ball");
        assert!(world.get::<NoRound>(ball).is_some(), "a ball is looked up again every frame");
        assert!(world.get::<DrawnAsRound>(rocket).is_some(), "the RPG's rocket was not drawn as its round");
        let rotation = world.get::<Transform>(rocket).unwrap().rotation;
        assert!((rotation * Vec3::NEG_Z).distance(Vec3::X) < 1e-4, "the rocket's nose is not down its flight");

        let children: Vec<Entity> = world.get::<Children>(rocket).unwrap().iter().collect();
        assert!(!children.is_empty());
        let meshes = world.resource::<Assets<Mesh>>();
        let handles = children.iter().map(|child| &world.get::<Mesh3d>(*child).unwrap().0);
        let offset = world.get::<Transform>(children[0]).unwrap().translation;
        let tail = tail_of(handles, meshes).unwrap() + offset;
        assert!(tail.length() < 1e-4, "the round's tail is not on the projectile: {tail}");
    }

    /// Fails if a projectile whose model is not baked yet is baked here, or never drawn as its
    /// round once the model arrives.
    #[test]
    fn an_unbaked_model_waits_rather_than_baking() {
        let mut world = world_with_baked(&[]);
        let mut catalog = WeaponCatalog::default();
        catalog.insert(Weapon::bare("rpg", Some("rpg")));
        world.insert_resource(catalog);

        let rocket = shot(&mut world, "rpg", Dir3::X);
        world.run_system_once(draw_projectiles_as_their_rounds).unwrap();
        assert!(!world.resource::<PropCache>().knows("rpg"), "the projectile baked its weapon's prop");
        assert!(world.get::<DrawnAsRound>(rocket).is_none());
        assert!(world.get::<NoRound>(rocket).is_none(), "a model not baked yet was taken as having no round");

        bake(&mut world, "rpg");
        world.run_system_once(draw_projectiles_as_their_rounds).unwrap();
        assert!(world.get::<DrawnAsRound>(rocket).is_some(), "the round never replaced the ball once baked");
    }
}
