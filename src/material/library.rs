//! Materials by name for the map, baked on Bevy's device.
//!
//! A name is looked for under every pack's `materials/` the first time a room asks for it, the
//! last pack holding it winning as for props, and baked once into a tile of [`TILE_TEXELS`] that
//! repeats across the wall ([`crate::tool::room::MATERIAL_TILE_METERS`] per repeat): color,
//! glTF-packed metallic-roughness and a normal map, each mipmapped by texture-graph's
//! `MaterialMapper`.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use bevy::prelude::*;
use bevy::tasks::{futures_lite::future, AsyncComputeTaskPool, Task};
use texture_graph_core::{EvalCtx, Graph, ParamKind, ParamValue};
use texture_graph_gpu::{Baker, MaterialMapper, MaterialMaps, SRGB_VIEW};

use bevy::light::NotShadowCaster;

use super::gpu::{BakedTextures, BevyDevice, Encoding, Sampling};
use super::pit::{Pit, PIT};
use super::sky::{Sky, SkyMaterial};
use crate::common::sky::SKYBOX;
use super::{FILE_EXTENSION, MATERIALS_DIR};
use crate::common::air_lit::{map_lit, LitMaterial};
use crate::common::varied::{levels, Axis, VariedUniform};
use crate::common::assets::{Assets as PackAssets};
use crate::tool::bakes::{RoomBake, RoomSlotMesh};
use crate::common::palette::Palette;
use crate::tool::room::RoomSlot;
use crate::common::team::Side;
use crate::tool::room::RoomSurfaces;
use crate::common::material_ref::{BakeKey, MaterialRef};

pub const TILE_TEXELS: u32 = 512;

/// What a slot with no material, or one naming nothing that exists, is drawn with. Plain white only
/// if this is missing too.
pub fn default_material(slot: RoomSlot) -> &'static str {
    match slot {
        RoomSlot::Floor => "grid_gray",
        RoomSlot::Walls => "orange",
        RoomSlot::Ceiling => "grid_light",
    }
}

/// texture-graph's normals are +Y down the image (`n.y = -dh/drow`, DirectX's way) and Bevy's
/// bitangent points up it, so they are flipped. Unflipped, every bump is lit from the wrong side;
/// `texture_graph_normals_face_uphill_on_a_wall` is what decides this.
pub(crate) const FLIP_NORMAL_MAP_Y: bool = true;

pub struct LibraryEntry {
    pub material: Handle<LitMaterial>,
    bake: BakeKey,
    maps: [AssetId<Image>; 3],
    /// The file it was baked from, the last pack's.
    pub file: PathBuf,
}

impl LibraryEntry {
    /// The color map, which is what a preview of it shows.
    pub fn color_map(&self) -> AssetId<Image> {
        self.maps[0]
    }

    /// The color, metallic-roughness and normal maps, every varying parameter at its default.
    pub fn maps(&self) -> [Handle<Image>; 3] {
        self.maps.map(BakedTextures::handle)
    }
}

struct Varying {
    param: String,
    min: f32,
    max: f32,
    default: f32,
}

/// One bake's textures, shared by every entry whose reference has its [`BakeKey`].
struct Sheet {
    maps: [AssetId<Image>; 3],
    varying: Vec<Varying>,
    /// The same three maps as arrays, a layer per combination of levels, the first parameter's
    /// changing fastest. `None` when nothing varies.
    layers: Option<[AssetId<Image>; 3]>,
    file: PathBuf,
}

impl Sheet {
    fn ids(&self) -> impl Iterator<Item = AssetId<Image>> {
        self.maps.into_iter().chain(self.layers.into_iter().flatten())
    }
}

struct SheetMaps {
    maps: MaterialMaps,
    varying: Vec<Varying>,
    layers: Option<[wgpu::Texture; 3]>,
    file: PathBuf,
}

/// What a bake on the async compute pool hands back, with the baker it borrowed.
struct Baked {
    name: MaterialRef,
    baker: (Baker, MaterialMapper),
    maps: Option<SheetMaps>,
}

#[derive(Resource, Default)]
pub struct MaterialLibrary {
    /// Made on first use: the render device does not exist while plugins build. Lent to the bake
    /// in flight.
    baker: Option<(Baker, MaterialMapper)>,
    /// `None`: looked for and not there, or would not bake.
    entries: HashMap<MaterialRef, Option<LibraryEntry>>,
    /// `None` as for `entries`. Gone with the last entry drawn from it.
    sheets: HashMap<BakeKey, Option<Sheet>>,
    /// Asked for and not yet started, nearest first.
    queue: VecDeque<MaterialRef>,
    baking: Option<(MaterialRef, Task<Baked>)>,
    /// The bake in flight was forgotten while it ran, so it lands as nothing and is asked again.
    stale: bool,
    /// Materials an open picker shows, which [`evict_unwanted_bakes`] keeps.
    pub(super) previewed: std::collections::HashSet<MaterialRef>,
    /// Bumped by forgetting, so what read a material's file reads it again after a save.
    generation: u64,
}

