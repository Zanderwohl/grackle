//! Lighting for things that carry no lightmap: bodies, corpses, placed props and projectiles. Each
//! one's meshes are tagged [`LIT_WHERE_IT_STANDS`], and [`LitMaterial`] reads, per pixel, where
//! the sun reaches from the sun map and the air's light from a 3D texture of [`AirLight`]
//! ([`AirMap`]). Every lit material is kept pointing at both. Not a `DirectionalLight`: Bevy
//! applies one to every mesh a camera draws, walls included. See documentation/lighting.md.

use std::f32::consts::PI;

use bevy::camera::visibility::RenderLayers;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

use crate::common::air_light::AIR_STEP;
use crate::common::app_mode::AppMode;
use crate::common::render_layers::VIEWMODEL;
use crate::common::skeleton::rig::Skeleton;
use crate::common::lightmap::BASE_AMBIENT;
use crate::common::sky::{Brightness, SunPosition};
use crate::common::air_lit::{retag, AirMapUniform, LitMaterial, LIT_WHERE_IT_STANDS};
use crate::game::projectile::Projectile;
use crate::game::viewmodel::{ViewmodelArm, ViewmodelPart};
use crate::game::world_prop::WorldProp;
use crate::common::sun_map::SunMap;
use crate::tool::sun_bake::{LightSheet, SunBake};

/// The air's light as a texture, and where it is. Built again when the sun bake lands.
#[derive(Resource, Default, Clone, Debug)]
pub struct AirMap {
    pub image: Option<Handle<Image>>,
    pub uniform: AirMapUniform,
    /// The sun bake's generation it was built from.
    built_from: Option<u64>,
}

