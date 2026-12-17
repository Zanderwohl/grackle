//! The flamethrower's flames: a `bevy_hanabi` effect per body that is firing
//! one, drawn from its muzzle along its aim. Drawing only — the puff was
//! resolved on the tick by [`crate::game::flame`], whose traced cone is drawn
//! on `F6`.
//!
//! Each flame flies straight down the middle of the cone, spread a little at
//! random, for the first three quarters of the range (or until a quarter of
//! the range short of a wall), then brakes, rises and fades. The brake is
//! [`SPEED`] over a quarter of the range, so a flame stops drifting forward at
//! the cone's end. Flames are unlit and brighter than one, so they glow; they
//! light nothing else.
//!
//! A flame is a billboard cut from a generated sheet of shapes ([`flame_sheet`]).
//!
//! A body [`OnFire`] has its own emitter, the same flames rising from
//! inside its movement hull from the start, drawn in first person too. A
//! corpse or gib that [`DiedBurning`] keeps a fainter one over its bones.
//!
//! A jet's emitter is lit by [`ShotSeen`], so a remote body's flames come from the
//! relayed `Effect::Fired` and our own from the press, as recoil does. Every
//! machine makes its own; nothing is sent.

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use bevy_hanabi::prelude::*;

use crate::common::app_mode::AppMode;
use crate::common::class::Stance;
use crate::common::flame::{FlameSpec, OnFire};
use crate::common::hitbox::Hitboxes;
use crate::common::weapon::{Equipped, WeaponAction, WeaponCatalog};
use crate::game::collision::CollisionWorld;
use crate::game::held::{HeldModel, WeaponInHand};
use crate::game::hitscan::{aim, eye};
use crate::game::player::{LocalPlayer, PhysicsBody, Player, ViewMode, Watched};
use crate::game::ragdoll::{DiedBurning, Ragdoll};
use crate::game::recoil::ShotSeen;
use crate::game::viewmodel::ApparentMuzzle;
use crate::game::warm_up::{self, WarmUp};
use crate::game::weapon::Button;

/// Meters per second down the cone.
const SPEED: f32 = 12.0;

/// Share of the range a flame flies straight.
const STRAIGHT_SHARE: f32 = 0.75;

/// Sideways speed at most, as a share of the cone's own spread, so flames stay
/// near its middle.
const SIDEWAYS_SHARE: f32 = 0.5;

/// Meters per second squared, once a flame stops flying straight.
const RISE: f32 = 14.0;

/// Seconds a flame rises and fades for.
const RISE_SECONDS: (f32, f32) = (0.3, 0.55);

/// Initial width and growth rate for fire on bodies, before scaling.
const START_SIZE: f32 = 0.05;
const GROWTH: f32 = 0.8;

/// Per flame, a multiplier on [`START_SIZE`] and [`GROWTH`].
const SIZE_SHARE: (f32, f32) = (0.8, 1.3);

const RATE: f32 = 280.0;

/// Seconds a flame flies straight at most, so a long-range spec fits
/// [`CAPACITY`]; past 24 m its flames start rising sooner than three quarters.
const MOST_STRAIGHT: f32 = 1.5;

const CAPACITY: u32 = (RATE * (MOST_STRAIGHT + RISE_SECONDS.1) * 1.1) as u32 + 1;
const AFTERBURN_CAPACITY: u32 = (AFTERBURN_RATE * RISE_SECONDS.1 * 1.1) as u32 + 1;
const CORPSE_CAPACITY: u32 = (CORPSE_RATE * CORPSE_RISE_SECONDS.1 * 1.1) as u32 + 1;

/// Seconds an emitter stays lit after the last shot seen, in shot intervals,
/// and at least [`LIT_AFTER`], since a relayed shot can arrive late.
const LIT_INTERVALS: f32 = 2.0;
const LIT_AFTER: f32 = 0.15;

/// Seconds after an emitter goes out before it is removed, once its last flame
/// has faded.
const LAST_FLAME_GONE: f32 = 1.5;

/// Flames a second from a burning body.
const AFTERBURN_RATE: f32 = 120.0;

/// Meters per second a burning body's flames start rising at, and per second,
/// exponential, how fast that start fades.
const AFTERBURN_SPEED: f32 = 1.5;
const AFTERBURN_BRAKE: f32 = 3.0;

/// Shares of the movement hull's half-extents its flames start in: inside its
/// sides, and not much above its top.
const AFTERBURN_BOX: Vec3 = Vec3::new(0.6, 0.75, 0.6);

/// On [`START_SIZE`] and [`GROWTH`].
const AFTERBURN_SCALE: f32 = 1.4;

/// A corpse that died burning smolders: half the afterburn's flames, a third
/// the size, rising a sixth as fast, each lasting twice as long.
const CORPSE_RATE: f32 = AFTERBURN_RATE * 0.5;
const CORPSE_SCALE: f32 = AFTERBURN_SCALE / 3.0;
const CORPSE_SPEED: f32 = AFTERBURN_SPEED / 6.0;
const CORPSE_LIFT: f32 = RISE / 6.0;
const CORPSE_RISE_SECONDS: (f32, f32) = (RISE_SECONDS.0 * 2.0, RISE_SECONDS.1 * 2.0);

/// Share of the box round a corpse's bones its flames start in, and meters of
/// half-extent at least, so a lone hand still has room to burn.
const CORPSE_BOX_SHARE: f32 = 0.5;
const CORPSE_LEAST_BOX: f32 = 0.04;

/// Linear, multiplied into the sheet's colors. Above one, so the flames glow
/// once tonemapped.
const HOT: Vec3 = Vec3::new(2.6, 2.4, 2.1);
const RISING: Vec3 = Vec3::new(2.0, 1.4, 1.0);
const EMBER: Vec3 = Vec3::new(1.1, 0.45, 0.25);

