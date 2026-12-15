//! Pictures of props: a studio on a render layer of its own, a camera framed
//! so the prop just fits, and a cache on disk so a prop is photographed once
//! per edit rather than once per run.
//!
//! A prop is looked for here whenever [`PropCache`] bakes it. The picture of
//! `assets/{pack}/props/{name}.gpp` is `cache/thumbnails/{pack}/props/{name}.png`
//! ([`cache_path`]); if it was taken since the file last changed it is read
//! back, and otherwise the prop sits for a new one, which is written there. So
//! saving a prop retakes its picture. A model with no file in a pack — one the
//! server sent — is photographed and kept in memory only.
//! Disk work runs on the IO pool, off the frame.
//!
//! Sittings are one at a time: every studio is on the same layer, so two up at
//! once would photograph each other's props.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::RenderTarget;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::tasks::futures::check_ready;
use bevy::tasks::{IoTaskPool, Task};

use crate::common::render_layers;
use crate::common::air_lit::LitMaterial;
use crate::material::library::MaterialLibrary;
use crate::prop::baked::{BakedProp, PropCache, SurfaceMaterials};

/// Square, in pixels.
pub const SIZE: u32 = 256;

/// Under [`write_dir::cache`](crate::common::write_dir::cache).
pub const CACHE_KIND: &str = "thumbnails";

/// Narrow, so a prop is not distorted by being close, and not orthographic,
/// so it still has depth.
pub(crate) const FOV: f32 = 25.0 * std::f32::consts::PI / 180.0;

/// Of the half-width, in from each edge.
pub(crate) const PADDING: f32 = 0.06;

/// The camera's offset from the prop, before framing decides how far. A
/// weapon points down `-Z`, so this is its right side, barrel to the right,
/// turned a little toward the muzzle and seen from a little above.
pub(crate) const SEEN_FROM: Vec3 = Vec3::new(1.0, 0.45, -0.45);

/// Toward each light, in the camera's frame: `+X` right, `+Y` up, `+Z` back
/// toward the camera.
pub(crate) const KEY_FROM: Vec3 = Vec3::new(-0.7, 0.8, 0.9);
pub(crate) const FILL_FROM: Vec3 = Vec3::new(0.9, -0.1, 0.6);
pub(crate) const BACK_FROM: Vec3 = Vec3::new(0.3, 0.7, -1.0);

pub(crate) const KEY_LUX: f32 = 7_000.0;
pub(crate) const FILL_LUX: f32 = 2_000.0;
pub(crate) const BACK_LUX: f32 = 6_000.0;
pub(crate) const AMBIENT: f32 = 150.0;

/// Frames between standing the studio up and taking the picture: meshes and
/// the target have to reach the render world first.
pub(crate) const SETTLE_FRAMES: u32 = 3;

/// How long a picture waits for its textures to be laid on ([`crate::material`] bakes them off the
/// main thread) before it is taken anyway, in case a bake never lands.
const TEXTURE_WAIT_FRAMES: u32 = 600;

/// Pipelines compile in the background, so the first pictures of a new
/// material can come back empty: an empty one is retaken this many frames
/// later, up to [`ATTEMPTS`] times — about ten seconds at 60 Hz.
pub(crate) const RETRY_FRAMES: u32 = 15;
pub(crate) const ATTEMPTS: u32 = 40;

/// Frames to wait for a picture before taking it again. A capture can be
/// dropped outright, e.g. while the window is minimized.
pub(crate) const CAPTURE_TIMEOUT: u32 = 120;

/// The studio's three lights for a camera at `rotation`.
pub(crate) fn lights(rotation: Quat) -> [(DirectionalLight, Transform); 3] {
    [(KEY_FROM, KEY_LUX), (FILL_FROM, FILL_LUX), (BACK_FROM, BACK_LUX)].map(|(from, lux)| {
        (
            DirectionalLight { illuminance: lux, shadow_maps_enabled: false, ..default() },
            Transform::default().looking_to(-(rotation * from), Vec3::Y),
        )
    })
}

