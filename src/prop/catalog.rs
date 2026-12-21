//! `render_prop`: a prop's catalog picture, drawn with no window. The thumbnail's three-quarter view
//! fills the width of the top, and under it are six orthographic elevations, three to a row, named
//! as the prop editor's viewports are:
//!
//! ```text
//! Front  Top     Right
//! Back   Bottom  Left
//! ```
//!
//! The elevations share one scale, so a length measures the same in each.

use std::path::{Path, PathBuf};
use std::time::Duration;
use bevy::platform::time::Instant;

use bevy::app::{PluginsState, TerminalCtrlCHandlerPlugin};
use bevy::audio::AudioPlugin;
use bevy::camera::{RenderTarget, ScalingMode};
use bevy::ecs::system::SystemState;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use bevy::render::pipelined_rendering::PipelinedRenderingPlugin;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::render::RenderPlugin;
use bevy::window::ExitCondition;
use bevy::winit::WinitPlugin;
use clap::Parser;
use image::{Rgba, RgbaImage};

use crate::common::air_lit::{self, LitMaterial};
use crate::common::assets::{self, default_packs, ASSET_ROOT};
use crate::common::cache_path::{in_pack, NO_PACK};
use crate::common::file_problem::ERROR_PACK;
use crate::common::skeleton::clip::Clip;
use crate::common::write_dir;
use crate::editor::multicam::{side_rotation, CameraAxis, SideFrame};
use crate::material::library::MaterialLibrary;
use crate::material::PropTexturesOnlyPlugin;
use crate::prop::baked::{PropCache, SurfaceMaterials};
use crate::prop::document::{self, prop_path, PROPS_DIR, PROP_EXTENSION};
use crate::prop::thumbnail::{
    frame_wide, is_blank, lights, points_of, waiting_on_a_texture, AMBIENT, ATTEMPTS, CAPTURE_TIMEOUT, FOV, PADDING, SEEN_FROM,
    SETTLE_FRAMES,
};

/// Under [`write_dir::cache`].
const CACHE_KIND: &str = "catalog";

/// Pixels on a side of one elevation.
const CELL: u32 = 512;
const HERO: UVec2 = UVec2::new(3 * CELL, 2 * CELL);
const SHEET: UVec2 = UVec2::new(3 * CELL, HERO.y + 2 * CELL);

/// Each view is drawn this many times larger each way and averaged down.
const SUPERSAMPLE: u32 = 2;

/// Row by row, each with whether it looks the other way along its axis.
const ELEVATIONS: [(CameraAxis, bool); 6] = [
    (CameraAxis::X, false),
    (CameraAxis::Y, false),
    (CameraAxis::Z, false),
    (CameraAxis::X, true),
    (CameraAxis::Y, true),
    (CameraAxis::Z, true),
];

/// A texture not baked by then is left off, with a warning.
const TEXTURE_WAIT: Duration = Duration::from_secs(120);

#[derive(Parser, Debug)]
#[command(name = "render_prop", about = "Draws a prop's three-quarter view and its six elevations to a transparent PNG.")]
struct Args {
    /// A prop's name, looked for in the user pack first and the default pack last; `pack:name`; or
    /// a path to a .gpp file.
    #[arg(required_unless_present = "all")]
    prop: Option<String>,

    /// Where to write the PNG. By default cache/catalog/{pack}/{prop}.png.
    output: Option<PathBuf>,

    /// Draw every prop in every pack to its default path.
    #[arg(short, long, conflicts_with_all = ["prop", "output"])]
    all: bool,
}

struct Job {
    file: PathBuf,
    output: PathBuf,
}

/// `render_prop`'s `main`.
pub fn run() {
    let args = Args::parse();
    let jobs = jobs(args).unwrap_or_else(|problem| {
        eprintln!("{problem}");
        std::process::exit(1);
    });
    let mut app = studio();
    let mut failed = 0;
    for job in &jobs {
        match draw(&mut app, &job.file).and_then(|sheet| write(&sheet, &job.output)) {
            Ok(()) => println!("{}", job.output.display()),
            Err(problem) => {
                eprintln!("{}: {problem}", job.file.display());
                failed += 1;
            }
        }
    }
    if failed > 0 {
        eprintln!("{failed} of {} props not drawn", jobs.len());
        std::process::exit(1);
    }
}