impl MaterialLibrary {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn get(&self, name: &MaterialRef) -> Option<&LibraryEntry> {
        self.entries.get(name).and_then(Option::as_ref)
    }

    /// Looked for already, whether or not it was there.
    pub fn has_looked_for(&self, name: &MaterialRef) -> bool {
        self.entries.contains_key(name)
    }

    /// A bake is queued or running.
    pub fn busy(&self) -> bool {
        self.baking.is_some() || !self.queue.is_empty()
    }

    fn asked(&self, name: &MaterialRef) -> bool {
        self.entries.contains_key(name)
            || self.baking.as_ref().is_some_and(|(baking, _)| baking == name)
            || self.queue.iter().any(|queued| queued == name)
    }

    /// `name` was looked for and is not there, or would not bake.
    pub fn missing(&self, name: &MaterialRef) -> bool {
        matches!(self.entries.get(name), Some(None))
    }

    /// Queues `name` to be baked, behind whatever is queued already, unless it is baked, queued
    /// or baking. [`MaterialLibrary::get`] has it once [`run_bakes`] has.
    pub fn request(&mut self, name: &MaterialRef) -> Option<&LibraryEntry> {
        if !self.asked(name) {
            self.queue.push_back(name.clone());
        }
        self.get(name)
    }

    /// As [`MaterialLibrary::request`], ahead of everything queued: for what is being drawn.
    pub fn request_first(&mut self, name: &MaterialRef) -> Option<&LibraryEntry> {
        if !self.entries.contains_key(name) && self.baking.as_ref().is_none_or(|(baking, _)| baking != name) {
            self.queue.retain(|queued| queued != name);
            self.queue.push_front(name.clone());
        }
        self.get(name)
    }

    /// Every material, as after the packs changed.
    pub fn forget_all(&mut self, baked: &mut BakedTextures, standard: &mut Assets<LitMaterial>) {
        let names: Vec<String> = self.entries.keys().map(|key| key.name.clone()).collect();
        for name in names {
            self.forget(&name, baked, standard);
        }
        self.entries.clear();
        self.sheets.clear();
        self.stale |= self.baking.is_some();
        self.generation += 1;
    }

    /// Every bake of `name`, whatever its values.
    pub fn forget(&mut self, name: &str, baked: &mut BakedTextures, standard: &mut Assets<LitMaterial>) {
        let keys: Vec<MaterialRef> = self.entries.keys().filter(|key| key.name == name).cloned().collect();
        for key in keys {
            self.drop_entry(&key, baked, standard);
        }
        self.sheets.retain(|key, _| key.name != name);
        self.stale |= self.baking.as_ref().is_some_and(|(baking, _)| baking.name == name);
        self.generation += 1;
    }

    fn finish(&mut self, done: Baked, baked: &mut BakedTextures, standard: &mut Assets<LitMaterial>) {
        self.baker = Some(done.baker);
        if std::mem::take(&mut self.stale) {
            self.request_first(&done.name);
            return;
        }
        let sheet = done.maps.map(|SheetMaps { maps, varying, layers, file }| {
            info!("Baked material {} from {}", done.name.name, file.display());
            let mut insert = |[color, metallic_roughness, normal]: [&wgpu::Texture; 3]| {
                [
                    baked.insert(color, Sampling::Repeat, Encoding::Color),
                    baked.insert(metallic_roughness, Sampling::Repeat, Encoding::Data),
                    baked.insert(normal, Sampling::Repeat, Encoding::Data),
                ]
            };
            Sheet {
                maps: insert([&maps.color, &maps.metallic_roughness, &maps.normal]),
                layers: layers.as_ref().map(|layers| insert(layers.each_ref())),
                varying,
                file,
            }
        });
        if sheet.is_none() {
            warn!("No material named {}; drawing its surfaces as the default", done.name.name);
        }
        self.sheets.insert(done.name.bake_key(), sheet);
        self.draw_from_sheet(done.name, standard);
    }