/// Every vertex of the prop, in its own space.
pub(crate) fn points_of<'a>(baked: &'a BakedProp, meshes: &'a Assets<Mesh>) -> impl Iterator<Item = Vec3> + 'a {
    baked
        .parts
        .iter()
        .filter_map(|part| meshes.get(&part.mesh))
        .filter_map(|mesh| mesh.attribute(Mesh::ATTRIBUTE_POSITION)?.as_float3())
        .flatten()
        .map(|&p| Vec3::from(p))
}

/// Every pixel one color: what a capture taken before its pipelines were ready comes back as.
pub(crate) fn is_blank(picture: &image::RgbaImage) -> bool {
    let first = picture.pixels().next().copied();
    picture.pixels().all(|pixel| Some(*pixel) == first)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Framing {
    pub translation: Vec3,
    /// Half the distance to the nearest point, so nothing is clipped.
    pub near: f32,
}

/// The closest a camera at `rotation` can stand with every point `padding` of
/// the half-width inside a square frame.
///
/// Exact rather than a bounding sphere: for a fixed direction, keeping a point
/// in frame is a pair of linear bounds on the camera's position.
pub fn frame(points: impl IntoIterator<Item = Vec3>, rotation: Quat, fov: f32, padding: f32) -> Option<Framing> {
    frame_wide(points, rotation, fov, 1.0, padding)
}

/// [`frame`] for a frame `aspect` times as wide as it is tall, `fov` being the vertical field.
pub fn frame_wide(points: impl IntoIterator<Item = Vec3>, rotation: Quat, fov: f32, aspect: f32, padding: f32) -> Option<Framing> {
    let slope = Vec2::new(aspect, 1.0) * (fov / 2.0).tan() * (1.0 - padding);
    let to_view = rotation.inverse();

    // In view space, with the camera at (c, d), a point (p, z) is in frame
    // when |p - c| <= slope * (d - z) on each axis: c >= p + slope*z - slope*d
    // and c <= p - slope*z + slope*d.
    let mut above = Vec2::NEG_INFINITY;
    let mut below = Vec2::INFINITY;
    let mut nearest = f32::NEG_INFINITY;
    for point in points {
        let v = to_view * point;
        above = above.max(v.xy() + slope * v.z);
        below = below.min(v.xy() - slope * v.z);
        nearest = nearest.max(v.z);
    }
    if !nearest.is_finite() {
        return None;
    }

    let center = (above + below) / 2.0;
    let fitted = ((above - below) / (2.0 * slope)).max_element();
    // A point dead center is in frame at any distance, including zero.
    let clearance = ((above - below).max_element() * 0.05).max(1e-3);
    let distance = fitted.max(nearest + clearance);

    Some(Framing {
        translation: rotation * center.extend(distance),
        near: (distance - nearest) / 2.0,
    })
}

/// The prop's pictures, by name. Handles are kept across a re-take, so
/// whatever is drawing one shows the new picture without asking again.
#[derive(Resource, Default)]
pub struct Thumbnails {
    props: HashMap<String, Handle<Image>>,
    /// The [`BakedProp::bake`](crate::prop::baked::BakedProp::bake) each
    /// name was last looked at for.
    looked_at: HashMap<String, u64>,
    /// Cached pictures being read off the frame, with the bake they are for.
    reading: Vec<(Request, u64, Task<Option<Image>>)>,
    /// Pictures asked for without a bake; `false` once the disk had none fresh.
    unbaked: HashMap<String, bool>,
    unbaked_reading: Vec<(String, Task<Option<Image>>)>,
    queue: VecDeque<Request>,
    sitting: Option<Sitting>,
}

impl Thumbnails {
    /// Every directional light in the world lights a studio while it is up.
    pub fn is_sitting(&self) -> bool {
        self.sitting.is_some()
    }

    pub fn prop(&self, name: &str) -> Option<&Handle<Image>> {
        self.props.get(name)
    }

    /// Only grows, since a handle is kept across a retake.
    pub fn len(&self) -> usize {
        self.props.len()
    }

    /// Reads the cached picture of `source` without baking it. `false` once the
    /// disk is known to have none fresh, when only a bake will get one.
    pub fn look_on_disk(&mut self, name: &str, source: PathBuf) -> bool {
        if self.props.contains_key(name) {
            return true;
        }
        if let Some(found) = self.unbaked.get(name) {
            return *found;
        }
        let Some(picture) = cache_path(&source) else {
            self.unbaked.insert(name.to_owned(), false);
            return false;
        };
        self.unbaked.insert(name.to_owned(), true);
        let entry = CacheEntry { picture, source };
        let task = IoTaskPool::get().spawn(async move { disk::read(&entry) });
        self.unbaked_reading.push((name.to_owned(), task));
        true
    }

    fn keep(&mut self, name: &str, image: Image, images: &mut Assets<Image>) {
        match self.props.get(name) {
            Some(handle) => {
                let _ = images.insert(handle.id(), image);
            }
            None => {
                self.props.insert(name.to_owned(), images.add(image));
            }
        }
    }

    fn sit_for(&mut self, request: Request) {
        // A save while the old picture is still queued supersedes it.
        self.queue.retain(|queued| queued.name != request.name);
        self.queue.push_back(request);
    }
}

#[derive(Clone)]
struct Request {
    name: String,
    /// `None` for a model with no file to date the picture against.
    save_to: Option<CacheEntry>,
}

#[derive(Clone)]
struct CacheEntry {
    picture: PathBuf,
    /// The prop's file, which the picture must be no older than.
    source: PathBuf,
}

struct Sitting {
    request: Request,
    studio: Entity,
    target: Handle<Image>,
    frames: u32,
    shoot_at: u32,
    /// The screenshot in flight, so a late answer to an abandoned one is not
    /// taken for this.
    shot: Option<Entity>,
    attempts: u32,
}

#[derive(Component)]
struct ThumbnailStudio;

/// Added beside [`WorldPropPlugin`](crate::game::world_prop::WorldPropPlugin)
/// rather than inside a plugin the tests build, because it renders.
pub struct ThumbnailPlugin;

impl Plugin for ThumbnailPlugin {
    fn build(&self, app: &mut App) {
        // Ungated: a prop baked mid-round is as much in need of a picture.
        app.init_resource::<Thumbnails>()
            .add_systems(
                Update,
                (
                    look_at_new_bakes,
                    finish_reading.run_if(|t: Res<Thumbnails>| !t.reading.is_empty() || !t.unbaked_reading.is_empty()),
                    photograph.run_if(|t: Res<Thumbnails>| t.sitting.is_some() || !t.queue.is_empty()),
                )
                    .chain(),
            );
    }
}

/// Where the picture of the pack file `source` is kept; `None` for a file under no pack.
pub fn cache_path(source: &Path) -> Option<PathBuf> {
    crate::common::cache_path::mirrored_file(CACHE_KIND, source, "png")
}

/// The cache is native-only: a browser tab has nowhere to keep it, so there
/// every picture is taken fresh.
#[cfg(not(target_arch = "wasm32"))]
mod disk {
    use super::*;
    use bevy::image::{CompressedImageFormats, ImageSampler, ImageType};

    /// Taken after the file's last change. A tie is retaken: on a filesystem with one-second
    /// times, a save in the same second as the picture would otherwise keep it.
    pub fn read(entry: &CacheEntry) -> Option<Image> {
        let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if modified(&entry.picture)? <= modified(&entry.source)? {
            return None;
        }
        let bytes = std::fs::read(&entry.picture).ok()?;
        match Image::from_buffer(
            &bytes,
            ImageType::Extension("png"),
            CompressedImageFormats::NONE,
            true,
            ImageSampler::Default,
            RenderAssetUsages::default(),
        ) {
            Ok(image) => Some(image),
            // Half-written by a run that was killed: take it again.
            Err(e) => {
                warn!("Retaking thumbnail {}: {e}", entry.picture.display());
                None
            }
        }
    }

    /// A picture half-written by a run that was killed fails to decode on reading, and is retaken.
    pub fn write(entry: &CacheEntry, save: impl FnOnce(&Path) -> Result<(), String>) {
        let saved = entry
            .picture
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(|e| e.to_string())
            .and_then(|()| save(&entry.picture));
        match saved {
            Ok(()) => debug!("Thumbnail saved to {}", entry.picture.display()),
            Err(e) => warn!("Could not save thumbnail {}: {e}", entry.picture.display()),
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod disk {
    use super::*;

    pub fn read(_: &CacheEntry) -> Option<Image> {
        None
    }

    pub fn write(_: &CacheEntry, _: impl FnOnce(&Path) -> Result<(), String>) {}
}

fn look_at_new_bakes(cache: Res<PropCache>, mut thumbnails: ResMut<Thumbnails>, mut seen: Local<u64>) {
    if cache.bakes() == *seen {
        return;
    }
    *seen = cache.bakes();

    for (name, baked) in cache.iter() {
        if thumbnails.looked_at.get(name) == Some(&baked.bake) {
            continue;
        }
        thumbnails.looked_at.insert(name.to_owned(), baked.bake);

        let save_to = baked.file.as_ref().and_then(|source| Some(CacheEntry { picture: cache_path(source)?, source: source.clone() }));
        let request = Request { name: name.to_owned(), save_to };
        match &request.save_to {
            Some(entry) => {
                let entry = entry.clone();
                let task = IoTaskPool::get().spawn(async move { disk::read(&entry) });
                thumbnails.reading.push((request, baked.bake, task));
            }
            None => thumbnails.sit_for(request),
        }
    }
}

fn finish_reading(mut thumbnails: ResMut<Thumbnails>, mut images: ResMut<Assets<Image>>) {
    let mut reading = std::mem::take(&mut thumbnails.reading);
    reading.retain_mut(|(request, bake, task)| {
        let Some(read) = check_ready(task) else { return true };
        // Re-baked while it was being read: that bake has its own read.
        if thumbnails.looked_at.get(&request.name) == Some(bake) {
            match read {
                Some(image) => thumbnails.keep(&request.name, image, &mut images),
                None => thumbnails.sit_for(request.clone()),
            }
        }
        false
    });
    thumbnails.reading.append(&mut reading);

    let mut reading = std::mem::take(&mut thumbnails.unbaked_reading);
    reading.retain_mut(|(name, task)| {
        let Some(read) = check_ready(task) else { return true };
        match read {
            // A bake that landed meanwhile has a picture of its own.
            Some(image) if !thumbnails.props.contains_key(name) => thumbnails.keep(name, image, &mut images),
            Some(_) => {}
            None => {
                thumbnails.unbaked.insert(name.clone(), false);
            }
        }
        false
    });
    thumbnails.unbaked_reading.append(&mut reading);
}

/// A part whose surface names a texture that is still baking, so a picture now would show it bare.
/// One the library looked for and could not bake will never be laid on.
pub(crate) fn waiting_on_a_texture(baked: &BakedProp, surfaces: &SurfaceMaterials, lit: &Assets<LitMaterial>, library: &MaterialLibrary) -> bool {
    baked.parts.iter().any(|part| {
        let Some(texture) = surfaces.surface_of(part.material.id()).and_then(|surface| surface.texture) else { return false };
        let key = texture.material();
        let bakes = !library.has_looked_for(&key) || library.get(&key).is_some();
        bakes && lit.get(&part.material).is_some_and(|material| material.extension.triplanar.x == 0.0)
    })
}

fn photograph(
    mut commands: Commands,
    mut thumbnails: ResMut<Thumbnails>,
    cache: Res<PropCache>,
    meshes: Res<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    // Optional: tests build no materials.
    textures: Option<(Res<SurfaceMaterials>, Res<Assets<LitMaterial>>, Res<MaterialLibrary>)>,
) {
    if let Some(sitting) = &mut thumbnails.sitting {
        sitting.frames += 1;
        let waiting = sitting.frames < TEXTURE_WAIT_FRAMES
            && textures.as_ref().zip(cache.get(&sitting.request.name)).is_some_and(|((surfaces, lit, library), baked)| waiting_on_a_texture(baked, surfaces, lit, library));
        if waiting && sitting.frames == sitting.shoot_at {
            sitting.shoot_at += 1;
        } else if sitting.frames == sitting.shoot_at {
            let shot = commands.spawn(Screenshot::image(sitting.target.clone())).observe(develop).id();
            sitting.shot = Some(shot);
        } else if sitting.shot.is_some() && sitting.frames > sitting.shoot_at + CAPTURE_TIMEOUT {
            sitting.shot = None;
            if !retake(sitting) {
                let sitting = thumbnails.sitting.take().unwrap();
                warn!("Gave up on a thumbnail of {}: no picture came back", sitting.request.name);
                give_up(&mut commands, &mut thumbnails, &mut images, sitting);
            }
        }
        return;
    }

    while let Some(request) = thumbnails.queue.pop_front() {
        // Replaced by a failure since it was queued.
        let Some(baked) = cache.get(&request.name) else { continue };

        let rotation = Transform::default().looking_to(-SEEN_FROM, Vec3::Y).rotation;
        let Some(framing) = frame(points_of(baked, &meshes), rotation, FOV, PADDING) else {
            warn!("No thumbnail for prop {}: it has no geometry", request.name);
            continue;
        };

        let target = images.add(Image::new_target_texture(
            SIZE,
            SIZE,
            TextureFormat::Rgba8UnormSrgb,
            None,
        ));
        let layer = RenderLayers::layer(render_layers::THUMBNAIL);
        let studio = commands
            .spawn((
                ThumbnailStudio,
                Transform::IDENTITY,
                Visibility::Inherited,
                // On the root too, which is what tells the prop editor's
                // hiding rule that no viewport draws it.
                layer.clone(),
                Name::new(format!("Thumbnail studio: {}", request.name)),
            ))
            .with_children(|studio| {
                studio.spawn((
                    Camera3d::default(),
                    Camera {
                        order: -1,
                        clear_color: ClearColorConfig::Custom(Color::NONE),
                        ..default()
                    },
                    RenderTarget::Image(target.clone().into()),
                    Projection::Perspective(PerspectiveProjection {
                        fov: FOV,
                        near: framing.near,
                        ..default()
                    }),
                    AmbientLight { brightness: AMBIENT, ..default() },
                    Transform::from_translation(framing.translation).with_rotation(rotation),
                    layer.clone(),
                ));
                for light in lights(rotation) {
                    studio.spawn((light, layer.clone()));
                }
                for part in &baked.parts {
                    studio.spawn((Mesh3d(part.mesh.clone()), MeshMaterial3d(part.material.clone()), layer.clone()));
                }
            })
            .id();

        thumbnails.sitting = Some(Sitting {
            request,
            studio,
            target,
            frames: 0,
            shoot_at: SETTLE_FRAMES,
            shot: None,
            attempts: 0,
        });
        return;
    }
}

/// Schedules another picture; `false` once out of attempts.
fn retake(sitting: &mut Sitting) -> bool {
    sitting.attempts += 1;
    sitting.shoot_at = sitting.frames + RETRY_FRAMES;
    sitting.attempts < ATTEMPTS
}

fn develop(
    captured: On<ScreenshotCaptured>,
    mut commands: Commands,
    mut thumbnails: ResMut<Thumbnails>,
    mut images: ResMut<Assets<Image>>,
) {
    let Some(sitting) = &mut thumbnails.sitting else { return };
    if sitting.shot != Some(captured.entity) {
        return;
    }
    sitting.shot = None;

    let picture = match captured.image.clone().try_into_dynamic() {
        Ok(picture) => picture.to_rgba8(),
        Err(e) => {
            let sitting = thumbnails.sitting.take().unwrap();
            error!("Thumbnail of {} came back unreadable: {e}", sitting.request.name);
            give_up(&mut commands, &mut thumbnails, &mut images, sitting);
            return;
        }
    };

    if is_blank(&picture) {
        if !retake(sitting) {
            let sitting = thumbnails.sitting.take().unwrap();
            warn!("Gave up on a thumbnail of {}: every picture was empty", sitting.request.name);
            give_up(&mut commands, &mut thumbnails, &mut images, sitting);
        }
        return;
    }

    let sitting = thumbnails.sitting.take().unwrap();
    let image = Image::from_dynamic(picture.clone().into(), true, RenderAssetUsages::default());
    thumbnails.keep(&sitting.request.name, image, &mut images);
    if let Some(entry) = sitting.request.save_to.clone() {
        IoTaskPool::get()
            .spawn(async move { disk::write(&entry, |path| picture.save(path).map_err(|e| e.to_string())) })
            .detach();
    }
    finish(&mut commands, &mut images, sitting);
}

/// Forgets the bake too, so the next bake of anything tries this one again
/// rather than it going without a picture for the rest of the process.
fn give_up(commands: &mut Commands, thumbnails: &mut Thumbnails, images: &mut Assets<Image>, sitting: Sitting) {
    thumbnails.looked_at.remove(&sitting.request.name);
    finish(commands, images, sitting);
}

fn finish(commands: &mut Commands, images: &mut Assets<Image>, sitting: Sitting) {
    commands.entity(sitting.studio).despawn();
    images.remove(&sitting.target);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where each point lands in a square frame, as fractions of the
    /// half-width, and how far in front of the camera it is.
    fn projected(points: &[Vec3], rotation: Quat, framing: Framing) -> Vec<(Vec2, f32)> {
        let slope = (FOV / 2.0).tan();
        points
            .iter()
            .map(|&p| {
                let v = rotation.inverse() * (p - framing.translation);
                (v.xy() / (-v.z * slope), -v.z)
            })
            .collect()
    }

    fn rifle() -> Vec<Vec3> {
        // A long thin box along -Z with a stock hanging below, off center.
        let mut points = Vec::new();
        for x in [-0.02, 0.03] {
            for y in [-0.05, 0.04] {
                for z in [-0.9, 0.25] {
                    points.push(Vec3::new(x, y, z));
                }
            }
        }
        points.push(Vec3::new(0.0, -0.22, 0.2));
        points
    }

    /// Breaks if any part of a prop is cut off by the frame or the near plane.
    #[test]
    fn everything_is_in_frame_and_in_front_of_the_camera() {
        let points = rifle();
        for from in [SEEN_FROM, Vec3::X, Vec3::new(-0.3, 0.9, 0.2), Vec3::new(0.1, -0.4, 1.0)] {
            let rotation = Transform::default().looking_to(-from, Vec3::Y).rotation;
            let framing = frame(points.iter().copied(), rotation, FOV, PADDING).unwrap();
            for (at, depth) in projected(&points, rotation, framing) {
                assert!(depth > framing.near, "a point at depth {depth} is behind the near plane");
                assert!(
                    at.abs().max_element() <= 1.0 - PADDING + 1e-4,
                    "a point lands at {at} from {from}, outside the padding",
                );
            }
        }
    }

    /// Breaks if the framing leaves more than the padding on every side —
    /// a prop drawn small in its own picture.
    #[test]
    fn the_prop_fills_the_frame() {
        let points = rifle();
        let rotation = Transform::default().looking_to(-SEEN_FROM, Vec3::Y).rotation;
        let framing = frame(points.iter().copied(), rotation, FOV, PADDING).unwrap();
        let at = projected(&points, rotation, framing);

        let reach = |axis: fn(Vec2) -> f32| {
            let (lo, hi) = at.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), (p, _)| {
                (lo.min(axis(*p)), hi.max(axis(*p)))
            });
            (lo, hi)
        };
        let (left, right) = reach(|p| p.x);
        let (bottom, top) = reach(|p| p.y);
        let edge = 1.0 - PADDING;
        // Both ends of the long axis.
        let tight = (left + edge).abs() < 1e-3 && (right - edge).abs() < 1e-3
            || (bottom + edge).abs() < 1e-3 && (top - edge).abs() < 1e-3;
        assert!(tight, "nothing touches the padding: x {left}..{right}, y {bottom}..{top}");
    }

    #[test]
    fn nothing_to_frame_is_no_framing() {
        assert_eq!(frame([], Quat::IDENTITY, FOV, PADDING), None);
    }

    /// A single point is in frame at any distance, so only the near plane
    /// stops the camera standing on it.
    #[test]
    fn a_point_is_not_inside_the_camera() {
        let framing = frame([Vec3::new(1.0, 2.0, 3.0)], Quat::IDENTITY, FOV, PADDING).unwrap();
        let depth = (Vec3::new(1.0, 2.0, 3.0) - framing.translation).length();
        assert!(depth > framing.near && framing.near > 0.0);
    }

    #[test]
    fn the_cache_is_one_file_per_prop_under_its_pack() {
        assert_eq!(
            cache_path(Path::new("assets/default/props/rocket_launcher.gpp")),
            Some(PathBuf::from("cache/thumbnails/default/props/rocket_launcher.png")),
        );
    }
}