/// Additive intensity per sprite. The jet overlaps most where it slows
/// down, so taper it during flight, before the shared fade on the rise.
const JET_OPACITY: f32 = 0.48;
const TIP_OPACITY: f32 = 0.105;
const BURN_OPACITY: f32 = 0.36;

/// Cover the gaps between births even at the narrow end of the stream.
/// Growing more slowly keeps the far end close to the original width.
const JET_WIDTH: f32 = 0.16;
const JET_GROWTH: f32 = 0.46;

/// A flame is drawn this many times longer, up the screen, than it is wide.
const ASPECT: f32 = 1.7;

/// Radians a flame leans from upright at most, and how far and how fast it
/// sways while it flies.
const LEAN: f32 = 0.35;
const SWAY: f32 = 0.18;
const SWAY_RATE: f32 = 9.0;

/// Share its length flickers by, and how fast.
const FLICKER: f32 = 0.09;
const FLICKER_RATE: f32 = 14.0;

/// Shapes a second a flame steps through its sheet.
pub(crate) const SHAPE_RATE: f32 = 30.0;

pub(crate) const FLAME_GRID: UVec2 = UVec2::new(4, 4);
pub(crate) const FLAME_TEXELS: u32 = 96;

/// The sheet of [`flame_sheet`] shapes, for anything else drawing flames.
#[derive(Resource)]
pub(crate) struct FlameSheet(pub Handle<Image>);

#[derive(Resource)]
struct FlameLook {
    effect: Handle<EffectAsset>,
    afterburn: Handle<EffectAsset>,
    corpse: Handle<EffectAsset>,
    sheet: Handle<Image>,
}

/// An emitter for `body`'s `button`. `idle` is seconds since it went out.
#[derive(Component)]
struct FlameJet {
    body: Entity,
    button: Button,
    lit_for: f32,
    idle: f32,
}

/// Seconds a flame flies straight, given the weapon's range and the meters to
/// the first wall along the aim.
fn straight_seconds(range: f32, reach: f32) -> f32 {
    ((range * STRAIGHT_SHARE).min(reach - range * (1.0 - STRAIGHT_SHARE)).max(0.0) / SPEED).min(MOST_STRAIGHT)
}

/// Per second, exponential: what stops a flame a quarter of the range after it
/// stops flying straight.
fn brake(range: f32) -> f32 {
    SPEED / (range * (1.0 - STRAIGHT_SHARE)).max(0.1)
}

#[derive(Clone, Copy, PartialEq)]
enum Fire {
    Jet,
    Afterburn,
    Corpse,
}