    /// `false` when `name` has no bake yet.
    fn draw_from_sheet(&mut self, name: MaterialRef, standard: &mut Assets<LitMaterial>) -> bool {
        let bake = name.bake_key();
        let Some(sheet) = self.sheets.get(&bake) else { return false };
        let entry = sheet.as_ref().map(|sheet| LibraryEntry {
            material: standard.add(drawn_from(sheet, &name)),
            maps: sheet.maps,
            file: sheet.file.clone(),
            bake,
        });
        self.entries.insert(name, entry);
        true
    }

    /// Takes out of the queue what needs no bake: an expression changed on a parameter that already
    /// varies.
    fn draw_queued(&mut self, standard: &mut Assets<LitMaterial>) {
        for name in std::mem::take(&mut self.queue) {
            if !self.draw_from_sheet(name.clone(), standard) {
                self.queue.push_back(name);
            }
        }
    }

    /// Frees its bake too, unless another entry draws from it.
    fn drop_entry(&mut self, name: &MaterialRef, baked: &mut BakedTextures, standard: &mut Assets<LitMaterial>) {
        let Some(Some(entry)) = self.entries.remove(name) else { return };
        standard.remove(&entry.material);
        if self.entries.values().flatten().any(|other| other.bake == entry.bake) {
            return;
        }
        for map in self.sheets.remove(&entry.bake).flatten().iter().flat_map(Sheet::ids) {
            baked.remove(map);
        }
    }
}

fn drawn_from(sheet: &Sheet, name: &MaterialRef) -> LitMaterial {
    let [color, metallic_roughness, normal] = sheet.maps.map(BakedTextures::handle);
    let varying = name.varying();
    let axes: Vec<Axis> = sheet
        .varying
        .iter()
        .filter_map(|on| {
            let (_, ops) = varying.iter().find(|(param, _)| *param == on.param)?;
            Some(Axis { min: on.min, max: on.max, default: on.default, ops: ops.clone() })
        })
        .collect();
    // Both multiply the texture's value, so 1 lets the map decide.
    let finish = StandardMaterial { perceptual_roughness: 1.0, metallic: 1.0, ..default() };
    if let Some(layers) = sheet.layers {
        let mut material = map_lit(finish);
        material.extension.set_varied(VariedUniform::new(&axes), color, layers.map(BakedTextures::handle));
        return material;
    }
    map_lit(StandardMaterial {
        base_color_texture: Some(color),
        metallic_roughness_texture: Some(metallic_roughness),
        normal_map_texture: Some(normal),
        flip_normal_map_y: FLIP_NORMAL_MAP_Y,
        ..finish
    })
}

/// A mesh still draws with it, and would have no material until its replacement lands.
fn held_elsewhere(material: &Handle<LitMaterial>) -> bool {
    match material {
        Handle::Strong(strong) => std::sync::Arc::strong_count(strong) > 1,
        Handle::Uuid(..) => true,
    }
}

/// Drops queued and baked materials with values that nothing draws, so dragging a slider leaves one
/// bake rather than one a frame. A new kind of thing that draws a material with values must be
/// added to `wanted`, or its bake is dropped.
#[allow(clippy::type_complexity)]
pub fn evict_unwanted_bakes(
    mut library: ResMut<MaterialLibrary>,
    mut baked: ResMut<BakedTextures>,
    mut standard: ResMut<Assets<LitMaterial>>,
    palette: Res<Palette>,
    rooms: Query<(&RoomSurfaces, Option<&Side>)>,
    stamps: Query<(&crate::editor::path_texture::PathTextureSpec, Option<&Side>)>,
    surfaces: Option<Res<crate::prop::baked::SurfaceMaterials>>,
) {
    let with_values = |key: &MaterialRef| !key.params.is_empty();
    if !library.queue.iter().any(with_values) && !library.entries.keys().any(with_values) {
        return;
    }
    let mut wanted = library.previewed.clone();
    for (surfaces, side) in &rooms {
        wanted.extend(palette.paint_slots(Some(surfaces), side.copied()).into_iter().flatten().filter(|key| with_values(key)).cloned());
    }
    for (spec, side) in &stamps {
        let paint = spec.material.as_ref().and_then(|paint| palette.resolve(paint, side.copied(), &spec.defined));
        wanted.extend(paint.filter(|key| with_values(key)).cloned());
    }
    if let Some(surfaces) = &surfaces {
        wanted.extend(surfaces.textured().map(|(texture, _)| texture.material()).filter(with_values));
    }
    let unwanted = |key: &MaterialRef| with_values(key) && !wanted.contains(key);
    // Nothing draws an evicted bake, so nothing repaints.
    let library = library.bypass_change_detection();
    if library.queue.iter().any(unwanted) {
        library.queue.retain(|key| !unwanted(key));
    }
    let gone: Vec<MaterialRef> = library
        .entries
        .iter()
        .filter(|(key, entry)| unwanted(key) && entry.as_ref().is_none_or(|entry| !held_elsewhere(&entry.material)))
        .map(|(key, _)| key.clone())
        .collect();
    for key in gone {
        library.drop_entry(&key, &mut baked, &mut standard);
    }
}