/// Half floats, filtered: the texture is sampled between texels.
fn air_image(grid: &crate::common::air_light::AirGrid) -> Image {
    let data = grid
        .texels
        .iter()
        .flat_map(|texel| texel.to_array())
        .flat_map(|channel| half::f16::from_f32(channel).to_le_bytes())
        .collect();
    let mut image = Image::new(
        Extent3d { width: grid.size.x, height: grid.size.y, depth_or_array_layers: grid.size.z },
        TextureDimension::D3,
        data,
        TextureFormat::Rgba16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}

fn build_the_air_map(
    sun_bake: Res<SunBake>,
    brightness: Res<Brightness>,
    mut map: ResMut<AirMap>,
    mut images: ResMut<Assets<Image>>,
) {
    let generation = sun_bake.generation();
    let skipped = sun_bake.skips_the_bake();
    let built = map.built_from == Some(generation);
    let wanted_flags = UVec4::new(u32::from(!skipped && map.image.is_some()), 0, 0, 0);
    if built && map.uniform.flags == wanted_flags && map.uniform.size.w == brightness.ambient && !brightness.is_changed() {
        return;
    }
    if !built {
        map.built_from = Some(generation);
        match sun_bake.air().grid() {
            Some(grid) => {
                map.image = Some(images.add(air_image(&grid)));
                map.uniform.origin = grid.origin.as_vec3().extend(AIR_STEP);
                map.uniform.size = grid.size.as_vec3().extend(brightness.ambient);
            }
            None => map.image = None,
        }
    }
    map.uniform.size.w = brightness.ambient.max(1e-3);
    map.uniform.flags = UVec4::new(u32::from(!skipped && map.image.is_some()), 0, 0, 0);
}

/// Read before written, so a material already right is not marked changed.
fn keep_the_sun_on_lit_materials(
    position: Res<SunPosition>,
    brightness: Res<Brightness>,
    map: Res<SunMap>,
    air: Res<AirMap>,
    sheet: Res<LightSheet>,
    mut events: MessageReader<AssetEvent<LitMaterial>>,
    mut materials: ResMut<Assets<LitMaterial>>,
) {
    let all = position.is_changed() || brightness.is_changed() || map.is_changed() || air.is_changed() || sheet.is_changed();
    if !all && events.is_empty() {
        return;
    }
    // Bevy's diffuse is albedo / π × illuminance and a texel is albedo × value, so × π matches a
    // body facing the sun to a wall facing it.
    let sun = position.toward().extend(brightness.sun * PI);
    let wanted = |own: UVec4| {
        let mut uniform = map.uniform;
        uniform.flags.y = own.y;
        uniform
    };
    let sheet_uniform = sheet.uniform();
    let stale = |material: &LitMaterial| {
        let lit = &material.extension;
        lit.sun != sun
            || lit.sun_map != wanted(lit.sun_map.flags)
            || lit.sun_depth != map.image
            || lit.fine_map != map.fine
            || lit.fine_depth != map.fine_image
            || lit.air_map != air.uniform
            || lit.air_light != air.image
            || lit.light_sheet != sheet_uniform
            || lit.light_sheet_image != sheet.image
    };
    let ids: Vec<_> = if all {
        events.clear();
        materials.iter().filter_map(|(id, material)| stale(material).then_some(id)).collect()
    } else {
        events.read().filter_map(|event| match event {
            AssetEvent::Added { id } if materials.get(*id).is_some_and(stale) => Some(*id),
            _ => None,
        }).collect()
    };
    for id in ids {
        if let Some(mut material) = materials.get_mut(id) {
            let lit = &mut material.extension;
            lit.sun = sun;
            lit.sun_map = wanted(lit.sun_map.flags);
            lit.sun_depth = map.image.clone();
            lit.fine_map = map.fine;
            lit.fine_depth = map.fine_image.clone();
            lit.air_map = air.uniform;
            lit.air_light = air.image.clone();
            lit.light_sheet = sheet_uniform;
            lit.light_sheet_image = sheet.image.clone();
        }
    }
}

/// Other modes light their own scenes, so they keep the default.
fn follow_the_map_ambient(
    mode: Res<State<AppMode>>,
    brightness: Res<Brightness>,
    sun_bake: Res<SunBake>,
    prop_lighting: Option<Res<crate::prop::lighting::PropLighting>>,
    mut ambient: ResMut<GlobalAmbientLight>,
) {
    let wanted = match (mode.get(), prop_lighting) {
        (mode, _) if mode.shows_the_world() => sun_bake.ambient(&brightness),
        (mode, Some(lighting)) if mode.shows_a_prop() => lighting.ambient,
        _ => BASE_AMBIENT,
    };
    if ambient.brightness != wanted {
        ambient.brightness = wanted;
    }
}

/// A root lit where it stands, as a body or a placed prop is.
#[derive(Component, Default)]
pub struct LitWhereItStands;

/// Every frame: a mesh joins a body as it is dressed or a weapon is swapped. The tag is the same
/// for everything, so only a change of mode or bake, or a mesh joining, writes any.
#[allow(clippy::type_complexity)]
fn light_what_moves(
    mode: Res<State<AppMode>>,
    sun_bake: Res<SunBake>,
    roots: Query<Entity, Or<(With<Skeleton>, With<WorldProp>, With<Projectile>, With<LitWhereItStands>)>>,
    arrived: Query<Entity, Or<(Added<Mesh3d>, Changed<ChildOf>)>>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    mut meshes: Query<Option<Mut<MeshTag>>, With<Mesh3d>>,
    viewmodel: Query<(Entity, &RenderLayers), (With<Mesh3d>, Or<(With<ViewmodelPart>, With<ViewmodelArm>)>)>,
    new_roots: Query<(), Or<(Added<Skeleton>, Added<WorldProp>, Added<Projectile>, Added<LitWhereItStands>)>>,
    mut seen: Local<Option<(bool, u64)>>,
    mut commands: Commands,
) {
    // The prop editor stands a figure at the origin with the map hidden round it.
    let tag = (mode.get().shows_the_world() && !sun_bake.skips_the_bake()).then_some(LIT_WHERE_IT_STANDS);
    let now = (tag.is_some(), sun_bake.generation());
    let stale = *seen != Some(now);
    *seen = Some(now);

    let mut joined = bevy::platform::collections::HashSet::new();
    for mesh in &arrived {
        if let Some(root) = std::iter::once(mesh).chain(parents.iter_ancestors(mesh)).find(|entity| roots.contains(*entity)) {
            joined.insert(root);
        }
    }
    for root in &roots {
        if !(stale || joined.contains(&root) || new_roots.contains(root)) {
            continue;
        }
        for entity in std::iter::once(root).chain(children.iter_descendants(root)) {
            if let Ok(current) = meshes.get_mut(entity) {
                retag(entity, tag, current, &mut commands);
            }
        }
    }
    for (entity, layers) in &viewmodel {
        if layers.intersects(&RenderLayers::layer(VIEWMODEL))
            && let Ok(current) = meshes.get_mut(entity)
        {
            retag(entity, tag, current, &mut commands);
        }
    }
}

pub struct SunlitPlugin;

impl Plugin for SunlitPlugin {
    fn build(&self, app: &mut App) {
        // Ungated: bodies stand in the editor too.
        app.add_plugins(super::fog::FogPlugin)
            .init_resource::<SunMap>()
            .init_resource::<AirMap>()
            .init_resource::<LightSheet>()
            .add_systems(
                Update,
                (follow_the_map_ambient, build_the_air_map, keep_the_sun_on_lit_materials, light_what_moves)
                    .chain()
                    .after(crate::common::sun_map::PlaceSunMaps),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::class::Class;
    use crate::common::skeleton::rig::humanoid;
    use crate::game::player::LocalPlayer;

    #[test]
    fn new_materials_get_the_current_sun_and_follow_later_changes() {
        use crate::common::air_lit::{lit, map_lit};
        let mut app = App::new();
        app.init_resource::<SunPosition>()
            .init_resource::<Brightness>()
            .init_resource::<SunMap>()
            .init_resource::<AirMap>()
            .init_resource::<LightSheet>()
            .init_resource::<Assets<LitMaterial>>()
            .add_message::<AssetEvent<LitMaterial>>()
            .add_systems(Update, keep_the_sun_on_lit_materials);
        app.update();
        let mut materials = app.world_mut().resource_mut::<Assets<LitMaterial>>();
        let wall = materials.add(map_lit(default()));
        let body = materials.add(lit(default()));
        for id in [wall.id(), body.id()] {
            app.world_mut().write_message(AssetEvent::<LitMaterial>::Added { id });
        }
        for brightness in [Brightness::default().sun, 123.0] {
            if brightness == 123.0 {
                app.world_mut().resource_mut::<Brightness>().sun = brightness;
            }
            app.update();
            let materials = app.world().resource::<Assets<LitMaterial>>();
            for (handle, flag) in [(&wall, 1), (&body, 0)] {
                let material = &materials.get(handle).unwrap().extension;
                assert_eq!(material.sun.w, brightness * PI);
                assert_eq!(material.sun_map.flags.y, flag);
            }
        }
    }

    /// Two bodies apart, ours one of them, and a viewmodel mesh.
    fn app() -> (App, Entity, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins(bevy::state::app::StatesPlugin).init_state::<AppMode>();
        app.init_resource::<SunBake>()
            .init_resource::<SunPosition>()
            .init_resource::<Brightness>()
            .add_systems(Update, light_what_moves);
        let mut body = |at: Vec3, ours: bool| {
            let skeleton = humanoid(crate::common::class::ClassBuilds::shipped().of(Class::Heavy));
            let mut root = app.world_mut().spawn((skeleton, GlobalTransform::from_translation(at)));
            if ours {
                root.insert(LocalPlayer);
            }
            let root = root.id();
            app.world_mut().spawn((Mesh3d::default(), ChildOf(root))).id()
        };
        let outside = body(Vec3::new(4.0, 0.0, 4.0), true);
        let inside = body(Vec3::new(24.0, 0.0, 4.0), false);
        let viewmodel = app.world_mut().spawn((Mesh3d::default(), RenderLayers::layer(VIEWMODEL), ViewmodelPart)).id();
        app.update();
        (app, outside, inside, viewmodel)
    }

    fn tag(app: &App, part: Entity) -> Option<u32> {
        app.world().get::<MeshTag>(part).map(|tag| tag.value)
    }

    /// Where the sun reaches is the map's question, per pixel; the tag only says the map applies.
    #[test]
    fn every_body_in_the_world_is_lit_by_the_map() {
        let (app, outside, inside, viewmodel) = app();
        let by_the_map = |part| tag(&app, part).expect("every part is tagged") == LIT_WHERE_IT_STANDS;
        assert!(by_the_map(outside) && by_the_map(inside));
        assert_eq!(tag(&app, viewmodel), tag(&app, outside), "the viewmodel is not lit as our body is");
    }

    /// The prop editor stands things up with the map hidden, so nothing there is lit by it.
    #[test]
    fn nothing_is_tagged_where_the_map_is_not_shown() {
        let (mut app, outside, inside, viewmodel) = app();
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Prop);
        app.update();
        app.update();
        for part in [outside, inside, viewmodel] {
            assert_eq!(tag(&app, part), None);
        }
    }
}