fn flame_effect(fire: Fire) -> EffectAsset {
    let (name, rate, capacity, rise) = match fire {
        Fire::Jet => ("flame_jet", RATE, CAPACITY, RISE_SECONDS),
        Fire::Afterburn => ("afterburn", AFTERBURN_RATE, AFTERBURN_CAPACITY, RISE_SECONDS),
        Fire::Corpse => ("corpse_fire", CORPSE_RATE, CORPSE_CAPACITY, CORPSE_RISE_SECONDS),
    };
    let writer = ExprWriter::new();
    let speed = writer.add_property("speed", SPEED.into());
    // Meters per second squared upward once a flame stops flying straight.
    let lift = writer.add_property("lift", RISE.into());
    // Half-extents, in meters, of the box about the emitter flames start in.
    let spawn_box = writer.add_property("spawn_box", Vec3::splat(0.02).into());
    let scale = writer.add_property("scale", 1.0.into());
    let direction = writer.add_property("direction", Vec3::NEG_Z.into());
    let carry = writer.add_property("carry", Vec3::ZERO.into());
    let sideways = writer.add_property("sideways", 0.0.into());
    let straight = writer.add_property("straight", 0.0.into());
    let braking = writer.add_property("brake", 0.0.into());

    let age = || writer.attr(Attribute::AGE);
    // Captured at birth, so a flame keeps the path it was fired on.
    let t_straight = || writer.attr(Attribute::F32_0);
    let t_brake = || writer.attr(Attribute::F32_1);
    let size_share = || writer.attr(Attribute::F32_2);
    // 0 to 1, per flame: its lean, the phase of its sway and flicker, and
    // where in the sheet it starts.
    let seed = || writer.attr(Attribute::F32_3);

    // Hanabi advances newborns by a full frame. Stagger births within the
    // frame so jets stay connected and flames on moving bodies rise out of
    // step. Golden-ratio spacing distributes even small batches.
    let index = writer.attr(Attribute::PARTICLE_COUNTER).rem(writer.lit(4096u32)).cast(ScalarType::Float);
    let start = writer.lit(-1.0) * (index * writer.lit(0.618_034)).fract() * writer.delta_time();
    let init_age = SetAttributeModifier::new(Attribute::AGE, start.expr());
    let mut velocity = writer.prop(direction) * writer.prop(speed) + writer.prop(carry);
    if fire == Fire::Jet {
        // Keep a dense center while a few flames reach the outside of the cone.
        let random = writer.rand(VectorType::VEC3F) * writer.lit(2.0) - writer.lit(1.0);
        velocity = velocity + random * writer.rand(ScalarType::Float) * writer.prop(sideways);
    }
    let init_velocity = SetAttributeModifier::new(Attribute::VELOCITY, velocity.expr());
    let anywhere = writer.rand(VectorType::VEC3F) * writer.lit(2.0) - writer.lit(1.0);
    // Each flame samples its own point in the hull. Back it up along its
    // initial velocity (including player motion) by the same time offset.
    let position = anywhere * writer.prop(spawn_box) + writer.attr(Attribute::VELOCITY) * age();
    let init_position = SetAttributeModifier::new(Attribute::POSITION, position.expr());
    let init_straight = SetAttributeModifier::new(Attribute::F32_0, writer.prop(straight).expr());
    let init_brake = SetAttributeModifier::new(Attribute::F32_1, writer.prop(braking).expr());
    let init_size_share =
        SetAttributeModifier::new(Attribute::F32_2, writer.lit(SIZE_SHARE.0).uniform(writer.lit(SIZE_SHARE.1)).expr());
    let rising = writer.lit(rise.0).uniform(writer.lit(rise.1));
    let init_lifetime = SetAttributeModifier::new(Attribute::LIFETIME, (writer.prop(straight) + rising).expr());
    let init_seed = SetAttributeModifier::new(Attribute::F32_3, writer.rand(ScalarType::Float).expr());

    // 0 while flying straight, 1 after.
    let after = || age().step(t_straight());
    // Not `LinearDragModifier`, whose `v *= 1 - k * dt` depends on frame rate.
    let braked = writer.attr(Attribute::VELOCITY) * (writer.lit(-1.0) * t_brake() * writer.delta_time() * after()).exp();
    let lifted = writer.lit(Vec3::Y) * writer.prop(lift) * writer.delta_time() * after();
    let update_velocity = SetAttributeModifier::new(Attribute::VELOCITY, (braked + lifted).expr());

    let phase = || seed() * writer.lit(std::f32::consts::TAU);
    let (width, growth) = if fire == Fire::Jet { (JET_WIDTH, JET_GROWTH) } else { (START_SIZE, GROWTH) };
    let width = (writer.lit(width) + writer.lit(growth) * age()) * size_share() * writer.prop(scale);
    let flicker = writer.lit(1.0) + writer.lit(FLICKER) * (age() * writer.lit(FLICKER_RATE) + phase()).sin();
    let to_rising = (age() / t_straight().max(writer.lit(1.0e-3))).saturate();
    let (aspect, opacity) = if fire == Fire::Jet {
        // Round at the nozzle, then separate into upright tongues.
        (
            writer.lit(1.0).mix(writer.lit(ASPECT), to_rising.clone()),
            writer.lit(JET_OPACITY).mix(writer.lit(TIP_OPACITY), to_rising.clone()),
        )
    } else {
        (writer.lit(ASPECT), writer.lit(BURN_OPACITY))
    };
    let length = width.clone() * aspect * flicker;
    let update_size = SetAttributeModifier::new(Attribute::SIZE2, length.vec2(width).expr());

    let shapes = (FLAME_GRID.x * FLAME_GRID.y) as f32;
    let shape = (seed() * writer.lit(shapes) + age() * writer.lit(SHAPE_RATE)).rem(writer.lit(shapes));
    let update_shape = SetAttributeModifier::new(
        Attribute::SPRITE_INDEX,
        // Short of `shapes`, so the floor never reaches past the last.
        shape.min(writer.lit(shapes - 0.001)).floor().cast(ScalarType::Int).expr(),
    );

    let risen = ((age() - t_straight()) / (writer.attr(Attribute::LIFETIME) - t_straight()).max(writer.lit(1.0e-3))).saturate();
    let color = writer.lit(HOT).mix(writer.lit(RISING), to_rising).mix(writer.lit(EMBER), risen.clone());
    let alpha = (writer.lit(1.0) - risen) * opacity;
    let update_color = SetAttributeModifier::new(Attribute::HDR_COLOR, color.vec4_xyz_w(alpha).expr());

    // A quarter turn stands the quad's x, the flame's length, up the screen.
    // Oriented along its velocity instead, a flame flying away from the eye
    // is drawn as a sliver.
    let upright = writer.lit(std::f32::consts::FRAC_PI_2)
        + (seed() * writer.lit(2.0) - writer.lit(1.0)) * writer.lit(LEAN)
        + writer.lit(SWAY) * (age() * writer.lit(SWAY_RATE) + phase()).sin();
    let upright = upright.expr();

    let mut module = writer.finish();
    module.add_texture_slot("flames", SlotDimension::D2);

    EffectAsset::new(capacity, SpawnerSettings::rate(rate.into()), module)
        .with_name(name)
        .with_alpha_mode(bevy_hanabi::AlphaMode::Add)
        .init(init_velocity)
        .init(init_age)
        .init(init_position)
        .init(init_straight)
        .init(init_brake)
        .init(init_size_share)
        .init(init_lifetime)
        .init(init_seed)
        .update(update_velocity)
        .update(update_size)
        .update(update_shape)
        .update(update_color)
        .render(OrientModifier::new(OrientMode::FaceCameraPosition).with_rotation(upright))
        .render(FlipbookModifier { sprite_grid_size: FLAME_GRID })
        .render(ParticleTextureModifier { texture_slot: 0, sample_mapping: ImageSampleMapping::Modulate })
}