/// Every pack's copy of `name`, highest-priority pack last.
fn read_copies(name: &str, packs: &PackAssets) -> Vec<(PathBuf, Vec<u8>)> {
    let relative = format!("{MATERIALS_DIR}/{name}.{FILE_EXTENSION}");
    packs.packs().iter().filter_map(|pack| Some((pack.join(&relative), packs.read(pack, &relative).ok()?))).collect()
}

/// The highest pack's copy of `name` that parses, and its file.
pub fn read_graph(name: &str, packs: &PackAssets) -> Option<(Graph, PathBuf)> {
    parse_last(read_copies(name, packs))
}

/// The last copy that parses, so an overriding pack wins.
fn parse_last(copies: Vec<(PathBuf, Vec<u8>)>) -> Option<(Graph, PathBuf)> {
    let mut found = None;
    for (path, bytes) in copies {
        let parsed = String::from_utf8(bytes)
            .map_err(|e| e.to_string())
            .and_then(|text| texture_graph_core::load_from_str(&text).map_err(|e| e.to_string()));
        match parsed {
            Ok(file) => found = Some((file.graph, path)),
            Err(e) => warn!("{}: {e}", path.display()),
        }
    }
    found
}

/// Bakes `graph` with `params` bound, its varying parameters at their defaults and then at every
/// combination of their levels.
fn bake_sheet(baker: &mut Baker, mapper: &MaterialMapper, graph: &Graph, file: PathBuf, key: &BakeKey) -> Option<SheetMaps> {
    let mut bake = |ctx: &EvalCtx| {
        // Each submission passes the GPU gate on its own; see `gpu::submitting`.
        let out = baker
            .bake_output(graph, (TILE_TEXELS, TILE_TEXELS), ctx, false)
            .map_err(|e| warn!("Baking material {}: {e}", key.name))
            .ok()?;
        Some((mapper.maps(baker.ctx(), &out), baker.ctx().clone()))
    };
    let plain = EvalCtx { params: crate::common::material_ref::bindings(&key.params, &graph.params), ..EvalCtx::default() };
    let varying: Vec<Varying> = key
        .varied
        .iter()
        .filter_map(|param| {
            let decl = graph.params.get(param)?;
            let ParamKind::Scalar { min, max } = decl.kind else { return None };
            (min < max).then(|| Varying { param: param.clone(), min, max, default: decl.default.as_scalar().unwrap_or(min) })
        })
        .collect();
    let (maps, _) = bake(&plain)?;
    if varying.is_empty() {
        return Some(SheetMaps { maps, varying, layers: None, file });
    }
    let levels = levels(varying.len());
    let count = levels.pow(varying.len() as u32);
    let mut layers: Option<[wgpu::Texture; 3]> = None;
    for layer in 0..count {
        let mut ctx = plain.clone();
        let mut place = layer;
        for on in &varying {
            let share = (place % levels) as f32 / (levels - 1) as f32;
            ctx.params.insert(on.param.clone(), ParamValue::Scalar(on.min + (on.max - on.min) * share));
            place /= levels;
        }
        let (baked, device) = bake(&ctx)?;
        let from = [&baked.color, &baked.metallic_roughness, &baked.normal];
        let to = layers.get_or_insert_with(|| from.map(|map| layered(&device.device, map, count)));
        let mut encoder = device.device.create_command_encoder(&default());
        for (from, to) in from.into_iter().zip(to.iter()) {
            for mip_level in 0..from.mip_level_count() {
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo { mip_level, ..from.as_image_copy() },
                    wgpu::TexelCopyTextureInfo {
                        mip_level,
                        origin: wgpu::Origin3d { z: layer, ..default() },
                        ..to.as_image_copy()
                    },
                    from.size().mip_level_size(mip_level, wgpu::TextureDimension::D2),
                );
            }
        }
        device.submit(encoder.finish());
    }
    Some(SheetMaps { maps, varying, layers, file })
}