fn jobs(args: Args) -> Result<Vec<Job>, String> {
    // Before `start_beside_the_packs`, which may move out of the folder these are relative to.
    let here = |path: &Path| std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()));
    let asked = args.prop.as_deref().map(Asked::read);
    let asked = match asked {
        Some(Asked::File(path)) => Some(Asked::File(here(&path)?)),
        other => other,
    };
    let output = args.output.as_deref().map(here).transpose()?;

    assets::start_beside_the_packs();
    if let Some(root) = write_dir::chosen(None) {
        write_dir::set(root);
    }
    let packs = default_packs();
    let Some(asked) = asked else {
        let files = every_prop(&packs);
        if files.is_empty() {
            return Err(format!("No pack under {ASSET_ROOT}/ has a prop"));
        }
        return Ok(files.into_iter().map(|file| Job { output: default_output(&file), file }).collect());
    };
    let file = asked.find(&packs)?;
    Ok(vec![Job { output: output.unwrap_or_else(|| default_output(&file)), file }])
}

#[derive(Debug, PartialEq)]
enum Asked {
    File(PathBuf),
    InPack { pack: String, name: String },
    Named(String),
}

impl Asked {
    fn read(text: &str) -> Asked {
        let path = Path::new(text);
        if text.contains(std::path::is_separator) || path.extension().is_some_and(|extension| extension == PROP_EXTENSION) {
            return Asked::File(path.to_path_buf());
        }
        match text.split_once(':') {
            Some((pack, name)) => Asked::InPack { pack: pack.to_owned(), name: name.to_owned() },
            None => Asked::Named(text.to_owned()),
        }
    }

    /// `packs` is lowest priority first.
    fn find(self, packs: &[PathBuf]) -> Result<PathBuf, String> {
        match self {
            Asked::File(path) => Some(path.clone()).filter(|path| path.is_file()).ok_or_else(|| format!("No file {}", path.display())),
            // Not looked for among `packs`, which leaves out kept packs.
            Asked::InPack { pack, name } => {
                let file = prop_path(&Path::new(ASSET_ROOT).join(&pack), &name);
                Some(file.clone()).filter(|file| file.is_file()).ok_or_else(|| format!("The pack {pack} has no prop {name}: no file {}", file.display()))
            }
            Asked::Named(name) => packs
                .iter()
                .rev()
                .map(|pack| prop_path(pack, &name))
                .find(|file| file.is_file())
                .ok_or_else(|| format!("No pack has a prop {name}")),
        }
    }
}

/// Every pack's but [`ERROR_PACK`]'s, which are broken on purpose.
fn every_prop(packs: &[PathBuf]) -> Vec<PathBuf> {
    let source = assets::Assets::default();
    packs
        .iter()
        .filter(|pack| pack.file_name().is_none_or(|name| name != ERROR_PACK))
        .flat_map(|pack| source.stems(pack, PROPS_DIR, PROP_EXTENSION).into_iter().map(|name| prop_path(pack, &name)))
        .collect()
}

fn default_output(file: &Path) -> PathBuf {
    let in_a_pack = in_pack(file).or_else(|| in_pack(&file.canonicalize().ok()?));
    let pack = in_a_pack.map_or_else(|| NO_PACK.to_owned(), |(pack, _)| pack);
    let name = file.file_stem().unwrap_or_default().to_string_lossy();
    // Not `with_extension`, which would cut a name with a dot in it.
    write_dir::cache().join(CACHE_KIND).join(pack).join(format!("{name}.png"))
}

fn write(sheet: &RgbaImage, output: &Path) -> Result<(), String> {
    let named = |e: &dyn std::fmt::Display| format!("could not write {}: {e}", output.display());
    if let Some(folder) = output.parent() {
        std::fs::create_dir_all(folder).map_err(|e| named(&e))?;
    }
    sheet.save_with_format(output, image::ImageFormat::Png).map_err(|e| named(&e))
}

/// The last picture to come back.
#[derive(Resource, Default)]
struct Developed(Option<Image>);