/// Draw in a 100-unit square, with height measured up from the bottom.
/// Successive frames sample one periodic motion. The higher tips follow the
/// lower curves with a delay, so a bend travels up the flame.
fn draw_flame(cell: &mut tiny_skia::Pixmap, phase: f32) {
    use tiny_skia::{FillRule, Paint, PathBuilder, Transform};

    let scale = cell.width() as f32 / 100.0;
    // Height runs along texture X. Both renderers rotate it upright.
    let transform = Transform::from_row(0.0, scale, scale, 0.0, 0.0, 0.0);
    let mut fill = |mut path: PathBuilder, [r, g, b, a]: [u8; 4]| {
        path.close();
        let mut paint = Paint::default();
        paint.set_color_rgba8(r, g, b, a);
        cell.fill_path(&path.finish().unwrap(), &paint, FillRule::Winding, transform, None);
    };

    let bend = 9.0 * phase.sin();
    let curl = 14.0 * (phase - 1.6).sin();
    let crown = 88.0 + 6.0 * (2.0 * phase).sin();
    let left = 55.0 + 10.0 * (phase + 0.6).sin();
    let right = 60.0 + 12.0 * (phase + 3.2).sin();

    // Vermilion silhouette, with two shorter tongues curling back in.
    let mut rim = PathBuilder::new();
    rim.move_to(50.0, 4.0);
    rim.cubic_to(14.0, 4.0, 8.0, 24.0, 17.0, left);
    rim.quad_to(19.0, 39.0, 30.0, 38.0);
    rim.cubic_to(21.0 + bend, 60.0, 52.0 + bend, 64.0, 46.0 + curl, crown);
    rim.cubic_to(72.0 + curl, 73.0, 59.0 + bend, 57.0, 69.0, 47.0);
    rim.quad_to(80.0, right - 12.0, 80.0, right);
    rim.cubic_to(100.0, 34.0, 86.0, 5.0, 50.0, 4.0);
    fill(rim, [248, 15, 2, 255]);

    let mut gold = PathBuilder::new();
    gold.move_to(50.0, 6.0);
    gold.cubic_to(29.0, 6.0, 17.0, 21.0, 22.0, 39.0 + (left - 55.0) * 0.55);
    gold.quad_to(26.0, 31.0, 39.0, 30.0);
    gold.cubic_to(32.0 + bend, 47.0, 55.0 + bend, 55.0, 49.0 + 0.55 * curl, crown - 19.0);
    gold.cubic_to(65.0 + 0.65 * curl, 56.0, 54.0 + bend, 43.0, 65.0, 34.0);
    gold.quad_to(75.0, 35.0, 78.0, 40.0 + (right - 60.0) * 0.5);
    gold.cubic_to(83.0, 25.0, 74.0, 6.0, 50.0, 6.0);
    fill(gold, [255, 91, 2, 255]);

    let mut heart = PathBuilder::new();
    heart.move_to(50.0, 7.0);
    heart.cubic_to(23.0, 8.0, 35.0, 30.0, 43.0 + bend, 34.0);
    heart.quad_to(54.0 + bend, 42.0, 49.0 + bend, 52.0 + 5.0 * phase.cos());
    heart.quad_to(67.0 + bend, 39.0, 60.0, 24.0);
    heart.quad_to(68.0, 26.0, 70.0, 33.0);
    heart.cubic_to(76.0, 16.0, 63.0, 7.0, 50.0, 7.0);
    fill(heart, [255, 205, 18, 255]);

    let mut core = PathBuilder::new();
    core.move_to(50.0, 9.0);
    core.cubic_to(31.0, 10.0, 49.0, 23.0, 51.0 + bend * 0.5, 33.0);
    core.cubic_to(58.0, 24.0, 69.0, 10.0, 50.0, 9.0);
    fill(core, [255, 250, 150, 255]);

    // Each spark disappears before wrapping back to its side tongue.
    for (side, offset) in [(-1.0, 0.0), (1.0, 0.5)] {
        let t = (phase / std::f32::consts::TAU + offset).fract();
        let x = 50.0 + side * (34.0 - 10.0 * t) + bend * 0.4;
        let y = 49.0 + 42.0 * t;
        let mut spark = PathBuilder::new();
        spark.move_to(x, y - 4.0);
        spark.quad_to(x - 8.0, y, x - side * 2.0, y + 6.0);
        spark.quad_to(x + 7.0, y, x, y - 4.0);
        fill(spark, [255, 115, 4, (255.0 * (std::f32::consts::PI * t).sin()) as u8]);
    }
}

/// One loop in row order, straight-alpha linear RGBA.
pub fn flame_sheet(texels: u32) -> Vec<u8> {
    let (width, height) = (FLAME_GRID.x * texels, FLAME_GRID.y * texels);
    let frames = FLAME_GRID.x * FLAME_GRID.y;
    let mut sheet = tiny_skia::Pixmap::new(width, height).unwrap();
    for frame in 0..frames {
        let mut cell = tiny_skia::Pixmap::new(texels, texels).unwrap();
        draw_flame(&mut cell, std::f32::consts::TAU * frame as f32 / frames as f32);
        sheet.draw_pixmap(
            (frame % FLAME_GRID.x * texels) as i32,
            (frame / FLAME_GRID.x * texels) as i32,
            cell.as_ref(),
            &Default::default(),
            tiny_skia::Transform::identity(),
            None,
        );
    }
    crate::common::icons::demultiplied(&sheet).flatten().collect()
}

/// A generated sheet, written linear, so not decoded as sRGB.
pub(crate) fn sheet_image(rgba: Vec<u8>, width: u32, height: u32) -> Image {
    sheet_image_as(rgba, width, height, bevy::render::render_resource::TextureFormat::Rgba8Unorm)
}