/// An empty texture like `map`, of `count` layers.
fn layered(device: &wgpu::Device, map: &wgpu::Texture, count: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("varied material"),
        size: wgpu::Extent3d { depth_or_array_layers: count, ..map.size() },
        mip_level_count: map.mip_level_count(),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: map.format(),
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        view_formats: SRGB_VIEW,
    })
}

/// Bakes the library's queue one material at a time on the async compute pool, so a frame never
/// waits on one, and takes each into the library as it lands. Without a device yet it waits.
pub fn run_bakes(
    mut library: ResMut<MaterialLibrary>,
    mut baked: ResMut<BakedTextures>,
    mut standard: ResMut<Assets<LitMaterial>>,
    packs: Res<PackAssets>,
    device: BevyDevice,
) {
    // Read first: a mutable borrow marks the resources changed, and `BakedTextures` is extracted
    // to the render world on every change.
    if library.baking.is_none() && library.queue.is_empty() {
        return;
    }
    library.draw_queued(&mut standard);
    if let Some((_, task)) = &mut library.baking {
        let Some(done) = future::block_on(future::poll_once(task)) else { return };
        library.baking = None;
        library.finish(done, &mut baked, &mut standard);
    }
    // Again, for what the bake that just landed can draw.
    library.draw_queued(&mut standard);
    if library.baker.is_none() {
        library.baker = device.baker().map(|baker| {
            let mapper = MaterialMapper::new(&baker.ctx().device);
            (baker, mapper)
        });
    }
    let Some(name) = library.queue.pop_front() else { return };
    let Some((mut baker, mapper)) = library.baker.take() else {
        library.queue.push_front(name);
        return;
    };
    let copies = read_copies(&name.name, &packs);
    let task_name = name.clone();
    let task = AsyncComputeTaskPool::get().spawn(async move {
        let maps = parse_last(copies)
            .and_then(|(graph, file)| bake_sheet(&mut baker, &mapper, &graph, file, &task_name.bake_key()));
        Baked { name: task_name, baker: (baker, mapper), maps }
    });
    library.baking = Some((name, task));
}

/// The materials the server's manifest lists, one at a time, so a room drawn after joining finds
/// each baked. A name leaves the list once its bake has landed.
pub fn bake_a_material_for_joining(mut build: ResMut<crate::common::joining::JoinBuild>, mut library: ResMut<MaterialLibrary>) {
    if !build.props.is_empty() {
        return;
    }
    let Some(name) = build.materials.front().cloned() else { return };
    let key = MaterialRef::named(name.clone());
    if library.has_looked_for(&key) {
        build.materials.pop_front();
        return;
    }
    library.request_first(&key);
    build.current = Some((crate::common::resource::ResourceKind::Material, name));
}

/// What decided the last pass of [`paint_rooms`].
#[derive(Default)]
pub struct Painted {
    /// A pass has run, so a frame where nothing below changed can be skipped.
    once: bool,
    /// A slot was left waiting for its material, so the next frame looks again.
    waiting: bool,
    /// The camera filter's plain white was in force.
    white: bool,
}

