//! The material that the sun map lights: standard, with the sun added where the map says it
//! reaches. A mesh tagged [`LIT_WHERE_IT_STANDS`] also has its ambient scaled by the air's light
//! where each pixel is ([`AirMapUniform`]). A mesh with no tag draws as plain standard unless its
//! material is [`map_lit`], as a wall's is. A mesh tagged
//! [`LIGHTMAPPED`](crate::common::lightmap::LIGHTMAPPED) reads its light off the light sheet in
//! place of the ambient.
//! See documentation/lighting.md.
//!
//! A material with a [`Triplanar`] texture samples it on the three planes of the mesh's own space,
//! blended by the normal, rather than through the mesh's UVs; prop surfaces are drawn this way.

use bevy::asset::embedded_asset;
use bevy::mesh::MeshTag;
use bevy::pbr::{ExtendedMaterial, MaterialExtension};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::{load_shader_library, ShaderRef};

use crate::common::sun_map::SunMapUniform;
use crate::common::varied::VariedUniform;

pub type LitMaterial = ExtendedMaterial<StandardMaterial, AirLit>;

#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct AirLit {
    /// Unit, toward the sun, and its illuminance in `w`.
    #[uniform(100)]
    pub sun: Vec4,
    #[uniform(100)]
    pub fog: crate::game::fog::MapFog,
    /// `x` is the [`CameraFilter::code`](crate::common::camera_filter::CameraFilter::code) in
    /// force for the play view; the rest is padding.
    #[uniform(101)]
    pub filter: UVec4,
    /// `x` is repeats per meter of the mesh's own space, 0 leaving the textures below unread; `y`
    /// is 1 when there is a normal map. With no triplanar maps, a positive `w` sets the upward
    /// speed in meters per second of the emissive noise tile.
    #[uniform(102)]
    pub triplanar: Vec4,
    /// Multiplies the base color in sRGB, or supplies linear noise for the glow.
    #[texture(103)]
    #[sampler(104)]
    pub triplanar_color: Option<Handle<Image>>,
    /// glTF-packed: roughness in green, metallic in blue, in place of the base's.
    #[texture(105)]
    #[sampler(106)]
    pub triplanar_metallic_roughness: Option<Handle<Image>>,
    /// Texture-graph's convention: green points down the image.
    #[texture(107)]
    #[sampler(108)]
    pub triplanar_normal: Option<Handle<Image>>,
    /// Where the sun map is; `flags.y` is this material's own, the rest the map's.
    #[uniform(109)]
    pub sun_map: SunMapUniform,
    /// [`crate::common::sun_map::encode`]d depths, read texel by texel.
    #[texture(110, sample_type = "float", filterable = false)]
    pub sun_depth: Option<Handle<Image>>,
    #[uniform(114)]
    pub fine_map: SunMapUniform,
    #[texture(115, sample_type = "float", filterable = false)]
    pub fine_depth: Option<Handle<Image>>,
    #[uniform(111)]
    pub air_map: AirMapUniform,
    /// [`crate::common::air_light::AirGrid`]: light with a weight in `w`.
    #[texture(112, dimension = "3d")]
    #[sampler(113)]
    pub air_light: Option<Handle<Image>>,
    /// Which parameters differ across the map. Declared in `varied.wesl`.
    #[uniform(116)]
    pub varied: VariedUniform,
    /// [`crate::tool::sun_bake::LightSheet::uniform`]: texels each way, and 1 in `z` while there
    /// is a sheet.
    #[uniform(120)]
    pub light_sheet: Vec4,
    /// Every room's light, read through [`AirLit::air_light`]'s sampler, which spares the pipeline
    /// one of its sixteen. A mesh tagged [`crate::common::lightmap::LIGHTMAPPED`] reads its
    /// `UV_1` there in place of the ambient.
    #[texture(121)]
    pub light_sheet_image: Option<Handle<Image>>,
    /// The material's maps at each level of those parameters, read through the mesh's UVs and
    /// [`AirLit::triplanar_color`]'s sampler, which spares the pipeline one of its sixteen.
    #[texture(117, dimension = "2d_array")]
    pub varied_color: Option<Handle<Image>>,
    #[texture(118, dimension = "2d_array")]
    pub varied_metallic_roughness: Option<Handle<Image>>,
    #[texture(119, dimension = "2d_array")]
    pub varied_normal: Option<Handle<Image>>,
}