pub(crate) fn sheet_image_as(rgba: Vec<u8>, width: u32, height: u32, format: bevy::render::render_resource::TextureFormat) -> Image {
    use bevy::asset::RenderAssetUsages;
    use bevy::image::ImageSampler;
    use bevy::render::render_resource::{Extent3d, TextureDimension};

    let mut image = Image::new(
        Extent3d { width, height, depth_or_array_layers: 1 },
        TextureDimension::D2,
        rgba,
        format,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}

fn make_the_look(mut commands: Commands, mut effects: ResMut<Assets<EffectAsset>>, mut images: ResMut<Assets<Image>>) {
    let sheet = images.add(sheet_image(flame_sheet(FLAME_TEXELS), FLAME_GRID.x * FLAME_TEXELS, FLAME_GRID.y * FLAME_TEXELS));
    commands.insert_resource(FlameSheet(sheet.clone()));
    commands.insert_resource(FlameLook {
        effect: effects.add(flame_effect(Fire::Jet)),
        afterburn: effects.add(flame_effect(Fire::Afterburn)),
        corpse: effects.add(flame_effect(Fire::Corpse)),
        sheet,
    });
}

fn flame_of(catalog: &WeaponCatalog, equipped: &Equipped, button: Button) -> Option<FlameSpec> {
    match button.of(catalog.held_by(equipped)?).action {
        WeaponAction::Flame(spec) => Some(spec),
        _ => None,
    }
}

fn light_the_jets(
    mut commands: Commands,
    look: Res<FlameLook>,
    catalog: Res<WeaponCatalog>,
    mut seen: MessageReader<ShotSeen>,
    bodies: Query<&Equipped>,
    mut jets: Query<&mut FlameJet>,
) {
    for shot in seen.read() {
        let Ok(equipped) = bodies.get(shot.body) else { continue };
        let Some(weapon) = catalog.held_by(equipped) else { continue };
        let mounted = shot.button.of(weapon);
        if !matches!(mounted.action, WeaponAction::Flame(_)) {
            continue;
        }
        let lit_for = (mounted.cadence.interval() * LIT_INTERVALS).max(LIT_AFTER);
        match jets.iter_mut().find(|jet| jet.body == shot.body && jet.button == shot.button) {
            Some(mut jet) => {
                jet.lit_for = lit_for;
                jet.idle = 0.0;
            }
            None => {
                commands.spawn((
                    FlameJet { body: shot.body, button: shot.button, lit_for, idle: 0.0 },
                    ParticleEffect::new(look.effect.clone()),
                    EffectMaterial { images: vec![look.sheet.clone()] },
                    EffectProperties::default(),
                    // Placed by `aim_the_jets` before Hanabi first reads it.
                    Transform::default(),
                    Name::new("Flame jet"),
                ));
            }
        }
    }
}

/// Where a body's flames leave: for the body we view in first person, the
/// viewmodel's muzzle; otherwise the held model's; failing either, the eye.
pub(crate) fn nozzle(
    body: &Transform,
    eye: Vec3,
    held: Option<(&HeldModel, &WeaponInHand)>,
    first_person: bool,
    apparent: Option<Vec3>,
) -> Vec3 {
    if first_person {
        return apparent.unwrap_or(eye);
    }
    held.and_then(|(held, in_hand)| held.muzzle().map(|muzzle| body.transform_point(in_hand.0.transform_point(muzzle))))
        .unwrap_or(eye)
}

/// Where an effect fired by a body leaves: [`nozzle`], first person when the body is ours or
/// watched (`viewed`) and the view is inside it.
pub(crate) fn effect_origin(
    body: &Transform,
    player: &Player,
    stance: Stance,
    held: Option<(&HeldModel, &WeaponInHand)>,
    viewed: bool,
    view: Option<&ViewMode>,
    apparent: Option<&ApparentMuzzle>,
) -> Vec3 {
    let first_person = viewed && view.is_some_and(|view| !view.shows_own_body());
    let eye = eye(body.translation, stance, player.duck, player.eye);
    nozzle(body, eye, held, first_person, apparent.and_then(|apparent| apparent.0))
}

#[allow(clippy::type_complexity)]
fn aim_the_jets(
    mut commands: Commands,
    time: Res<Time>,
    particles: Res<Time<EffectSimulation>>,
    catalog: Res<WeaponCatalog>,
    world: Res<CollisionWorld>,
    view: Option<Res<ViewMode>>,
    apparent: Option<Res<ApparentMuzzle>>,
    bodies: Query<(
        &Transform,
        &Player,
        &Stance,
        &Equipped,
        Option<(&HeldModel, &WeaponInHand)>,
        Has<LocalPlayer>,
        Has<Watched>,
    )>,
    mut jets: Query<(Entity, &mut FlameJet, &mut Transform, &mut EffectProperties, Option<&mut EffectSpawner>), Without<Player>>,
) {
    let dt = time.delta_secs();
    // On the particles' clock, so a jet is not taken down while the kill cam holds its flames.
    let idle_dt = particles.delta_secs();
    for (entity, mut jet, mut transform, mut properties, spawner) in &mut jets {
        jet.lit_for -= dt;
        let found = bodies.get(jet.body).ok().and_then(|body| {
            let spec = flame_of(&catalog, body.3, jet.button)?;
            Some((body, spec))
        });
        let lit = jet.lit_for > 0.0 && found.is_some();
        jet.idle = if lit { 0.0 } else { jet.idle + idle_dt };
        if jet.idle >= LAST_FLAME_GONE {
            commands.entity(entity).despawn();
            continue;
        }
        // Added by Hanabi in `PostUpdate`, so absent on an emitter's first frame.
        if let Some(mut spawner) = spawner
            && spawner.active != lit
        {
            spawner.active = lit;
        }
        let Some(((body, player, stance, _, held, ours, watched), spec)) = found else { continue };
        if !lit {
            continue;
        }

        let from = effect_origin(body, player, *stance, held, ours || watched, view.as_deref(), apparent.as_deref());
        let direction = aim(player);
        // From where the flames start, which can be around a corner from the eye.
        let reach = world.ray_distance(&Ray3d::new(from, direction), spec.range_m.get()).unwrap_or(spec.range_m.get());

        transform.translation = from;
        properties.set("direction", Vec3::from(direction).into());
        properties.set("carry", player.velocity.into());
        properties.set("sideways", (SPEED * spec.spread.radians().tan() * SIDEWAYS_SHARE).into());
        properties.set("straight", straight_seconds(spec.range_m.get(), reach).into());
        properties.set("brake", brake(spec.range_m.get()).into());
    }
}

/// Flames rising off a body [`OnFire`]. `idle` is seconds since it went out.
#[derive(Component)]
struct Afterburn {
    body: Entity,
    idle: f32,
}

#[derive(Component)]
struct AfterburnBy;

fn light_the_burning(
    mut commands: Commands,
    look: Res<FlameLook>,
    alight: Query<Entity, (With<OnFire>, With<Hitboxes>, Without<AfterburnBy>)>,
) {
    for body in &alight {
        let mut properties = EffectProperties::default();
        properties.set("direction", Vec3::Y.into());
        properties.set("speed", AFTERBURN_SPEED.into());
        properties.set("brake", AFTERBURN_BRAKE.into());
        properties.set("scale", AFTERBURN_SCALE.into());
        commands.spawn((
            Afterburn { body, idle: 0.0 },
            ParticleEffect::new(look.afterburn.clone()),
            EffectMaterial { images: vec![look.sheet.clone()] },
            properties,
            // Placed by `follow_the_burning` before Hanabi first reads it.
            Transform::default(),
            Name::new("Afterburn"),
        ));
        commands.entity(body).insert(AfterburnBy);
    }
}

/// Where a body's flames start: its hull's middle, moved from the tick's
/// position to where the body is drawn, since the hull is boxed on the tick.
fn hull_middle(drawn: &Transform, boxes: &Hitboxes, tick: Option<&PhysicsBody>) -> Vec3 {
    match tick {
        Some(tick) => drawn.translation + (boxes.body.center - tick.current),
        None => boxes.body.center,
    }
}

/// Our own afterburn is drawn in first person too: the faint glow on the arms
/// is the only other sign of being on fire. With reduced particles the body we
/// view starts none: they rise across the middle of the view.
#[allow(clippy::type_complexity)]
fn follow_the_burning(
    mut commands: Commands,
    time: Res<Time<EffectSimulation>>,
    settings: Option<Res<crate::common::player_settings::PlayerSettings>>,
    bodies: Query<(&Transform, &Hitboxes, Has<OnFire>, Option<&Player>, Option<&PhysicsBody>, Has<crate::game::player::LocalPlayer>, Has<crate::game::player::Watched>)>,
    mut afterburns: Query<
        (Entity, &mut Afterburn, &mut Transform, &mut EffectProperties, Option<&mut EffectSpawner>),
        Without<Hitboxes>,
    >,
) {
    let dt = time.delta_secs();
    let reduced = settings.is_some_and(|settings| settings.accessibility.reduce_particles);
    for (entity, mut afterburn, mut transform, mut properties, spawner) in &mut afterburns {
        let body = bodies.get(afterburn.body).ok();
        let lit = body.is_some_and(|(_, _, burning, ..)| burning);
        afterburn.idle = if lit { 0.0 } else { afterburn.idle + dt };
        if afterburn.idle >= LAST_FLAME_GONE {
            commands.entity(entity).despawn();
            if body.is_some() {
                commands.entity(afterburn.body).remove::<AfterburnBy>();
            }
            continue;
        }
        let viewed = body.is_some_and(|(.., ours, watched)| ours || watched);
        let starts = lit && !(reduced && viewed);
        // Added by Hanabi in `PostUpdate`, so absent on an emitter's first frame.
        if let Some(mut spawner) = spawner
            && spawner.active != starts
        {
            spawner.active = starts;
        }
        let Some((drawn, boxes, _, player, tick, ..)) = body else { continue };
        if !lit {
            continue;
        }
        transform.translation = hull_middle(drawn, boxes, tick);
        properties.set("spawn_box", (boxes.body.half_extents * AFTERBURN_BOX).into());
        properties.set("carry", player.map_or(Vec3::ZERO, |player| player.velocity).into());
    }
}

/// Flames on a corpse that [`DiedBurning`], for as long as it lies there.
/// `idle` is seconds since the corpse went.
#[derive(Component)]
struct CorpseFire {
    corpse: Entity,
    idle: f32,
}

#[derive(Component)]
struct CorpseFireBy;

fn light_the_burnt_corpses(
    mut commands: Commands,
    look: Res<FlameLook>,
    corpses: Query<Entity, (With<DiedBurning>, With<Ragdoll>, Without<CorpseFireBy>)>,
) {
    for corpse in &corpses {
        let mut properties = EffectProperties::default();
        properties.set("direction", Vec3::Y.into());
        properties.set("speed", CORPSE_SPEED.into());
        properties.set("lift", CORPSE_LIFT.into());
        properties.set("brake", AFTERBURN_BRAKE.into());
        properties.set("scale", CORPSE_SCALE.into());
        commands.spawn((
            CorpseFire { corpse, idle: 0.0 },
            ParticleEffect::new(look.corpse.clone()),
            EffectMaterial { images: vec![look.sheet.clone()] },
            properties,
            // Placed by `follow_the_burnt_corpses` before Hanabi first reads it.
            Transform::default(),
            Name::new("Corpse fire"),
        ));
        commands.entity(corpse).insert(CorpseFireBy);
    }
}

/// The box a corpse's flames start in, centered on the bones it keeps, as a
/// center and half-extents.
fn corpse_fire_box(least: Vec3, most: Vec3) -> (Vec3, Vec3) {
    ((least + most) * 0.5, ((most - least) * 0.5 * CORPSE_BOX_SHARE).max(Vec3::splat(CORPSE_LEAST_BOX)))
}

/// With reduced particles, the corpse the death cam follows starts no flames: it is in the middle
/// of the view.
fn follow_the_burnt_corpses(
    mut commands: Commands,
    time: Res<Time<EffectSimulation>>,
    settings: Option<Res<crate::common::player_settings::PlayerSettings>>,
    death_cam: Option<Res<crate::game::player::DeathCam>>,
    corpses: Query<(&Ragdoll, Option<&crate::game::ragdoll::CorpseOf>)>,
    mut fires: Query<(Entity, &mut CorpseFire, &mut Transform, &mut EffectProperties, Option<&mut EffectSpawner>)>,
) {
    let dt = time.delta_secs();
    let reduced = settings.is_some_and(|settings| settings.accessibility.reduce_particles);
    let followed = death_cam.and_then(|death_cam| death_cam.whose);
    for (entity, mut fire, mut transform, mut properties, spawner) in &mut fires {
        let corpse = corpses.get(fire.corpse).ok();
        let bounds = corpse.and_then(|(ragdoll, _)| ragdoll.bounds());
        let viewed = corpse.and_then(|(_, of)| of).is_some_and(|of| Some(of.0) == followed);
        let starts = bounds.is_some() && !(reduced && viewed);
        fire.idle = if bounds.is_some() { 0.0 } else { fire.idle + dt };
        if fire.idle >= CORPSE_RISE_SECONDS.1 {
            commands.entity(entity).despawn();
            continue;
        }
        // Added by Hanabi in `PostUpdate`, so absent on an emitter's first frame.
        if let Some(mut spawner) = spawner
            && spawner.active != starts
        {
            spawner.active = starts;
        }
        let Some((least, most)) = bounds else { continue };
        let (center, half) = corpse_fire_box(least, most);
        transform.translation = center;
        properties.set("spawn_box", half.into());
    }
}

fn put_out_the_jets(
    mut commands: Commands,
    jets: Query<Entity, Or<(With<FlameJet>, With<Afterburn>, With<CorpseFire>)>>,
    bodies: Query<Entity, Or<(With<AfterburnBy>, With<CorpseFireBy>)>>,
) {
    for jet in &jets {
        commands.entity(jet).despawn();
    }
    for body in &bodies {
        // Another exit or reset system can despawn this body before commands apply.
        commands.entity(body).try_remove::<(AfterburnBy, CorpseFireBy)>();
    }
}

/// See [`crate::game::warm_up`].
fn warm_up_the_flames(mut commands: Commands, look: Res<FlameLook>) {
    for effect in [&look.effect, &look.afterburn, &look.corpse] {
        let mut properties = EffectProperties::default();
        properties.set("straight", 0.2.into());
        properties.set("brake", brake(FlameSpec::FLAMETHROWER.range_m.get()).into());
        commands.spawn((
            WarmUp,
            ParticleEffect::new(effect.clone()),
            EffectMaterial { images: vec![look.sheet.clone()] },
            properties,
            Transform::from_translation(Vec3::NEG_Z),
            RenderLayers::layer(crate::common::render_layers::WARM_UP),
            Name::new("Flame warm-up"),
        ));
    }
}

/// Added in `launch.rs` beside `GibBloodPlugin`: Hanabi needs a renderer, which
/// the game's tests do not have.
pub struct FlameJetPlugin;

impl Plugin for FlameJetPlugin {
    fn build(&self, app: &mut App) {
        crate::game::phases::ensure(app);
        warm_up::ensure(app);
        if !app.is_plugin_added::<HanabiPlugin>() {
            app.add_plugins(HanabiPlugin);
        }
        app.add_systems(Startup, (make_the_look, warm_up_the_flames).chain())
            .add_systems(
                Update,
                (light_the_jets.after(crate::game::phases::AnimationSystems::Start), aim_the_jets)
                    .chain()
                    .run_if(crate::common::app_mode::simulating),
            )
            // Gated, so a client leaving Play lights nothing for bodies whose
            // despawns are still on the way.
            .add_systems(
                Update,
                (light_the_burning, follow_the_burning, light_the_burnt_corpses, follow_the_burnt_corpses)
                    .chain()
                    .run_if(crate::common::app_mode::simulating),
            )
            .add_systems(OnExit(AppMode::Play), put_out_the_jets)
            .add_systems(OnExit(AppMode::Weapon), put_out_the_jets);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fire_cleanup_handles_bodies_leaving_with_the_round_and_those_staying_in_the_editor() {
        use crate::common::{damage::DamageSource, flame::{Burning, FlameSpec}};
        use crate::game::flame::put_out_fires;

        let mut app = App::new();
        let burning = Burning::lit(&FlameSpec::FLAMETHROWER, DamageSource::World);
        let player = app.world_mut().spawn((burning, AfterburnBy)).id();
        let corpse = app.world_mut().spawn(CorpseFireBy).id();
        let target = app.world_mut().spawn((burning, AfterburnBy)).id();
        let fire = app.world_mut().spawn(CorpseFire { corpse, idle: 0. }).id();
        let glow = app.world_mut().spawn(Afterburn { body: player, idle: 0. }).id();

        // All queries still see the bodies, but the despawns apply first.
        let leave = move |mut commands: Commands| {
            commands.entity(player).despawn();
            commands.entity(corpse).despawn();
        };
        app.add_systems(Update, (leave, put_out_the_jets, put_out_fires).chain_ignore_deferred());
        app.update();
        for gone in [player, corpse, fire, glow] {
            assert!(app.world().get_entity(gone).is_err());
        }
        let target = app.world().entity(target);
        assert!(!target.contains::<Burning>() && !target.contains::<AfterburnBy>());
    }

    #[test]
    fn all_world_flames_generate_additive_shaders() {
        for fire in [Fire::Jet, Fire::Afterburn, Fire::Corpse] {
            let effect = flame_effect(fire);
            assert!(matches!(effect.alpha_mode, bevy_hanabi::AlphaMode::Add));
            bevy_hanabi::EffectShaderSources::generate(&effect, None, 0).unwrap();
        }
    }

    /// Fails if a flame in open air stops flying straight anywhere but three
    /// quarters down the cone, or stops drifting short of or past its end.
    #[test]
    fn a_flame_flies_straight_for_three_quarters_and_drifts_to_the_end() {
        let range = FlameSpec::FLAMETHROWER.range_m.get();
        let straight = straight_seconds(range, range) * SPEED;
        assert!((straight - range * 0.75).abs() < 1.0e-4, "straight for {straight} m");
        // Exponential braking from `SPEED` covers `SPEED / brake` meters.
        let drift = SPEED / brake(range);
        assert!((straight + drift - range).abs() < 1.0e-4, "comes to rest at {} m", straight + drift);
    }

    /// Fails if a flame aimed at a near wall flies straight into it rather than
    /// coming to rest at it.
    #[test]
    fn a_flame_at_a_wall_rises_short_of_it() {
        let range = FlameSpec::FLAMETHROWER.range_m.get();
        let wall = 3.0;
        let rests = straight_seconds(range, wall) * SPEED + SPEED / brake(range);
        assert!((rests - wall).abs() < 1.0e-4, "rests at {rests} m");
        assert_eq!(straight_seconds(range, 0.5), 0.0, "a wall at the nozzle");
    }

    /// Fails if a long-range flame outlives its emitter's capacity, or the
    /// afterburn starts at the tick's position rather than the drawn one.
    #[test]
    fn flames_fit_their_emitters_and_start_on_the_drawn_body() {
        let longest = straight_seconds(1000.0, 1000.0) + RISE_SECONDS.1;
        assert!(RATE * longest <= CAPACITY as f32, "{} flames, {CAPACITY} slots", RATE * longest);
        assert!(AFTERBURN_RATE * RISE_SECONDS.1 <= AFTERBURN_CAPACITY as f32);
        assert!(CORPSE_RATE * CORPSE_RISE_SECONDS.1 <= CORPSE_CAPACITY as f32);

        let boxes = Hitboxes {
            body: crate::common::hitbox::Box3 { center: Vec3::new(1.0, 0.9, 0.0), half_extents: Vec3::splat(0.4) },
            head: None,
        };
        let tick = PhysicsBody::at(Vec3::new(1.0, 0.9, 0.0));
        let drawn = Transform::from_xyz(0.9, 0.9, 0.0);
        assert_eq!(hull_middle(&drawn, &boxes, Some(&tick)), Vec3::new(0.9, 0.9, 0.0));
        assert_eq!(hull_middle(&drawn, &boxes, None), boxes.body.center);
    }

    /// Fails if a corpse's flames start off the middle of its bones, over half
    /// their spread, or with no room on a lone small piece.
    #[test]
    fn a_corpses_flames_start_round_its_bones() {
        let (center, half) = corpse_fire_box(Vec3::new(-0.9, 0.0, -0.1), Vec3::new(0.9, 0.2, 0.1));
        assert_eq!(center, Vec3::new(0.0, 0.1, 0.0));
        assert_eq!(half, Vec3::new(0.45, 0.05, 0.05));
        let (_, half) = corpse_fire_box(Vec3::ONE, Vec3::ONE);
        assert_eq!(half, Vec3::splat(CORPSE_LEAST_BOX));
    }

        /// Fails if a flame is not opaque and hot low in its middle, reaches the
    /// edge of its cell, is not hotter at the base than near the tip, or two
    /// flames are the same.
    #[test]
    fn every_flame_is_its_own_hot_at_the_base_and_stays_in_its_cell() {
        let n = FLAME_TEXELS as usize;
        let width = FLAME_GRID.x as usize * n;
        let rgba = flame_sheet(FLAME_TEXELS);
        assert_eq!(rgba.len(), width * FLAME_GRID.y as usize * n * 4);
        // Texels of one flame, `(x, y)` within its cell, as RGBA.
        let cell = |flame: usize| -> Vec<[u8; 4]> {
            let (column, row) = (flame % FLAME_GRID.x as usize, flame / FLAME_GRID.x as usize);
            (0..n * n)
                .map(|i| {
                    let at = ((row * n + i / n) * width + column * n + i % n) * 4;
                    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
                })
                .collect()
        };
        let cells: Vec<Vec<[u8; 4]>> = (0..(FLAME_GRID.x * FLAME_GRID.y) as usize).map(cell).collect();
        let column_heat = |texels: &[[u8; 4]], x: usize| -> u32 {
            (0..n).map(|y| texels[y * n + x]).filter(|t| t[3] > 128).map(|t| t[1] as u32).max().unwrap_or(0)
        };
        for (flame, texels) in cells.iter().enumerate() {
            let low_middle = texels[n / 2 * n + n / 4];
            assert!(low_middle[3] == 255 && low_middle[1] > 150, "flame {flame} is thin or cold low in its middle: {low_middle:?}");
            let edge = (0..n).flat_map(|i| [i, (n - 1) * n + i, i * n, i * n + n - 1]);
            assert!(edge.into_iter().all(|i| texels[i][3] == 0), "flame {flame} reaches its edge");
            assert!(column_heat(texels, n / 4) > column_heat(texels, n * 3 / 4), "flame {flame} is as hot at the tip");
            let covered = texels.iter().filter(|t| t[3] > 0).count();
            // Include the wrap back to frame zero. A cut to an unrelated
            // silhouette would replace a large fraction of the visible area.
            let next = &cells[(flame + 1) % cells.len()];
            let change: usize = texels.iter().zip(next).map(|(a, b)| a[3].abs_diff(b[3]) as usize).sum();
            assert!(change < covered * 255 / 5, "silhouette jumps after frame {flame}");
            let partial = texels.iter().filter(|t| t[3] > 0 && t[3] < 255).count();
            assert!(partial * 4 < covered, "flame {flame} is mostly blurred edge: {partial} of {covered}");
            for (other, theirs) in cells.iter().enumerate().skip(flame + 1) {
                assert_ne!(texels, theirs, "flames {flame} and {other} are the same");
            }
        }
    }

    /// Fails if the third-person nozzle ignores the body's turn or the weapon's
    /// place in its hands.
    #[test]
    fn the_nozzle_is_the_held_models_muzzle_in_the_world() {
        let body = Transform::from_xyz(1.0, 0.0, 0.0).with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        let held = HeldModel::with_muzzle(Vec3::new(0.0, 0.0, -0.5));
        let in_hand = WeaponInHand(Transform::from_xyz(0.2, 0.5, 0.0));
        let eye = Vec3::new(1.0, 0.7, 0.0);
        let at = nozzle(&body, eye, Some((&held, &in_hand)), false, None);
        // Turned a quarter left: -Z becomes -X, +X becomes -Z.
        assert!(at.abs_diff_eq(Vec3::new(0.5, 0.5, -0.2), 1.0e-5), "{at}");
        assert_eq!(nozzle(&body, eye, None, false, None), eye);
        assert_eq!(nozzle(&body, eye, Some((&held, &in_hand)), true, Some(Vec3::ONE)), Vec3::ONE);
    }
}