/// An app with a renderer and no window, stepped by [`draw`].
fn studio() -> App {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() })
            .set(LogPlugin { level: bevy::log::Level::WARN, ..default() })
            // A pipeline still compiling would leave its parts out of the picture.
            .set(RenderPlugin { synchronous_pipeline_compilation: true, ..default() })
            .disable::<WinitPlugin>()
            .disable::<PipelinedRenderingPlugin>()
            .disable::<AudioPlugin>()
            // It answers Ctrl+C with an `AppExit`, which nothing here reads.
            .disable::<TerminalCtrlCHandlerPlugin>(),
    );
    air_lit::ensure(&mut app);
    app.add_plugins(PropTexturesOnlyPlugin)
        .init_asset::<Clip>()
        .init_resource::<assets::Assets>()
        .init_resource::<PropCache>()
        .init_resource::<SurfaceMaterials>()
        .init_resource::<Developed>()
        .add_systems(PostUpdate, super::detail::prepare_images);
    // The render device is made off the main thread.
    while app.plugins_state() == PluginsState::Adding {
        bevy::tasks::tick_global_task_pools_on_main_thread();
        std::thread::sleep(Duration::from_millis(1));
    }
    app.finish();
    app.cleanup();
    app
}

struct Shot {
    /// Where its top left corner goes on the sheet.
    at: UVec2,
    size: UVec2,
    camera: Transform,
    projection: Projection,
}

/// `None` for a prop with nothing to draw.
fn plan(points: &[Vec3]) -> Option<Vec<Shot>> {
    let rotation = Transform::default().looking_to(-SEEN_FROM, Vec3::Y).rotation;
    let aspect = HERO.x as f32 / HERO.y as f32;
    let framing = frame_wide(points.iter().copied(), rotation, FOV, aspect, PADDING)?;
    let mut shots = vec![Shot {
        at: UVec2::ZERO,
        size: HERO,
        camera: Transform::from_translation(framing.translation).with_rotation(rotation),
        projection: PerspectiveProjection { fov: FOV, near: framing.near, ..default() }.into(),
    }];

    let min = points.iter().copied().reduce(Vec3::min)?;
    let max = points.iter().copied().reduce(Vec3::max)?;
    let (center, longest) = ((min + max) / 2.0, (max - min).max_element().max(1e-3));
    let side = longest / (1.0 - PADDING);
    for (index, (axis, flipped)) in ELEVATIONS.into_iter().enumerate() {
        let rotation = side_rotation(axis, flipped, SideFrame::Prop)?;
        shots.push(Shot {
            at: UVec2::new(index as u32 % 3, index as u32 / 3) * CELL + UVec2::new(0, HERO.y),
            size: UVec2::splat(CELL),
            camera: Transform::from_translation(center + rotation * Vec3::Z * longest).with_rotation(rotation),
            projection: OrthographicProjection {
                near: 0.0,
                far: 2.0 * longest,
                scaling_mode: ScalingMode::Fixed { width: side, height: side },
                ..OrthographicProjection::default_3d()
            }
            .into(),
        });
    }
    Some(shots)
}

fn draw(app: &mut App, file: &Path) -> Result<RgbaImage, String> {
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let doc = document::parse(&text).map_err(|e| e.to_string())?;
    let key = file.to_string_lossy().into_owned();

    let world = app.world_mut();
    let mut baking: SystemState<(
        ResMut<PropCache>,
        ResMut<Assets<Mesh>>,
        ResMut<Assets<LitMaterial>>,
        ResMut<SurfaceMaterials>,
        ResMut<Assets<Clip>>,
    )> = SystemState::new(world);
    {
        let (mut cache, mut meshes, mut materials, mut surfaces, mut clips) = baking.get_mut(world).map_err(|e| e.to_string())?;
        cache.adopt(&key, &doc, &mut meshes, &mut materials, &mut surfaces, &mut clips, Some(file));
    }
    let drawn = draw_baked(app, &key);
    app.world_mut().resource_mut::<PropCache>().forget(&key);
    drawn
}

fn draw_baked(app: &mut App, key: &str) -> Result<RgbaImage, String> {
    let world = app.world();
    let baked = world.resource::<PropCache>().get(key).ok_or("it was not baked")?;
    let points: Vec<Vec3> = points_of(baked, world.resource::<Assets<Mesh>>()).collect();
    let parts: Vec<_> = baked.parts.iter().map(|part| (Mesh3d(part.mesh.clone()), MeshMaterial3d(part.material.clone()))).collect();
    let shots = plan(&points).ok_or("it has no geometry to draw")?;

    let parts: Vec<Entity> = parts.into_iter().map(|part| app.world_mut().spawn(part).id()).collect();
    wait_for_textures(app, key);
    let mut sheet = RgbaImage::new(SHEET.x, SHEET.y);
    let mut result = Ok(());
    for shot in &shots {
        match photograph(app, shot) {
            Ok(picture) => image::imageops::replace(&mut sheet, &shrink(&picture), shot.at.x.into(), shot.at.y.into()),
            Err(problem) => {
                result = Err(problem);
                break;
            }
        }
    }
    for part in parts {
        app.world_mut().despawn(part);
    }
    result.map(|()| sheet)
}