/// A `MeshTag` bit: lit by the sun map and by the air where it stands.
pub const LIT_WHERE_IT_STANDS: u32 = 1 << 31;

/// In place where the mesh already has a tag, so a body walking through changing light costs no
/// commands. `try_`: a part can be despawned later in the frame its tag was asked for, as a body is
/// rebuilt or a projectile goes off.
pub fn retag(entity: Entity, tag: Option<u32>, current: Option<Mut<MeshTag>>, commands: &mut Commands) {
    match (tag, current) {
        (Some(wanted), Some(mut current)) => {
            if current.value != wanted {
                current.value = wanted;
            }
        }
        (Some(wanted), None) => {
            commands.entity(entity).try_insert(MeshTag::new(wanted));
        }
        (None, Some(_)) => {
            commands.entity(entity).try_remove::<MeshTag>();
        }
        (None, None) => {}
    }
}

/// Where the air's light is in the world.
#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType, Reflect)]
pub struct AirMapUniform {
    /// The first texel's lattice cell in `xyz`, the lattice step in meters in `w`.
    pub origin: Vec4,
    /// Texels each way in `xyz`; the global ambient in `w`, which the light is divided by.
    pub size: Vec4,
    /// `x`: 1 while there is a grid to read.
    pub flags: UVec4,
}

/// A texture-graph material's three maps, laid on by [`AirLit::set_triplanar`].
pub struct Triplanar {
    /// Meters of the mesh's own space one repeat covers.
    pub tile: f32,
    /// [`crate::prop::surface::PlaneTurns::packed`].
    pub turns: u32,
    pub color: Option<Handle<Image>>,
    pub metallic_roughness: Option<Handle<Image>>,
    pub normal: Option<Handle<Image>>,
}

impl AirLit {
    /// Body materials have no triplanar maps. Reuse their color binding so
    /// the glow needs no extra texture or sampler in the shared pipeline.
    pub fn set_burning_glow(&mut self, noise: Handle<Image>) {
        self.triplanar = Vec4::new(0.0, 0.0, 0.0, 0.8);
        self.triplanar_color = Some(noise);
    }

    pub fn set_triplanar(&mut self, maps: Triplanar) {
        self.triplanar = Vec4::new(1.0 / maps.tile, if maps.normal.is_some() { 1.0 } else { 0.0 }, maps.turns as f32, 0.0);
        self.triplanar_color = maps.color;
        self.triplanar_metallic_roughness = maps.metallic_roughness;
        self.triplanar_normal = maps.normal;
    }

    /// `repeating` is any image whose sampler repeats. `layers` are color, metallic-roughness and
    /// normal.
    pub fn set_varied(&mut self, varied: VariedUniform, repeating: Handle<Image>, layers: [Handle<Image>; 3]) {
        let [color, metallic_roughness, normal] = layers;
        self.varied = varied;
        self.triplanar_color = Some(repeating);
        self.varied_color = Some(color);
        self.varied_metallic_roughness = Some(metallic_roughness);
        self.varied_normal = Some(normal);
    }
}

impl MaterialExtension for AirLit {
    fn fragment_shader() -> ShaderRef {
        "embedded://grackle/common/air_lit.wesl".into()
    }
}

pub fn lit(base: StandardMaterial) -> LitMaterial {
    ExtendedMaterial { base, extension: AirLit::default() }
}

/// A material lit by the sun map whatever its mesh's tag: a wall, a decal on one.
pub fn map_lit(base: StandardMaterial) -> LitMaterial {
    let mut material = lit(base);
    material.extension.sun_map.flags.y = 1;
    material
}

/// Added through [`ensure`] by every plugin that makes the material, since those plugins also run
/// alone in tests.
pub struct AirLitPlugin;

impl Plugin for AirLitPlugin {
    fn build(&self, app: &mut App) {
        // It loads at once, and an app with no renderer has no shaders to load into.
        if app.world().contains_resource::<Assets<Shader>>() {
            load_shader_library!(app, "varied.wesl");
            load_shader_library!(app, "atmosphere.wesl");
        }
        embedded_asset!(app, "air_lit.wesl");
        app.add_plugins(MaterialPlugin::<LitMaterial>::default());
    }
}

pub fn ensure(app: &mut App) {
    if !app.is_plugin_added::<AirLitPlugin>() {
        app.add_plugins(AirLitPlugin);
    }
}