/// Runs on a frame where something a slot's paint depends on changed, and on every frame while a
/// slot waits for a bake. A slot painted [`SKYBOX`] swaps its `LitMaterial` for the [`Sky`];
/// one painted [`PIT`] takes the [`Pit`].
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn paint_rooms(
    mut commands: Commands,
    mut library: ResMut<MaterialLibrary>,
    mut standard: ResMut<Assets<LitMaterial>>,
    mut bake: ResMut<RoomBake>,
    palette: Res<Palette>,
    sky: Res<Sky>,
    pit: Res<Pit>,
    rooms: Query<(&RoomSurfaces, Option<&Side>)>,
    parts: Query<(Entity, &RoomSlotMesh, Option<&MeshMaterial3d<LitMaterial>>, Has<MeshMaterial3d<SkyMaterial>>)>,
    changed_rooms: Query<(), (With<RoomSurfaces>, Or<(Changed<RoomSurfaces>, Changed<Side>)>)>,
    changed_parts: Query<
        (),
        (
            With<RoomSlotMesh>,
            Or<(Changed<RoomSlotMesh>, Changed<MeshMaterial3d<LitMaterial>>, Changed<MeshMaterial3d<SkyMaterial>>)>,
        ),
    >,
    (mut lost_sides, mut lost_surfaces, mut lost_materials, mut lost_skies): (
        RemovedComponents<Side>,
        RemovedComponents<RoomSurfaces>,
        RemovedComponents<MeshMaterial3d<LitMaterial>>,
        RemovedComponents<MeshMaterial3d<SkyMaterial>>,
    ),
    mut light_only: crate::common::camera_filter::LightOnly,
    mut painted: Local<Painted>,
) {
    let white = light_only.white(&mut standard);
    // Drained either way, or a removal seen on a skipped frame is seen again later.
    let lost = lost_sides.read().count()
        + lost_surfaces.read().count()
        + lost_materials.read().count()
        + lost_skies.read().count()
        > 0;
    let dirty = !painted.once
        || painted.waiting
        || painted.white != white.is_some()
        || lost
        || library.is_changed()
        || palette.is_changed()
        || sky.is_changed()
        || pit.is_changed()
        || !changed_rooms.is_empty()
        || !changed_parts.is_empty();
    if !dirty {
        return;
    }
    *painted = Painted { once: true, waiting: false, white: white.is_some() };
    // A request only queues a bake, which `run_bakes` takes without being told; marked changed
    // here, the library would make this pass run again every frame.
    let library = library.bypass_change_detection();
    for (entity, part, drawn, drawn_as_sky) in &parts {
        let named =
            rooms.get(part.room).ok().and_then(|(surfaces, side)| palette.paint(surfaces, part.slot, side.copied()));
        if named.is_some_and(|named| named.name == SKYBOX) {
            if !drawn_as_sky {
                commands
                    .entity(entity)
                    .remove::<MeshMaterial3d<LitMaterial>>()
                    .insert((MeshMaterial3d(sky.material.clone()), NotShadowCaster));
            }
            continue;
        }
        // `None` while it bakes; then `Some(None)` if it is not there.
        let mut material = |name: &MaterialRef| match library.entries.get(name) {
            Some(entry) => Some(entry.as_ref().map(|entry| entry.material.clone())),
            None => {
                library.request_first(name);
                None
            }
        };
        let wanted = if named.is_some_and(|named| named.name == PIT) {
            Some(pit.material.clone())
        } else if let Some(white) = &white {
            Some(white.clone())
        } else {
            match named.map(&mut material) {
                Some(Some(Some(material))) => Some(material),
                Some(None) => None,
                Some(Some(None)) | None => material(&MaterialRef::named(default_material(part.slot))).map(|default| {
                    default.unwrap_or_else(|| match bake.existing_material() {
                        Some(material) => material.clone(),
                        None => bake.material(&mut standard),
                    })
                }),
            }
        };
        // What it shows until its material lands: what it had, else the bake's plain material,
        // rather than the default flashing up in between.
        painted.waiting |= wanted.is_none();
        let wanted = match (wanted, drawn) {
            (Some(wanted), _) => wanted,
            (None, Some(drawn)) if !drawn_as_sky => drawn.0.clone(),
            (None, _) => match bake.existing_material() {
                Some(material) => material.clone(),
                None => bake.material(&mut standard),
            },
        };
        if drawn_as_sky {
            commands
                .entity(entity)
                .remove::<(MeshMaterial3d<SkyMaterial>, NotShadowCaster)>()
                .insert(MeshMaterial3d(wanted));
        } else if drawn.is_none_or(|drawn| drawn.0 != wanted) {
            commands.entity(entity).insert(MeshMaterial3d(wanted));
        }
    }
}

