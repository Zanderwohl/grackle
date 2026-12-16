//! Meshes get the map's fog with their lighting. Hanabi binds the same data as a
//! six-texel image because its render modifiers can add textures but not uniforms.

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, ShaderType, TextureDimension, TextureFormat};
use bevy_hanabi::prelude::*;

use super::muzzle_flash::MuzzleFlashMaterial;
use crate::common::air_lit::LitMaterial;
use crate::common::app_mode::AppMode;
use crate::editor::map_metadata::MapMetadata;
use crate::material::sky::SkyGradient;

#[derive(Resource, Clone, Copy, Debug, Default, Reflect, ShaderType, PartialEq)]
pub struct MapFog {
    sky: SkyGradient,
    inverse_distance: Vec4,
}

impl MapFog {
    fn image(self) -> Image {
        let bytes = std::iter::once(self.inverse_distance)
            .chain(self.sky.stops)
            .flat_map(|v| v.to_array())
            .flat_map(|v| half::f16::from_f32(v).to_le_bytes())
            .collect();
        Image::new(
            Extent3d { width: 6, height: 1, depth_or_array_layers: 1 },
            TextureDimension::D2,
            bytes,
            TextureFormat::Rgba16Float,
            RenderAssetUsages::default(),
        )
    }
}

#[derive(Resource)]
struct FogImage(Handle<Image>);

fn publish(
    mut commands: Commands,
    metadata: Res<MapMetadata>,
    mode: Res<State<AppMode>>,
    mut fog: ResMut<MapFog>,
    image: Option<Res<FogImage>>,
    mut images: ResMut<Assets<Image>>,
    mut flashes: ResMut<Assets<MuzzleFlashMaterial>>,
    mut materials: ResMut<Assets<LitMaterial>>,
) {
    if image.is_some() && !metadata.is_changed() && !mode.is_changed() {
        return;
    }
    let next = if mode.get().shows_the_world() && metadata.fog_distance > 0 {
        MapFog { sky: metadata.sky.into(), inverse_distance: Vec4::X / metadata.fog_distance as f32 }
    } else {
        default()
    };
    if image.is_some() && next == *fog {
        return;
    }
    fog.set_if_neq(next);
    for (_, material) in materials.iter_mut() {
        material.extension.fog = next;
    }
    for (_, flash) in flashes.iter_mut() {
        flash.fog = next;
    }
    if let Some(image) = image {
        *images.get_mut(&image.0).unwrap() = next.image();
    } else {
        commands.insert_resource(FogImage(images.add(next.image())));
    }
}

// A beam can be created and drawn in the same frame. Its asset event already
// schedules extraction, so updating it here needs no second modification event.
fn fog_new_materials(
    fog: Res<MapFog>,
    mut events: MessageReader<AssetEvent<LitMaterial>>,
    mut materials: ResMut<Assets<LitMaterial>>,
) {
    for event in events.read() {
        if let AssetEvent::Added { id } | AssetEvent::Modified { id } = event
            && let Some(material) = materials.get_mut_untracked(*id)
        {
            material.extension.fog = *fog;
        }
    }
}

fn bind_particles(
    mut commands: Commands,
    image: Res<FogImage>,
    effects: Res<Assets<EffectAsset>>,
    mut particles: Query<(Entity, &ParticleEffect, Option<&mut EffectMaterial>), Changed<ParticleEffect>>,
) {
    for (entity, effect, material) in &mut particles {
        let Some(asset) = effects.get(&effect.handle) else { continue };
        let slots = asset.texture_layout();
        if !slots.layout.last().is_some_and(|s| s.name == "map_fog") {
            continue;
        }
        if let Some(mut material) = material {
            material.images.truncate(slots.layout.len() - 1);
            material.images.push(image.0.clone());
        } else {
            commands.entity(entity).insert(EffectMaterial { images: vec![image.0.clone()] });
        }
    }
}

pub struct FogPlugin;
impl Plugin for FogPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MapFog>()
            .add_systems(Update, publish.after(crate::common::sky::publish_sky))
            .add_systems(PostUpdate, fog_new_materials.after(bevy::asset::AssetEventSystems))
            .add_systems(PostUpdate, bind_particles.before(EffectSystems::CompileEffects));
    }
}

#[derive(Clone, Copy, Reflect)]
pub struct ParticleFog {
    slot: usize,
    additive: bool,
}