fn wait_for_textures(app: &mut App, key: &str) {
    let started = Instant::now();
    loop {
        app.update();
        let world = app.world();
        let waiting = world.resource::<PropCache>().get(key).is_some_and(|baked| {
            waiting_on_a_texture(
                baked,
                world.resource::<SurfaceMaterials>(),
                world.resource::<Assets<LitMaterial>>(),
                world.resource::<MaterialLibrary>(),
            )
        });
        if !waiting {
            return;
        }
        if started.elapsed() > TEXTURE_WAIT {
            warn!("{key}: a texture has not baked after {} s, so it is drawn without it", TEXTURE_WAIT.as_secs());
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// [`SUPERSAMPLE`] times the shot's size. The lights are placed from the camera, so each view is lit
/// alike.
fn photograph(app: &mut App, shot: &Shot) -> Result<RgbaImage, String> {
    let world = app.world_mut();
    let size = shot.size * SUPERSAMPLE;
    let target = world
        .resource_mut::<Assets<Image>>()
        .add(Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None));
    let mut rig = vec![
        world
            .spawn((
                Camera3d::default(),
                Camera { clear_color: ClearColorConfig::Custom(Color::NONE), ..default() },
                RenderTarget::Image(target.clone().into()),
                shot.projection.clone(),
                AmbientLight { brightness: AMBIENT, ..default() },
                shot.camera,
            ))
            .id(),
    ];
    rig.extend(lights(shot.camera.rotation).map(|light| world.spawn(light).id()));

    let picture = capture(app, &target);

    for entity in rig {
        app.world_mut().despawn(entity);
    }
    app.world_mut().resource_mut::<Assets<Image>>().remove(&target);
    picture
}

fn capture(app: &mut App, target: &Handle<Image>) -> Result<RgbaImage, String> {
    // The first pictures are empty, until the shaders have loaded.
    for _ in 0..ATTEMPTS {
        for _ in 0..SETTLE_FRAMES {
            app.update();
        }
        app.world_mut().resource_mut::<Developed>().0 = None;
        app.world_mut()
            .spawn(Screenshot::image(target.clone()))
            .observe(|captured: On<ScreenshotCaptured>, mut developed: ResMut<Developed>| {
                developed.0 = Some(captured.image.clone());
            });
        for _ in 0..CAPTURE_TIMEOUT {
            app.update();
            if app.world().resource::<Developed>().0.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let Some(image) = app.world_mut().resource_mut::<Developed>().0.take() else { continue };
        let picture = image.try_into_dynamic().map_err(|e| format!("its picture is unreadable: {e}"))?.to_rgba8();
        if !is_blank(&picture) {
            return Ok(picture);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("every picture of it was empty".to_owned())
}

/// Averages each [`SUPERSAMPLE`] square into a pixel, and divides its color by its alpha: an edge
/// pixel was blended with the clear color's black, and PNG's color is not multiplied by its alpha.
fn shrink(picture: &RgbaImage) -> RgbaImage {
    let linear: [f32; 256] = std::array::from_fn(|value| Srgba::gamma_function(value as f32 / 255.0));
    RgbaImage::from_fn(picture.width() / SUPERSAMPLE, picture.height() / SUPERSAMPLE, |x, y| {
        let (mut color, mut alpha) = (Vec3::ZERO, 0.0);
        for (dx, dy) in (0..SUPERSAMPLE).flat_map(|dy| (0..SUPERSAMPLE).map(move |dx| (dx, dy))) {
            let Rgba([r, g, b, a]) = *picture.get_pixel(x * SUPERSAMPLE + dx, y * SUPERSAMPLE + dy);
            color += Vec3::new(linear[r as usize], linear[g as usize], linear[b as usize]);
            alpha += a as f32 / 255.0;
        }
        if alpha == 0.0 {
            return Rgba([0; 4]);
        }
        let byte = |value: f32| (value * 255.0).round() as u8;
        let [r, g, b] = (color / alpha).min(Vec3::ONE).to_array().map(|value| byte(Srgba::gamma_function_inverse(value)));
        Rgba([r, g, b, byte(alpha / (SUPERSAMPLE * SUPERSAMPLE) as f32)])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packs() -> Vec<PathBuf> {
        vec![PathBuf::from("assets/default"), PathBuf::from("assets/error")]
    }

    #[test]
    fn an_argument_is_a_path_a_pack_and_name_or_a_name() {
        assert_eq!(Asked::read("crate"), Asked::Named("crate".into()));
        assert_eq!(Asked::read("user:crate"), Asked::InPack { pack: "user".into(), name: "crate".into() });
        assert_eq!(Asked::read("crate.gpp"), Asked::File("crate.gpp".into()));
        assert_eq!(Asked::read("../props/crate.gpp"), Asked::File("../props/crate.gpp".into()));
    }

    #[test]
    fn a_name_is_found_in_whichever_pack_has_it() {
        let found = |text: &str| Asked::read(text).find(&packs());
        assert_eq!(found("crate"), Ok(PathBuf::from("assets/default/props/crate.gpp")));
        assert_eq!(found("default:crate"), Ok(PathBuf::from("assets/default/props/crate.gpp")));
        assert!(found("error:crate").is_err());
        assert!(found("no_such_prop").is_err());
    }

    /// One prop in three packs, so the order is what decides.
    #[test]
    fn a_name_in_several_packs_is_the_highest_packs() {
        let root = std::env::temp_dir().join(format!("grackle_catalog_{}", std::process::id()));
        let packs: Vec<PathBuf> = ["default", "middle", "user"].map(|pack| root.join(pack)).into();
        for pack in &packs {
            std::fs::create_dir_all(pack.join(PROPS_DIR)).unwrap();
            std::fs::write(prop_path(pack, "crate"), "").unwrap();
        }
        let found = || Asked::read("crate").find(&packs).unwrap();
        assert_eq!(found(), prop_path(&packs[2], "crate"));
        std::fs::remove_file(prop_path(&packs[2], "crate")).unwrap();
        assert_eq!(found(), prop_path(&packs[1], "crate"));
        std::fs::remove_file(prop_path(&packs[1], "crate")).unwrap();
        assert_eq!(found(), prop_path(&packs[0], "crate"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn all_takes_no_prop_and_one_or_the_other_is_needed() {
        assert!(Args::try_parse_from(["render_prop"]).is_err());
        assert!(Args::try_parse_from(["render_prop", "-a", "crate"]).is_err());
        assert!(Args::try_parse_from(["render_prop", "--all", "crate", "out.png"]).is_err());
        assert!(Args::try_parse_from(["render_prop", "-a"]).is_ok());
        assert!(Args::try_parse_from(["render_prop", "crate", "out.png"]).is_ok());
    }

    #[test]
    fn a_picture_is_filed_under_its_props_pack() {
        assert_eq!(default_output(Path::new("assets/default/props/crate.gpp")), PathBuf::from("cache/catalog/default/crate.png"));
        assert_eq!(default_output(Path::new("/nowhere/crate.gpp")), PathBuf::from("cache/catalog/_no_pack/crate.png"));
    }

    #[test]
    fn the_error_pack_is_passed_over() {
        let all = every_prop(&packs());
        assert!(all.contains(&PathBuf::from("assets/default/props/crate.gpp")));
        assert!(!all.iter().any(|file| file.starts_with("assets/error")));
    }

    #[test]
    fn the_views_fill_the_sheet_without_overlapping() {
        let shots = plan(&[Vec3::ZERO, Vec3::new(0.1, 0.3, 1.2)]).unwrap();
        let area: u32 = shots.iter().map(|shot| shot.size.x * shot.size.y).sum();
        assert_eq!(area, SHEET.x * SHEET.y);
        for (index, a) in shots.iter().enumerate() {
            assert!((a.at + a.size).cmple(SHEET).all());
            for b in &shots[index + 1..] {
                let apart = (a.at + a.size).cmple(b.at).any() || (b.at + b.size).cmple(a.at).any();
                assert!(apart, "the views at {} and {} overlap", a.at, b.at);
            }
        }
    }

    #[test]
    fn an_edge_pixel_keeps_the_props_color() {
        // Half covered by white, so half as bright in linear light: 188 in sRGB.
        let edge = RgbaImage::from_pixel(SUPERSAMPLE, SUPERSAMPLE, Rgba([188, 188, 188, 128]));
        let Rgba([r, g, b, a]) = *shrink(&edge).get_pixel(0, 0);
        assert!(r >= 253 && g >= 253 && b >= 253, "the edge went dark: {r} {g} {b}");
        assert_eq!(a, 128);
    }
}