/// `None` on a machine with no GPU, where the tests that need one pass over.
#[cfg(test)]
pub(crate) fn test_device() -> Option<texture_graph_gpu::DeviceCtx> {
    pollster::block_on(texture_graph_gpu::DeviceCtx::request_headless()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::material_ref::ParamSetting;
    use crate::common::varied::Source;

    fn varied(param: &str, source: &str) -> MaterialRef {
        MaterialRef::named("bright_angel_sandstone").with(param, ParamSetting::Expression(Source::new(source).unwrap()))
    }

    /// Each layer is the bake at its own level: the darkest first, and the middle one, whose level is
    /// the parameter's default, the plain bake.
    #[test]
    fn a_varying_parameter_bakes_a_layer_per_level() {
        let Some(device) = test_device() else { return };
        let (graph, file) = read_graph("bright_angel_sandstone", &PackAssets::default()).unwrap();
        let mapper = MaterialMapper::new(&device.device);
        let mut baker = Baker::new(device.clone());
        let started = std::time::Instant::now();
        let sheet = bake_sheet(&mut baker, &mapper, &graph, file, &varied("brightness", "y").bake_key()).unwrap();
        device.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        println!("six bakes took {:?}", started.elapsed());
        let layers = sheet.layers.unwrap();
        assert_eq!(layers[0].depth_or_array_layers(), 5);
        let mean = |pixels: &[u8]| pixels.iter().map(|p| *p as f64).sum::<f64>() / pixels.len() as f64;
        let baked = texture_graph_gpu::read_rgba8_layers(&device, &layers[0], (TILE_TEXELS, TILE_TEXELS, 5));
        let means: Vec<f64> = baked.pixels.chunks(baked.pixels.len() / 5).map(mean).collect();
        assert!(means.is_sorted_by(|a, b| a + 1.0 < *b), "{means:?}");
        let plain = texture_graph_gpu::read_rgba8(&device, &sheet.maps.color, (TILE_TEXELS, TILE_TEXELS));
        assert!((means[2] - mean(&plain.pixels)).abs() < 0.5, "{means:?}");
    }

    #[test]
    fn expressions_of_one_parameter_share_a_bake_until_the_last_is_dropped() {
        let (mut library, mut baked, mut standard) = (MaterialLibrary::default(), BakedTextures::default(), Assets::<LitMaterial>::default());
        let (a, b) = (varied("brightness", "y"), varied("brightness", "sin(x)"));
        assert_eq!(a.bake_key(), b.bake_key());
        assert_ne!(a.bake_key(), MaterialRef::named("bright_angel_sandstone").bake_key());
        let image = |n| AssetId::Uuid { uuid: bevy::asset::uuid::Uuid::from_u128(n) };
        let varying = vec![Varying { param: "brightness".into(), min: 0.5, max: 1.5, default: 1.0 }];
        let sheet = Sheet { maps: [1, 2, 3].map(image), varying, layers: Some([4, 5, 6].map(image)), file: PathBuf::new() };
        library.sheets.insert(a.bake_key(), Some(sheet));
        assert!(library.draw_from_sheet(a.clone(), &mut standard) && library.draw_from_sheet(b.clone(), &mut standard));
        let uniform = |name| standard.get(&library.get(name).unwrap().material).unwrap().extension.varied;
        assert_eq!(uniform(&a).shape, UVec4::new(1, 5, 0, 0));
        assert_ne!(uniform(&a), uniform(&b));
        let c = varied("brightness", "z");
        library.queue.extend([MaterialRef::named("not_baked"), c.clone()]);
        library.draw_queued(&mut standard);
        assert_eq!(library.queue, [MaterialRef::named("not_baked")], "one needing a bake holds back no other");
        library.drop_entry(&c, &mut baked, &mut standard);
        library.drop_entry(&a, &mut baked, &mut standard);
        assert_eq!(library.sheets.len(), 1);
        library.drop_entry(&b, &mut baked, &mut standard);
        assert!(library.sheets.is_empty() && standard.is_empty());
    }
    use std::path::Path;
    use texture_graph_core::{evaluate_material, Sample, FLAT_W};

    /// A material repeats across a wall, so its tile's opposite edges have to be the same color.
    /// Checked on the CPU, which agrees with the GPU bake to within a step of sRGB.
    /// Height rising toward the bottom of the image is, on a wall, height rising toward the floor
    /// (`v` runs down the world), so the slope faces up. texture-graph writes that as `n.y < 0`.
    /// Rebuilt the way Bevy's shader does, from this mesh's own tangents, the world normal has to
    /// point up; if it points down, every bump on every wall is lit from the wrong side, and
    /// `FLIP_NORMAL_MAP_Y` is wrong.
    #[test]
    fn texture_graph_normals_face_uphill_on_a_wall() {
        use crate::common::world_surface::{room_share, slot_meshes};
        use crate::tool::room::{Room, RoomSlot};
        let rooms = [Room::new(Vec3::ZERO, Vec3::new(4.0, 3.0, 4.0))];
        let (_, walls) =
            slot_meshes(&room_share(&rooms, 0), None).into_iter().find(|(slot, _)| *slot == RoomSlot::Walls).unwrap();
        let normals = walls.attribute(Mesh::ATTRIBUTE_NORMAL).unwrap().as_float3().unwrap();
        let Some(bevy::mesh::VertexAttributeValues::Float32x4(tangents)) = walls.attribute(Mesh::ATTRIBUTE_TANGENT)
        else {
            panic!("room walls have no tangents")
        };

        let slope = Vec3::new(0.0, -0.5, 1.0).normalize();
        let flip = if FLIP_NORMAL_MAP_Y { -1.0 } else { 1.0 };
        for (normal, tangent) in normals.iter().zip(tangents) {
            let n = Vec3::from(*normal);
            let t = Vec3::new(tangent[0], tangent[1], tangent[2]);
            let b = tangent[3] * n.cross(t);
            let world = t * slope.x + b * slope.y * flip + n * slope.z;
            assert!(world.y > 0.1, "a slope rising toward the floor faces {world} on the wall facing {n}");
        }
    }

    #[test]
    fn every_shipped_material_tiles() {
        let Ok(entries) = std::fs::read_dir(Path::new("assets/default").join(MATERIALS_DIR)) else {
            return;
        };
        let ctx = EvalCtx::default();
        let mut checked = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(FILE_EXTENSION) {
                continue;
            }
            let graph = super::super::load(&path).unwrap_or_else(|e| panic!("{e}")).graph;
            for step in 0..=16 {
                let t = step as f32 / 16.0;
                let at = |u, v| evaluate_material(&graph, Sample { u, v, w: FLAT_W }, &ctx).color;
                let close = |a: texture_graph_core::Color, b: texture_graph_core::Color| {
                    (a.l - b.l).abs() < 1e-3 && (a.chroma - b.chroma).abs() < 1e-3
                };
                assert!(close(at(0.0, t), at(1.0, t)), "{} has a seam across u at v = {t}", path.display());
                assert!(close(at(t, 0.0), at(t, 1.0)), "{} has a seam across v at u = {t}", path.display());
            }
            checked += 1;
        }
        assert!(checked > 0, "the default pack ships no materials to check");
    }

    /// Each shipped parameter changes its material away from its default, and its default bakes the
    /// same as binding nothing.
    #[test]
    fn every_shipped_parameter_changes_its_material() {
        use texture_graph_core::{ParamKind, ParamValue};
        let Ok(entries) = std::fs::read_dir(Path::new("assets/default").join(MATERIALS_DIR)) else {
            return;
        };
        let samples: Vec<(f32, f32)> = (0..64).map(|i| ((i % 8) as f32 / 8.0 + 0.03, (i / 8) as f32 / 8.0 + 0.07)).collect();
        let read = |graph: &Graph, ctx: &EvalCtx| -> Vec<(f32, f32, f32)> {
            samples
                .iter()
                .map(|&(u, v)| {
                    let m = evaluate_material(graph, Sample { u, v, w: FLAT_W }, ctx);
                    (m.color.l, m.color.chroma, m.roughness)
                })
                .collect()
        };
        let mut checked = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(FILE_EXTENSION) {
                continue;
            }
            let graph = super::super::load(&path).unwrap_or_else(|e| panic!("{e}")).graph;
            for (name, decl) in &graph.params {
                let defaulted = EvalCtx { params: [(name.clone(), decl.default)].into(), ..EvalCtx::default() };
                assert_eq!(read(&graph, &defaulted), read(&graph, &EvalCtx::default()), "{}: {name}", path.display());
                let other = match decl.kind {
                    ParamKind::Scalar { min, max } => {
                        let default = decl.default.as_scalar().unwrap();
                        ParamValue::Scalar(if (max - default).abs() > (default - min).abs() { max } else { min })
                    }
                    ParamKind::Color => ParamValue::Color(texture_graph_core::color::oklcha(0.6, 0.15, 30.0, 1.0)),
                };
                let moved = EvalCtx { params: [(name.clone(), other)].into(), ..EvalCtx::default() };
                let (before, after) = (read(&graph, &EvalCtx::default()), read(&graph, &moved));
                let differs = before.iter().zip(&after).any(|(a, b)| {
                    (a.0 - b.0).abs() > 0.01 || (a.1 - b.1).abs() > 0.005 || (a.2 - b.2).abs() > 0.01
                });
                assert!(differs, "{}: {name} at {other:?} draws as its default", path.display());
                checked += 1;
            }
        }
        assert!(checked > 0, "no shipped material declares a parameter");
    }

    /// texture-graph's GPU baker panics on a ramp of more than 16 stops, which the CPU evaluator
    /// above takes without complaint.
    #[test]
    fn every_shipped_ramp_fits_the_baker() {
        let Ok(entries) = std::fs::read_dir(Path::new("assets/default").join(MATERIALS_DIR)) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(FILE_EXTENSION) {
                continue;
            }
            let graph = super::super::load(&path).unwrap_or_else(|e| panic!("{e}")).graph;
            for layer in &graph.layers {
                if let texture_graph_core::LayerKind::ColorRamp(ramp) = &layer.kind {
                    assert!(
                        ramp.stops.len() <= 16,
                        "{}: {:?} has {} stops",
                        path.display(),
                        layer.name,
                        ramp.stops.len()
                    );
                }
            }
        }
    }
}