impl ParticleFog {
    pub fn new(module: &mut Module, additive: bool) -> Self {
        let slot = module.texture_layout().layout.len();
        module.add_texture_slot("map_fog", SlotDimension::D2);
        Self { slot, additive }
    }
}

impl Modifier for ParticleFog {
    fn context(&self) -> ModifierContext {
        ModifierContext::Render
    }
    fn as_render(&self) -> Option<&dyn RenderModifier> {
        Some(self)
    }
    fn as_render_mut(&mut self) -> Option<&mut dyn RenderModifier> {
        Some(self)
    }
    fn into_boxed_render(self: Box<Self>) -> Option<Box<dyn RenderModifier>> {
        Some(self)
    }
    fn attributes(&self) -> std::borrow::Cow<'_, [bevy_hanabi::Attribute]> {
        std::borrow::Cow::Borrowed(&[])
    }
    fn boxed_clone(&self) -> bevy_hanabi::BoxedModifier {
        Box::new(*self)
    }
    fn apply(&self, _: &mut Module, _: &mut bevy_hanabi::ShaderWriter) -> Result<(), ExprError> {
        unreachable!("render modifier")
    }
}

impl RenderModifier for ParticleFog {
    fn as_modifier(&self) -> &dyn Modifier {
        self
    }
    fn boxed_render_clone(&self) -> Box<dyn RenderModifier> {
        Box::new(*self)
    }
    fn apply_render(&self, _: &mut Module, context: &mut RenderContext) -> Result<(), ExprError> {
        context.render_extra += include_str!("../common/atmosphere.wesl");
        context.fragment_code += &include_str!("particle_fog.wesl")
            .replace("FOG_TEXTURE", &format!("material_texture_{}", self.slot))
            .replace("ADDITIVE", &self.additive.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::sky::SkyTime;

    #[test]
    fn changing_the_sky_or_leaving_the_map_updates_the_same_particle_image() {
        let mut app = App::new();
        app.init_resource::<MapMetadata>()
            .init_resource::<MapFog>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<MuzzleFlashMaterial>>()
            .init_resource::<Assets<LitMaterial>>()
            .insert_resource(State::new(AppMode::Editor))
            .add_systems(Update, publish);
        app.update();
        let image = app.world().resource::<FogImage>().0.clone();
        let data = |app: &App| app.world().resource::<Assets<Image>>().get(&image).unwrap().data.clone().unwrap();
        let clear = data(&app);
        app.world_mut().resource_mut::<MapMetadata>().fog_distance = MapMetadata::DEFAULT_FOG_DISTANCE;
        app.update();
        let day = data(&app);
        assert_ne!(day, clear);
        assert_eq!(app.world().resource::<MapFog>().inverse_distance.x, 0.002);
        app.world_mut().resource_mut::<MapMetadata>().sky = SkyTime::Night;
        app.update();
        assert_ne!(data(&app), day);
        app.insert_resource(State::new(AppMode::Prop));
        app.update();
        assert_eq!(data(&app), clear);
    }

    #[test]
    fn a_new_material_gets_fog_before_its_first_extraction() {
        let mut app = App::new();
        let fog = MapFog { sky: SkyTime::Day.into(), inverse_distance: Vec4::X / 500.0 };
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<LitMaterial>()
            .insert_resource(fog)
            .add_systems(PostUpdate, fog_new_materials.after(bevy::asset::AssetEventSystems));
        let handle = app.world_mut().resource_mut::<Assets<LitMaterial>>().add(crate::common::air_lit::lit(default()));
        app.update();
        assert_eq!(app.world().resource::<Assets<LitMaterial>>().get(&handle).unwrap().extension.fog, fog);
    }

    #[test]
    fn particle_fragment_and_shared_sky_math_validate_together() {
        use wgpu::naga;
        let source = format!(
            "{}
            struct View {{
                viewport: vec4<f32>, clip_from_view: mat4x4<f32>,
                world_from_clip: mat4x4<f32>, world_position: vec3<f32>,
            }}
            @group(0) @binding(0) var<uniform> view: View;
            @group(0) @binding(1) var material_texture_1: texture_2d<f32>;
            struct VertexOutput {{ @builtin(position) position: vec4<f32>, @location(0) color: vec4<f32> }}
            @fragment fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {{
                var color = in.color;
                {}
                return color;
            }}",
            include_str!("../common/atmosphere.wesl"),
            include_str!("particle_fog.wesl").replace("FOG_TEXTURE", "material_texture_1").replace("ADDITIVE", "false")
        );
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty()).validate(&module).unwrap();
    }
}
