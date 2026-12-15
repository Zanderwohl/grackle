use bevy::core_pipeline::tonemapping::Tonemapping;
use crate::common::keybind::{Action, Actions};
use bevy::camera::Hdr;
use bevy::input::mouse::MouseMotion;
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use bevy::time::Fixed;
use lightyear::prelude::input::native::ActionState;

use crate::common::render_layers;
use crate::common::damage::{Armor, Damageable, Died, PlayerId, DEFAULT_MAX_ARMOR};
use crate::game::death::Dying;
use crate::common::hitbox::Hitboxes;
use crate::common::movement_rules::MovementRules;
use crate::common::taunt::TauntTurning;
use crate::common::game_rules::ModeRules;
use crate::common::team::Team;
use crate::common::player_color::PlayerColor;
use crate::game::respawn::Identity;
use crate::common::class::{
    body_center_from_feet, Class, Stance, CLASS_HALF_EXTENTS, CROUCH_EYE_HEIGHT, TALLEST_CLASS_EYE_HEIGHT,
};
use crate::game::collision::{CollisionWorld, Touched};
use crate::common::player_loadouts::ChosenLoadout;
use crate::common::weapon::{Ammo, Equipped, Slot, WeaponCatalog, WeaponId};
use crate::game::loadout_choice::Outfit;
use crate::game::condition::Condition;
use crate::game::weapon::{AutoReload, Trigger};
use crate::common::world_surface::Fill;
use crate::tool::room::Room;

/// Half-extents of the body box: the tallest class, which spawn points are
/// checked against.
pub const PLAYER_HALF: Vec3 = CLASS_HALF_EXTENTS;
/// Meters per second. The gait reads speed off the ground covered, so this is
/// what makes it a walk.
pub const WALK_SPEED: f32 = 2.6;

/// Meters per second.
pub const SPRINT_SPEED: f32 = 7.0;
/// Meters per second.
const NOCLIP_SPEED: f32 = 10.0;

/// Meters per second. Wins over sprint.
pub const CROUCH_SPEED: f32 = 1.2;

/// Seconds for a full duck, down or up. A tap turns back partway rather than finishing.
pub const DUCK_SECONDS: f32 = 0.2;

/// The fastest a body goes on the ground under `rules` with the sprint key held, in meters per
/// second.
pub fn running_speed(rules: &MovementRules) -> f32 {
    if rules.sprint.sprints(true) { SPRINT_SPEED } else { WALK_SPEED }
}
const JUMP_SPEED: f32 = 7.0;

// Movement with momentum, as Quake and Source write it (`PM_Friction`,
// `PM_Accelerate`, `PM_AirAccelerate`), at Source's numbers — TF2's — turned
// from units into meters at 0.0254 m a unit.

/// Ground friction, per second: the fraction of speed lost each second above
/// [`STOP_SPEED`].
const FRICTION: f32 = 4.0;
/// Below this, meters per second, friction acts as if at this speed, so a
/// slow body stops in a moment rather than creeping on forever.
const STOP_SPEED: f32 = 2.54;
/// Per second, in multiples of the wished-for speed.
const GROUND_ACCELERATE: f32 = 10.0;
const AIR_ACCELERATE: f32 = 10.0;
/// How fast, meters per second, the keys alone push a body in the air along
/// any one direction. Small, so the air is mostly momentum — but measured
/// along the wish, so turning the view while strafing keeps adding speed
/// sideways to the motion: air strafing.
const AIR_WISH_SPEED: f32 = 0.76;
/// The steepest floor a body stands on, as the cosine of its tilt: about 45°,
/// Quake's number. Anything steeper is a wall that slopes, and is slid off.
pub const WALKABLE: f32 = 0.7;
/// The tallest ledge a body walks up rather than being stopped by: TF2's
/// eighteen units, a little over a stair.
pub const STEP_HEIGHT: f32 = 0.45;
/// An impulse carrying a body off its floor faster than this, meters per
/// second, launches it; slower, the floor keeps it. Quake's ten units.
const LAUNCH_SPEED: f32 = 0.25;
/// Seconds of no ground friction after a knockback.
const KNOCKBACK_SLIDE: f32 = 0.2;
/// Meters per second: rising no faster than this onto a walkable floor lands on it. Source's
/// `NON_JUMP_VELOCITY`, 140 units, so a jump into a slope still slides up it.
const LANDING_RISE: f32 = 3.56;
/// How far below its feet a body looks for a floor after each step. Has to
/// clear the collision skin, which is where a step leaves a body standing.
const GROUND_PROBE: f32 = 0.02;
const MOUSE_SENSITIVITY: f32 = 0.0022;
/// Short of straight up and down, so the view never flips over.
pub const PITCH_LIMIT: f32 = std::f32::consts::FRAC_PI_2 - 0.01;

/// The body. Its `Transform` is the center of the collision box, not the feet
/// or the eye; [`PLAYER_HALF`] is measured from here.
///
/// The required components are ones whose absence fails silently: a body
/// nobody can shoot, or one every weapon query skips. `Damageable` does not
/// require `Player` itself, since a crate has health too.
#[derive(Component, Debug, Clone, PartialEq, Reflect, Serialize, Deserialize)]
// `Transform` and `Visibility` because a replicated body is built by
// inserting components rather than through `spawn_player`, and without them
// its children have nothing to inherit.
#[require(Hitboxes, Damageable, Armor, Equipped, Ammo, Trigger, crate::game::sights::Sights, crate::game::spin::Spin, AutoReload, Inputs, Condition, Impulse, Transform, Visibility, crate::common::net::Networked, crate::game::sun_map::FineShadowCaster)]
pub struct Player {
    pub velocity: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// The normal of the floor under the body after the last step, if it is
    /// one it can stand on. Kept because the next step walks along it.
    pub ground: Option<Vec3>,
    /// The last step was stopped by something neither floor nor ceiling.
    /// A stopped move cannot be recovered from position alone; the animation
    /// layer reads this to tell running from running into a wall.
    pub against_wall: bool,
    /// A taunt held the body back from the aim, so it turns back at
    /// [`CATCH_UP_DEGREES_PER_SECOND`] rather than in one tick.
    pub catching_up: bool,
    /// Seconds left of no ground friction after a knockback, as Quake's
    /// knockback timer: a rocket at your feet would otherwise be mostly
    /// rubbed off before you left the floor.
    pub sliding: f32,
    /// How far down the body is, this step and the one before, to draw between.
    pub duck: Duck,
    pub duck_before: Duck,
    /// Standing eye height off the floor, meters: the rig's own where it states one. Written by
    /// `measure_eyes` and never changed by a step.
    pub eye: f32,
}

/// How far down a body is, moving at a steady rate toward what it asked for. The eye, the pose
/// and the head box follow it; the box only follows [`Stance`], which on the ground changes
/// when a duck finishes and in the air at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Reflect, Serialize, Deserialize)]
pub struct Duck {
    /// 0 standing to 1 crouched.
    pub amount: f32,
    /// Meters the drawn feet sit above the bottom of the box. A box that changes height in the
    /// air keeps its head, so the feet jump; this takes the jump out of the drawing and lets it
    /// catch up as the duck does.
    pub feet: f32,
}

impl Duck {
    pub fn lerp(self, to: Duck, t: f32) -> Duck {
        Duck { amount: self.amount.lerp(to.amount, t), feet: self.feet.lerp(to.feet, t) }
    }

    /// Where the rig's feet go, from the center of a body's box.
    pub fn feet_from_center(self, stance: Stance) -> f32 {
        self.feet - stance.half_extents().y
    }

    /// Where the eye is, from the center of a body's box, for a body whose standing eye is
    /// `eye` meters up. Crouched, it drops by the share the shared heights do.
    pub fn eye_from_center(self, stance: Stance, eye: f32) -> f32 {
        let crouched = eye * (CROUCH_EYE_HEIGHT / TALLEST_CLASS_EYE_HEIGHT);
        self.feet_from_center(stance) + eye.lerp(crouched, self.amount)
    }
}

/// Velocity, meters per second, to add to a body on its next step, and what
/// put it there. Written by explosions; [`step_player`] is the only thing that
/// takes it, so velocity keeps one writer.
///
/// Authority-only and never replicated: only the authority sets things off,
/// and it never rolls back, so taking it in the step replays nothing. A client
/// learns of its own launch through the replicated `Player.velocity`.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct Impulse(pub Vec3);

pub const CATCH_UP_DEGREES_PER_SECOND: f32 = 720.0;

impl Player {
    pub fn on_ground(&self) -> bool {
        self.ground.is_some()
    }

    /// Between the last two steps, as `interpolate_bodies` draws the box.
    pub fn drawn_duck(&self, overstep: f32) -> Duck {
        self.duck_before.lerp(self.duck, overstep)
    }
}

impl Default for Player {
    fn default() -> Self {
        Self {
            velocity: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            ground: None,
            against_wall: false,
            catching_up: false,
            sliding: 0.0,
            duck: Duck::default(),
            duck_before: Duck::default(),
            eye: TALLEST_CLASS_EYE_HEIGHT,
        }
    }
}

/// What one body is being asked to do this step.
///
/// A component, since a server steps every body from its own inputs in the
/// same tick. The step is a function of `(state, input, fixed dt)`, so a client
/// and a server fed the same values reach the same position. See "Three
/// clocks" in CLAUDE.md for how it is gathered and consumed.
#[derive(Component, Default, Debug, Clone, Copy, PartialEq, Reflect, Serialize, Deserialize)]
pub struct PlayerInput {
    /// Movement in the body's own frame: `x` right, `y` forward.
    pub movement: Vec2,
    /// Jump was held or pressed since the last tick consumed it.
    pub jump: bool,
    /// Held, not latched.
    pub sprint: bool,
    /// Asking to duck. [`Stance`] can disagree: a body under a low ceiling
    /// cannot stand up.
    pub crouch: bool,
    /// A weapon asked for since the last tick consumed it. By id, since a
    /// pickup can shift its place in the list.
    pub select: Option<WeaponId>,
    /// The trigger was pulled since the last tick consumed it. Latched, since
    /// a shot is an edge.
    pub attack: bool,
    /// The trigger is held now. Both this and `attack` are needed: a click
    /// made and released between two fixed steps was never held on any step.
    /// See [`pull_trigger`](crate::game::weapon::pull_trigger).
    pub attack_held: bool,
    /// The other trigger was pulled since the last tick consumed it.
    pub alt_attack: bool,
    /// The other trigger is held now.
    pub alt_attack_held: bool,
    /// A reload was asked for since the last tick consumed it.
    pub reload: bool,
    /// A debug key until there are rounds to lose.
    pub humiliate: bool,
    /// A taunt started or stopped since the last tick consumed it. Written by the taunt menu,
    /// which owns `G` and, while it is up, the digits.
    pub taunt: Option<crate::common::taunt::TauntRequest>,
    /// A debug key until there is a kill command.
    pub suicide: bool,
    /// As `suicide`, but the body is blown apart through the torso.
    pub explode: bool,
    /// Set this body alight with the flamethrower's afterburn, credited to itself.
    pub ignite: bool,
    /// As `suicide`, but the corpse loses its head as a headshot's does.
    pub behead: bool,
    /// Put this player's spray on the wall in front of them, or move it there.
    pub spray: bool,
    /// The sights are up while a scope's button is held, rather than each press raising or
    /// lowering them. A preference, but in the input so a replayed tick reads it as the server did.
    pub hold_sights: bool,
    /// Look direction about world Y, radians. An input because facing decides
    /// which way "forward" is, so a server needs it to reproduce movement.
    pub yaw: f32,
    /// Look direction up and down, radians, positive up. Tilts the head only;
    /// the run direction stays level.
    pub pitch: f32,
    /// Ticks before this input's tick that the client drew the others at, for
    /// [`crate::game::remote_time::Rewind`]; 0 is the present. An offset rather than a tick so it
    /// repeats and Lightyear's input compression applies.
    pub behind: u8,
}

impl PlayerInput {
    /// Drop what one tick consumes, keeping what is held: movement, sprint, crouch and aim.
    /// The latch after each tick, and the authority on a tick whose input never arrived, where
    /// Lightyear repeats the last input and would fire a press again.
    pub fn clear_presses(&mut self) {
        self.jump = false;
        self.attack = false;
        self.alt_attack = false;
        self.reload = false;
        self.humiliate = false;
        self.taunt = None;
        self.suicide = false;
        self.explode = false;
        self.ignite = false;
        self.behead = false;
        self.spray = false;
        self.select = None;
    }

    /// Let go of every control without forgetting where you were looking.
    ///
    /// A key held as the pause menu opens would otherwise stay held. Aim is
    /// kept because it is a position, not a key; zeroing it turns the view to
    /// face north. Lists the kept fields so a new one is classified on purpose.
    pub fn release_controls(&mut self) {
        *self = PlayerInput {
            yaw: self.yaw,
            pitch: self.pitch,
            hold_sights: self.hold_sights,
            ..PlayerInput::default()
        };
    }
}

/// What this machine's keyboard and mouse have said since the last tick.
///
/// A resource: a fact about this process's peripherals, not about a body.
/// [`gather_input`] fills it at frame rate; [`write_client_inputs`] empties it
/// into the body's [`Inputs`] once per tick, the only place an edge is
/// consumed. The step must not consume it: rollback replays a tick from the
/// same buffered input.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct InputLatch(pub PlayerInput);

/// Kept apart from the latch, which the pause menu clears, so the body ducks again once the menu
/// closes.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct CrouchToggled(pub bool);

/// The input component a body carries.
///
/// Lightyear's `ActionState` used directly as storage. A separate component
/// copied to and from it would have to be right about when it copies, and
/// rollback replays ticks out of order.
pub type Inputs = ActionState<PlayerInput>;

/// A body this process steps forward itself.
///
/// Read only by `step_player` and `work_the_sights`, the two predicted systems.
/// Everything else asks `has_authority`. Added by `spawn_player` (whoever spawns a body steps it)
/// and by `claim_our_own_body` on a client.
#[derive(Component, Default, Debug)]
pub struct Simulated;

/// The one body this machine is driving.
///
/// Everything reading a keyboard or mouse filters on this; `With<Player>`
/// would drive every body in the world.
#[derive(Component, Default, Debug)]
pub struct LocalPlayer;

/// The body a spectator is looking out of. Hidden from inside like our own,
/// and never alongside a [`LocalPlayer`].
#[derive(Component, Default, Debug)]
pub struct Watched;

/// A watched body whose view follows its aim exactly, rather than easing onto it: the weapon
/// editor's shooter, whose shots must leave from the middle of the view.
#[derive(Component, Default, Debug)]
pub struct UneasedAim;

/// The body the view is inside: ours, or the one a spectator watches.
pub type Viewed = Or<(With<LocalPlayer>, With<Watched>)>;

/// Where the body is at fixed-step boundaries, so rendering can draw between
///
/// Physics writes here and never to `Transform`; [`interpolate_bodies`] writes
/// `Transform` and never here.
#[derive(Component, Debug, Clone, Copy, PartialEq, Reflect, Serialize, Deserialize)]
pub struct PhysicsBody {
    pub previous: Vec3,
    pub current: Vec3,
}

impl PhysicsBody {
    pub fn at(position: Vec3) -> Self {
        Self { previous: position, current: position }
    }
}

/// The play camera. Its own entity, not a child of the body: see
/// [`place_camera`].
#[derive(Component)]
pub struct PlayerCamera;

/// Above the editor's four viewport cameras.
pub const PLAY_CAMERA_ORDER: isize = 100;

/// Whether the player is watching from inside their own head or behind it.
///
/// A resource: a property of this view, not of a body.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    #[default]
    FirstPerson,
    ThirdPerson,
}

/// The views picked with `F`, kept apart for our own body and a [`Watched`] one so a spectator's
/// choice does not carry into the next life. [`ViewMode`] is what is drawn, so a condition forcing
/// third person has nothing to put back.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewPreference {
    pub embodied: ViewMode,
    /// Third person by default, so a dead player can see they are watching somebody else.
    pub watching: ViewMode,
}

impl Default for ViewPreference {
    fn default() -> Self {
        Self { embodied: ViewMode::FirstPerson, watching: ViewMode::ThirdPerson }
    }
}

impl ViewPreference {
    pub fn both(view: ViewMode) -> Self {
        Self { embodied: view, watching: view }
    }

    pub fn of(&self, ours: bool) -> ViewMode {
        match ours {
            true => self.embodied,
            false => self.watching,
        }
    }

    fn of_mut(&mut self, ours: bool) -> &mut ViewMode {
        match ours {
            true => &mut self.embodied,
            false => &mut self.watching,
        }
    }
}

/// How far the camera has come out of the head: 0 at the eye, 1 where third
/// person puts it. [`ViewMode`] is third person whenever this is above zero,
/// so the body is drawn whenever the camera is not inside it.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraPull(pub f32);

/// Seconds for the camera to come all the way out of the head, or back in.
pub const CAMERA_PULL_SECONDS: f32 = 0.35;

impl CameraPull {
    /// Both views are worked out every frame, so a swing starts from where the
    /// unused one really is.
    pub fn place(self, first: Transform, third: Transform) -> Transform {
        let t = EaseFunction::SmoothStep.sample_clamped(self.0);
        Transform {
            translation: first.translation.lerp(third.translation, t),
            rotation: first.rotation.slerp(third.rotation, t),
            scale: Vec3::ONE,
        }
    }
}

impl ViewMode {
    /// Whether the player's own body is drawn. Other bodies always are.
    pub fn shows_own_body(&self) -> bool {
        matches!(self, ViewMode::ThirdPerson)
    }
}

/// How far behind the head the third-person camera sits.
const THIRD_PERSON_DISTANCE: f32 = 3.5;

/// The half-extent of the box the camera is swept as when looking for a wall.
/// Half-extent of the box the third-person camera is swept as, so it stops
/// in front of a wall.
pub(crate) const CAMERA_RADIUS: f32 = 0.15;

/// Which way a body faces when there is no spawn point to ask.
/// Only for [`fallback_spawn`]; a spawn point carries its own yaw.
pub const SPAWN_YAW: f32 = 0.0;

/// A place to stand and the way to face doing it, as the map gives it.
///
/// Kept together so the facing cannot be looked up from a different spawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spawn {
    /// Where the feet go.
    pub feet: Vec3,
    /// Heading in radians about world Y.
    pub yaw: f32,
    /// The team the map put it on, through a Mirror. `None` is anybody's.
    pub side: Option<Team>,
}

/// The spawn points a body actually fits in, feet-first.
///
/// A spawn point under a low ceiling is dropped rather than resolved by
/// shoving the body somewhere unintended.
pub fn usable_spawns(spawns: &[Spawn], world: &CollisionWorld) -> Vec<Spawn> {
    spawns
        .iter()
        .copied()
        .filter(|spawn| world.fits(body_center_from_feet(spawn.feet), PLAYER_HALF))
        .collect()
}

/// For a map with no usable spawn point: somewhere a body fits in the largest
/// room, a crude guess at the main space. A block may stand on a room's
/// middle, so each room is searched outward from it, then the next largest.
pub fn fallback_spawn(world: &CollisionWorld) -> Spawn {
    /// Meters between the floor points tried.
    const STEP: f32 = 0.5;
    /// Bounds the search on a map where nothing fits, which runs per respawn.
    const MOST_ROOMS: usize = 4;
    const MOST_POINTS: usize = 4096;

    let mut rooms: Vec<&Room> = world.volumes().iter().filter(|volume| volume.fill == Fill::Air).map(|volume| &volume.shape).collect();
    rooms.sort_by(|a, b| b.volume().total_cmp(&a.volume()));

    let fits = |feet: &Vec3| world.fits(body_center_from_feet(*feet), PLAYER_HALF);
    let found = rooms.iter().take(MOST_ROOMS).find_map(|room| {
        let middle = room.floor_point();
        let (min, max) = room.bounds();
        let (columns, rows) = (((max.x - min.x) / STEP) as i32, ((max.z - min.z) / STEP) as i32);
        let mut points: Vec<Vec3> = (0..=columns)
            .flat_map(|i| (0..=rows).map(move |j| Vec3::new(min.x + i as f32 * STEP, room.floor, min.z + j as f32 * STEP)))
            .collect();
        points.sort_by(|a, b| a.distance_squared(middle).total_cmp(&b.distance_squared(middle)));
        std::iter::once(middle).chain(points).take(MOST_POINTS).find(fits)
    });

    let feet = match (found, rooms.first()) {
        (Some(feet), _) => feet,
        (None, Some(room)) => {
            warn!("Nowhere in any room to stand; spawning in the middle of the largest");
            room.floor_point()
        }
        (None, None) => {
            warn!("No rooms on the map; spawning at the origin");
            Vec3::ZERO
        }
    };
    Spawn { feet, yaw: SPAWN_YAW, side: None }
}

/// The spawn's `feet` is its own position; the body is centered above it.
///
/// Does not mark the body [`LocalPlayer`]: a server spawns every player's body
/// and drives none, and whose body it is is answered by `enter_play` or
/// `claim_our_own_body`. It does mark it [`Simulated`].
#[allow(clippy::too_many_arguments)]
pub fn spawn_player(
    commands: &mut Commands,
    spawn: Spawn,
    who: &Identity,
    color: PlayerColor,
    class: Class,
    rules: &ModeRules,
    catalog: &WeaponCatalog,
    outfit: Outfit,
) -> Entity {
    let position = body_center_from_feet(spawn.feet);

    let loadout = catalog.loadout(class);
    let defaults = ChosenLoadout::default();
    let chosen = loadout
        .map(|loadout| loadout.resolve(outfit.chosen.unwrap_or(&defaults), |hat| outfit.hats.is_some_and(|hats| hats.has(hat))))
        .unwrap_or_default();
    // This decides what the body carries; a corpse's build is still read off
    // the rig.
    let (equipped, ammo) = match rules.loadout.as_deref() {
        Some(only) => catalog.starting_equipment(class, Some(only)),
        // In slot order, so the weapon in hand is the lowest slot's, as with the defaults.
        None => catalog.carrying(Slot::ALL.into_iter().filter_map(|slot| chosen.weapons.iter().find(|(at, _)| *at == slot).map(|(_, weapon)| *weapon))),
    };
    let health = catalog.health_of(class);
    let armor = loadout.and_then(|loadout| loadout.armor).unwrap_or(DEFAULT_MAX_ARMOR);

    let mut body = commands.spawn((
        Player { yaw: spawn.yaw, ..default() },
        class,
        Damageable::with_health(health),
        Armor::with_max(armor),
        equipped,
        ammo,
        // Whoever stands a body up steps it.
        Simulated,
        // Seeded, since the step copies aim off the input and a zero would
        // snap the body north on its first step.
        ActionState(PlayerInput { yaw: spawn.yaw, ..default() }),
        who.id,
        color,
        Stance::default(),
        PhysicsBody::at(position),
        Transform::from_translation(position).with_rotation(Quat::from_rotation_y(spawn.yaw)),
        Visibility::default(),
        Name::new("Player"),
    ));
    body.insert(crate::game::hat::Cosmetics::wearing(chosen.hat));
    if let Some(team) = who.team() {
        body.insert(team);
    }
    body.id()
}

/// The view, for the whole match: up before there is a body, since the team
/// picker comes first and is drawn through it, and kept across deaths.
pub fn spawn_the_view(mut commands: Commands, existing: Query<(), With<PlayerCamera>>) {
    if !existing.is_empty() {
        return;
    }
    commands.spawn((
        PlayerCamera,
        Camera3d::default(),
        Camera { order: PLAY_CAMERA_ORDER, ..default() },
        Hdr,
        Tonemapping::TonyMcMapface,
        Projection::Perspective(PerspectiveProjection {
            fov: our_field_of_view(None),
            ..default()
        }),
        RenderLayers::from_layers(&[render_layers::WORLD, render_layers::GIZMOS]),
        Transform::default(),
        Name::new("View"),
        children![crate::game::hud::hud_camera()],
    ));
}

/// Sets each body's standing eye from its rig, on the authority, and replication carries it.
/// Runs before the fixed loop, so a body's first shot already leaves its own eye.
pub fn measure_eyes(mut bodies: Query<(&crate::common::skeleton::Skeleton, &mut Player), Changed<crate::common::skeleton::Skeleton>>) {
    for (skeleton, mut player) in &mut bodies {
        let eye = skeleton.anatomy().eye.unwrap_or(TALLEST_CLASS_EYE_HEIGHT);
        if player.eye != eye {
            player.eye = eye;
        }
    }
}

/// Point the view where our new body is already looking.
///
/// The latch is what the view is aimed from and what the next tick sends, so a
/// latch left at zero would discard the spawn's facing. On `Added<LocalPlayer>`
/// to cover a new round, a respawn and a client being handed a body.
pub fn aim_the_view_at_our_body(
    mut latch: ResMut<InputLatch>,
    mut toggled: ResMut<CrouchToggled>,
    ours: Query<&Player, Added<LocalPlayer>>,
) {
    for body in &ours {
        latch.0.yaw = body.yaw;
        latch.0.pitch = body.pitch;
        toggled.0 = false;
    }
}

pub fn despawn_the_view(mut commands: Commands, cameras: Query<Entity, With<PlayerCamera>>) {
    for camera in &cameras {
        commands.entity(camera).despawn();
    }
}

/// Read the actions into [`InputLatch`], once per frame.
///
/// Runs before the fixed loop so a press reaches the same frame's steps.
pub fn gather_input(
    actions: Res<Actions>,
    settings: Option<Res<crate::common::player_settings::PlayerSettings>>,
    mut toggled: ResMut<CrouchToggled>,
    mut latch: ResMut<InputLatch>,
) {
    let access = settings.map(|settings| settings.accessibility).unwrap_or_default();
    let input = &mut latch.0;
    input.movement = Vec2::new(
        actions.axis(Action::MoveLeft, Action::MoveRight),
        actions.axis(Action::MoveBack, Action::MoveForward),
    );

    // Accumulated, so a press between two fixed steps survives the frames
    // either side.
    input.jump |= actions.pressed(Action::Jump);

    // The edge, not the state: one press is one shot.
    input.attack |= actions.just_pressed(Action::Fire);
    input.attack_held = actions.pressed(Action::Fire);
    input.alt_attack |= actions.just_pressed(Action::AltFire);
    input.alt_attack_held = actions.pressed(Action::AltFire);

    input.reload |= actions.just_pressed(Action::Reload);
    input.humiliate |= actions.just_pressed(Action::Humiliate);
    input.suicide |= actions.just_pressed(Action::Suicide);
    input.explode |= actions.just_pressed(Action::Explode);
    input.ignite |= actions.just_pressed(Action::Ignite);
    input.behead |= actions.just_pressed(Action::Behead);
    input.spray |= actions.just_pressed(Action::Spray);

    input.sprint = actions.pressed(Action::Sprint);
    input.crouch = match access.crouch_toggle {
        true => {
            toggled.0 ^= actions.just_pressed(Action::Crouch);
            toggled.0
        }
        false => {
            // So turning the toggle on again starts standing.
            if toggled.0 {
                toggled.0 = false;
            }
            actions.pressed(Action::Crouch)
        }
    };
    input.hold_sights = !access.sighting_toggle;
}

/// Read the mouse into the latch, once per frame.
///
/// Touches neither a body nor a camera, so a body's facing has one writer:
/// the step.
///
/// Not gated on the pause menu: a `MessageReader` keeps its cursor, so
/// skipped frames would apply all the motion at once on closing it.
pub fn gather_aim(
    mut motion: MessageReader<MouseMotion>,
    paused: Option<Res<crate::game::pause_menu::MouseHeld>>,
    catalog: Option<Res<crate::common::weapon::WeaponCatalog>>,
    rechamber: Option<Res<crate::game::sights::Rechamber>>,
    ours: Option<Single<(Entity, &crate::game::sights::Sights, &crate::common::weapon::Equipped), With<LocalPlayer>>>,
    mut latch: ResMut<InputLatch>,
) {
    // Drained first, so motion during a pause is discarded.
    let delta: Vec2 = motion.read().map(|event| event.delta).sum();
    if paused.is_some_and(|held| held.any()) || delta == Vec2::ZERO {
        return;
    }
    let scope = ours.zip(catalog).and_then(|(ours, catalog)| {
        let (body, sights, equipped) = *ours;
        crate::game::sights::shown(body, sights, equipped, &catalog, rechamber.as_deref()).scope
    });
    let sensitivity = MOUSE_SENSITIVITY * scope.map_or(1.0, |scope| scope.look_speed);
    let input = &mut latch.0;
    input.yaw -= delta.x * sensitivity;
    input.pitch = (input.pitch - delta.y * sensitivity).clamp(-PITCH_LIMIT, PITCH_LIMIT);
}

/// Empty the frame-rate latch into the local body's input for this tick.
///
/// The one place an edge is consumed. Level fields are carried across, since
/// they are re-read every frame. In `FixedPreUpdate`'s `WriteClientInputs` set
/// because what is written here is what Lightyear buffers and sends.
///
/// Edges are consumed with no body too, so a click made while dead does not
/// fire on respawning.
pub fn write_client_inputs(
    mut latch: ResMut<InputLatch>,
    fixed: Option<Res<Time<Fixed>>>,
    render: Option<ResMut<crate::game::remote_time::RenderTick>>,
    input: Option<Single<&mut Inputs, With<LocalPlayer>>>,
) {
    // A frame's ticks are sent together when it ends, so after a long frame its first ticks
    // reach a server that has already run them. A press goes to the frame's last tick, the one
    // furthest ahead of the server; the earlier ticks carry what is held and no press.
    let behind = render.map_or(0, |mut render| render.next_input_age());
    let more_ticks_follow = fixed.is_some_and(|fixed| fixed.overstep() >= fixed.timestep());
    if more_ticks_follow {
        if let Some(input) = input {
            let mut held = PlayerInput { yaw: crate::game::input_guard::wrap_yaw(latch.0.yaw), behind, ..latch.0 };
            held.clear_presses();
            input.into_inner().0 = held;
        }
        return;
    }
    if let Some(input) = input {
        // Wrapped as the server's input guard wraps it, so the yaw this body is predicted with
        // is the one the server steps it with. The latch is left whole: the taunt view measures
        // how far it moved between frames.
        let wrapped = PlayerInput { yaw: crate::game::input_guard::wrap_yaw(latch.0.yaw), behind, ..latch.0 };
        input.into_inner().0 = wrapped;
    }

    latch.0.clear_presses();
}

/// Turn every body to the yaw it is carrying.
///
/// Every body, our own included: the one writer of a body's rotation.
/// Hitboxes are built from `GlobalTransform`, so an unturned body is boxed
/// where it is not. A body the server moves is turned to the yaw buffered for the render tick.
pub fn face_bodies(mut bodies: Query<(&Player, &mut Transform, Option<&crate::game::remote_time::StateBuffer>)>) {
    for (player, mut transform, remote) in &mut bodies {
        let facing = Quat::from_rotation_y(crate::game::remote_time::drawn_yaw(player, remote));
        // Only when it differs, so a still body does not dirty its transform
        // and its children every frame.
        if transform.rotation != facing {
            transform.rotation = facing;
        }
    }
}

/// `F` toggles first and third person for the body on screen: ours, else the watched one. With no
/// body on screen (the death cam, a spectator camera, a spawn overlook) no view would change, so
/// it does nothing.
pub fn toggle_view(
    actions: Res<Actions>,
    viewed: Query<Has<LocalPlayer>, Viewed>,
    mut preference: ResMut<ViewPreference>,
) {
    if !actions.just_pressed(Action::ToggleView) {
        return;
    }
    let Ok(ours) = viewed.single() else { return };
    let view = preference.of_mut(ours);
    *view = match *view {
        ViewMode::FirstPerson => ViewMode::ThirdPerson,
        ViewMode::ThirdPerson => ViewMode::FirstPerson,
    };
}

/// Put the view at an eye, or out behind it as far as [`CameraPull`] says: our
/// body's, looking where the latch says, else the [`Watched`] one's, aimed as
/// that body aims but eased onto it (see [`WATCHED_EASE`]), else exactly at a
/// [`ThroughCamera`], else the [`DeathCam`]'s pivot, aimed by the latch.
///
/// Not a child of the body: its rotation comes from this machine's latch, so
/// looking around never waits on a round-trip.
///
/// Runs after `interpolate_bodies`; earlier, it sits a frame behind the body.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub fn place_camera(
    time: Res<Time>,
    mut eased: Local<Option<WatchedAim>>,
    pull: Res<CameraPull>,
    world: Res<CollisionWorld>,
    latch: Res<InputLatch>,
    death_cam: Option<Res<DeathCam>>,
    through: Option<Res<ThroughCamera>>,
    kill_cam: Option<Res<crate::game::kill_cam::KillCam>>,
    fixed: Res<Time<Fixed>>,
    taunt_view: Option<Res<crate::game::taunt_view::TauntView>>,
    body: Option<Single<(&Transform, &Stance, &Player, Option<&crate::game::correction::DrawnCorrection>), (With<LocalPlayer>, Without<PlayerCamera>)>>,
    watched: Option<Single<(Entity, &Transform, &Stance, &Player, Has<UneasedAim>, Option<&crate::game::remote_time::StateBuffer>), (With<Watched>, Without<LocalPlayer>, Without<PlayerCamera>)>>,
    mut cameras: Query<&mut Transform, With<PlayerCamera>>,
) {
    // Ducking lowers the eye and the third-person pivot with it.
    let eye = |transform: &Transform, stance: &Stance, player: &Player, correction: Option<&crate::game::correction::DrawnCorrection>, remote: Option<&crate::game::remote_time::StateBuffer>| {
        transform.translation
            + Vec3::Y
                * crate::game::remote_time::drawn_duck(player, fixed.overstep_fraction(), remote)
                    .corrected(correction)
                    .eye_from_center(crate::game::remote_time::drawn_stance(*stance, remote), player.eye)
    };
    // A taunt's swing turns the camera and not the aim the body follows.
    let swing = taunt_view.map_or(Vec2::ZERO, |view| view.offset());
    let ours = (latch.0.yaw + swing.x, latch.0.pitch + swing.y);
    // So watching the same body again starts on its aim rather than easing from the last time.
    if watched.is_none() || body.is_some() {
        *eased = None;
    }
    let (pivot, (yaw, pitch)) = match (body, watched, death_cam) {
        (Some(body), _, _) => {
            let (transform, stance, player, correction) = body.into_inner();
            (eye(transform, stance, player, correction, None), ours)
        }
        (None, Some(watched), _) => {
            let (whom, transform, stance, player, uneased, remote) = watched.into_inner();
            let (yaw, pitch) = (crate::game::remote_time::drawn_yaw(player, remote), crate::game::remote_time::drawn_pitch(player, remote));
            let aim = match uneased {
                true => (yaw, pitch),
                false => eased.get_or_insert(WatchedAim { whom, yaw, pitch }).ease(whom, yaw, pitch, time.delta_secs()),
            };
            (eye(transform, stance, player, None, remote), aim)
        }
        (None, None, _) if let Some(through) = through => {
            for mut camera in &mut cameras {
                camera.translation = through.translation;
                camera.rotation = through.rotation;
            }
            return;
        }
        (None, None, _) if let Some(placed) = kill_cam.and_then(|kill_cam| kill_cam.camera()) => {
            for mut camera in &mut cameras {
                camera.translation = placed.translation;
                camera.rotation = placed.rotation;
            }
            return;
        }
        (None, None, Some(dead)) => (dead.pivot, ours),
        (None, None, None) => return,
    };
    let aim = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch);

    let first = Transform::from_translation(pivot).with_rotation(aim);
    // In first person the third-person view has zero weight, so its sweep is skipped.
    let third = match pull.0 > 0.0 {
        true => Transform::from_translation(third_person_camera(pivot, aim, &world)).with_rotation(aim),
        false => first,
    };
    let placed = pull.place(first, third);
    for mut camera in &mut cameras {
        camera.translation = placed.translation;
        camera.rotation = placed.rotation;
    }
}

/// Seconds: the time constant the watched view eases onto its body's aim with. Turning steadily,
/// the view trails by the turn rate times this; a snap is 95% closed in three of it. A bot's aim
/// jumps a quarter turn in a tick, which read as a cut; a rate limit instead trails every snap by
/// a fixed time and leaves small jitter alone.
pub const WATCHED_EASE: f32 = 0.1;

/// Where the watched view is looking, eased in yaw and pitch rather than slerped, so a quick turn
/// never rolls the horizon.
#[derive(Clone, Copy, Debug)]
pub struct WatchedAim {
    whom: Entity,
    yaw: f32,
    pitch: f32,
}

impl WatchedAim {
    /// Eases toward `yaw` and `pitch` over `seconds`, and cuts straight there for a new body.
    fn ease(&mut self, whom: Entity, yaw: f32, pitch: f32, seconds: f32) -> (f32, f32) {
        if whom != self.whom {
            *self = WatchedAim { whom, yaw, pitch };
        }
        let share = 1.0 - (-seconds / WATCHED_EASE).exp();
        self.yaw += crate::common::rotation::wrap_angle(yaw - self.yaw) * share;
        self.pitch += (pitch - self.pitch) * share;
        (self.yaw, self.pitch)
    }
}

/// The view out of a spectator camera. Written only by
/// [`crate::game::spectate::look_through`].
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct ThroughCamera {
    pub translation: Vec3,
    pub rotation: Quat,
    /// Radians, vertical.
    pub fov: f32,
}

/// Radians, vertical: the player's own. Bevy measures it vertically, where Source's 90 is
/// horizontal at 4:3, so 90 here is wider than Source's.
pub fn our_field_of_view(settings: Option<&crate::common::player_settings::PlayerSettings>) -> f32 {
    let degrees = settings.map_or(crate::common::player_settings::DEFAULT_FIELD_OF_VIEW, |settings| settings.field_of_view);
    (degrees as f32).to_radians()
}

/// The one writer of the view's field of view. Derived every frame, so nothing
/// has to restore a width afterward.
///
/// A spectator camera's, else the viewed body's scope in first person, else the player's own.
pub fn widen_the_view(
    settings: Option<Res<crate::common::player_settings::PlayerSettings>>,
    through: Option<Res<ThroughCamera>>,
    view: Option<Res<ViewMode>>,
    catalog: Option<Res<crate::common::weapon::WeaponCatalog>>,
    rechamber: Option<Res<crate::game::sights::Rechamber>>,
    viewed: Query<(Entity, &crate::game::sights::Sights, &crate::common::weapon::Equipped), Viewed>,
    mut projections: Query<&mut Projection, With<PlayerCamera>>,
) {
    let scoped = || {
        if view.as_deref().is_none_or(|view| view.shows_own_body()) {
            return None;
        }
        let (body, sights, equipped) = viewed.single().ok()?;
        crate::game::sights::shown(body, sights, equipped, catalog.as_deref()?, rechamber.as_deref()).scope.map(|scope| scope.fov)
    };
    let fov = through
        .map(|through| through.fov)
        .or_else(scoped)
        .unwrap_or_else(|| our_field_of_view(settings.as_deref()));
    for mut projection in &mut projections {
        if let Projection::Perspective(perspective) = projection.as_ref()
            && perspective.fov != fov
            && let Projection::Perspective(perspective) = projection.as_mut()
        {
            perspective.fov = fov;
        }
    }
}

/// What the view orbits while we have no body. `decide_the_view` takes it
/// down when the next body arrives.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct DeathCam {
    /// Eased from the dying eye onto our corpse.
    pub pivot: Vec3,
    /// `None` leaves the pivot where the body died.
    pub whose: Option<PlayerId>,
}

/// Meters above the corpse's pelvis, so a body on the floor is looked down at.
const DEATH_CAM_LIFT: f32 = 0.6;

/// Per second. Also damps the ragdoll's tumbling, which shakes the camera.
const DEATH_CAM_FOLLOW_RATE: f32 = 6.0;

/// Removed on leaving Play, so a new round does not open on the last one's
/// death.
#[derive(Resource, Clone, Copy, Debug)]
pub struct OurLastBody {
    cam: DeathCam,
    /// A body gone without dying, at a disconnect or a round's end, is no death.
    died: bool,
}

impl OurLastBody {
    pub fn whose(&self) -> Option<PlayerId> {
        self.cam.whose
    }
}

/// Not on `Added<Dying>`: a frame longer than two ticks runs `Dying` and the
/// despawn before `Update` sees either. On a client `Died` and the despawn
/// arrive in either order.
pub fn start_the_death_cam(
    mut commands: Commands,
    mut deaths: MessageReader<Died>,
    last: Option<ResMut<OurLastBody>>,
    death_cam: Option<Res<DeathCam>>,
    ours: Option<Single<(&Transform, &Stance, &Player, Option<&PlayerId>, Has<Dying>), With<LocalPlayer>>>,
) {
    let seen = ours.map(|ours| {
        let (body, stance, player, id, dying) = ours.into_inner();
        let cam = DeathCam { pivot: body.translation + Vec3::Y * player.duck.eye_from_center(*stance, player.eye), whose: id.copied() };
        (cam, dying)
    });
    let mut last = match (last, seen) {
        (Some(mut last), Some((cam, dying))) => {
            last.cam = cam;
            last.died |= dying;
            last
        }
        (Some(last), None) => last,
        (None, Some((cam, dying))) => {
            commands.insert_resource(OurLastBody { cam, died: dying });
            return;
        }
        (None, None) => return,
    };
    let whose = last.cam.whose;
    if deaths.read().any(|death| whose.is_some() && death.victim_id == whose) {
        last.died = true;
    }
    if seen.is_none() && last.died && death_cam.is_none() {
        commands.insert_resource(last.cam);
        commands.remove_resource::<OurLastBody>();
    }
}

/// With no corpse of ours, the pivot stays where it is. During a kill cam, the corpse as the
/// replay draws it.
pub fn follow_our_corpse(
    time: Res<Time>,
    death_cam: Option<ResMut<DeathCam>>,
    kill_cam: Option<Res<crate::game::kill_cam::KillCam>>,
    corpses: Query<(&crate::game::ragdoll::Ragdoll, &crate::game::ragdoll::CorpseOf)>,
) {
    let Some(mut death_cam) = death_cam else { return };
    let Some(whose) = death_cam.whose else { return };
    let pelvis = match kill_cam.filter(|kill_cam| !kill_cam.spectating()) {
        Some(kill_cam) => kill_cam.corpse_at(kill_cam.view()),
        // Corpses outlive a respawn, so an earlier one of ours may still lie there.
        None => corpses
            .iter()
            .filter(|(_, of)| of.0 == whose)
            .min_by(|(a, _), (b, _)| a.age().total_cmp(&b.age()))
            .map(|(corpse, _)| corpse.pelvis()),
    };
    let Some(pelvis) = pelvis else { return };
    let target = pelvis + Vec3::Y * DEATH_CAM_LIFT;
    let t = 1.0 - (-DEATH_CAM_FOLLOW_RATE * time.delta_secs()).exp();
    death_cam.pivot = death_cam.pivot.lerp(target, t);
}

/// Where the third-person camera sits, in world space.
///
/// Behind the head along the view direction, pulled in short of anything
/// solid.
pub fn third_person_camera(pivot: Vec3, aim: Quat, world: &CollisionWorld) -> Vec3 {
    let wanted = pivot + aim * Vec3::Z * THIRD_PERSON_DISTANCE;
    world.travel(pivot, Vec3::splat(CAMERA_RADIUS), wanted - pivot)
}

/// Walk, fall, jump, and stop at walls — one fixed step.
///
/// The same inputs and `dt` must give the same answer on client and server.
#[allow(clippy::type_complexity)]
pub fn step_player(
    time: Res<Time>,
    world: Res<CollisionWorld>,
    rules: Res<MovementRules>,
    // Absent in tests that build no game; the same table on both ends, since
    // the server sends it.
    taunts: Option<Res<crate::common::taunt::Taunts>>,
    catalog: Option<Res<crate::common::weapon::WeaponCatalog>>,
    mut players: Query<
        (&mut Player, &mut PhysicsBody, &mut Stance, &Inputs, &Condition, &mut Impulse, Option<&crate::game::spin::Spin>),
        With<Simulated>,
    >,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }

    for (mut player_slot, mut body_slot, mut stance_slot, input, condition, mut impulse, spin) in &mut players {
        // Stepped on copies and written back only if different: all three are
        // replicated, and a still body would otherwise be resent every tick.
        let mut mover = Mover { player: player_slot.clone(), body: *body_slot, stance: *stance_slot };
        let kick = std::mem::take(&mut impulse.0);
        // Last tick's `Spin`, as `spin_the_barrels` runs after this, on both ends alike.
        let slowed = spin
            .zip(catalog.as_deref())
            .and_then(|(spin, catalog)| Some(catalog.get(spin.weapon?)?.rev?.slowed(spin.speed)))
            .unwrap_or(1.0);
        step(&mut mover, kick, input, condition, taunts.as_deref(), &world, &rules, slowed, dt);
        player_slot.set_if_neq(mover.player);
        body_slot.set_if_neq(mover.body);
        stance_slot.set_if_neq(mover.stance);
    }
}

/// What [`step`] moves: everything about a body that one tick changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Mover {
    pub player: Player,
    pub body: PhysicsBody,
    pub stance: Stance,
}

/// One body's tick, as [`step_player`] runs it, for anything that needs to know where an input
/// takes a body without a world to run it in: a bot's planning, or the nav bake's jump links.
/// `kick` is the knockback taken this tick; `slowed` multiplies the move speed, as spinning
/// barrels do.
#[allow(clippy::too_many_arguments)]
pub fn step(
    mover: &mut Mover,
    kick: Vec3,
    input: &PlayerInput,
    condition: &Condition,
    taunts: Option<&crate::common::taunt::Taunts>,
    world: &CollisionWorld,
    rules: &MovementRules,
    slowed: f32,
    dt: f32,
) {
    let Mover { player, body, stance } = mover;
    player.sliding = (player.sliding - dt).max(0.0);
    if kick != Vec3::ZERO {
        player.velocity += kick;
        player.sliding = KNOCKBACK_SLIDE;
        // Off the floor here, or the walk below lays the kick flat along
        // it and the ground snap puts the body straight back.
        if player.ground.is_some_and(|floor| player.velocity.dot(floor) > LAUNCH_SPEED) {
            player.ground = None;
        }
    }

    let walking = player.ground.is_some();

    // Read, never taken: `write_client_inputs` already consumed the edge,
    // and rollback replays this input.
    let jump = input.jump;

    // The view is aimed from the latch and never held back. Movement below
    // is from the body's yaw, so a held body walks the way it faces.
    let turning = condition.turning(taunts);
    let aim = (input.yaw, input.pitch);
    (player.yaw, player.pitch) = match turning {
        TauntTurning::Free if player.catching_up => TauntTurning::AtMost(CATCH_UP_DEGREES_PER_SECOND),
        turning => turning,
    }
    .follow((player.yaw, player.pitch), aim, dt);
    player.catching_up = match turning {
        TauntTurning::Free => (player.yaw, player.pitch) != aim,
        _ => true,
    };
    // Before the duck, which asks the walls whether the box may stand up.
    if condition.noclip {
        fly(player, body, input, dt);
        return;
    }
    let crouch = input.crouch && condition.may_crouch();
    duck(player, stance, body, crouch, world, dt);
    let half = stance.half_extents();
    let wish = Vec3::new(input.movement.x, 0.0, -input.movement.y).normalize_or_zero();
    let wish = Quat::from_rotation_y(player.yaw) * wish;
    let wishing = wish != Vec3::ZERO;

    // The animation measures ground covered; it is never told which speed.
    let speed = if rules.sprint.sprints(input.sprint) { SPRINT_SPEED } else { WALK_SPEED };
    let speed = if *stance == Stance::Crouched { CROUCH_SPEED } else { speed.lerp(CROUCH_SPEED, player.duck.amount) };
    // A replicated, unpredicted `Condition`: the tick a taunt starts or
    // stops is a rollback, which is correct and rare.
    let speed = speed * condition.speed_factor(taunts) * slowed;
    let speed = if wishing { speed } else { 0.0 };

    // A held jump re-fires on landing, so chaining jumps needs no fresh
    // press. The tick that jumps feels no friction, so a hop chained on
    // landing keeps its speed: bunny hopping. On the ground velocity
    // follows the floor and gravity does nothing, so a walkable slope is
    // walked up and down and not slid down when standing still.
    let jumped = player.on_ground() && jump;
    player.velocity = match player.ground {
        Some(floor) => {
            let along_floor = (wish - floor * wish.dot(floor)).normalize_or_zero();
            let coasting = if jump || player.sliding > 0.0 { player.velocity } else { friction(player.velocity, dt) };
            let moving = accelerate(coasting, along_floor, speed, speed, GROUND_ACCELERATE, dt);
            if jump { Vec3::new(moving.x, JUMP_SPEED, moving.z) } else { onto_floor(moving, floor) }
        }
        None => {
            let moving = accelerate(player.velocity, wish, speed, speed.min(AIR_WISH_SPEED), AIR_ACCELERATE, dt);
            Vec3::new(moving.x, player.velocity.y + rules.fall() * dt, moving.z)
        }
    };

    // A room edited mid-match can enclose a body that crossed nothing,
    // which a sweep cannot see.
    let start = world.depenetrate(body.current, half);
    let delta = player.velocity * dt;
    let (mut position, mut touched) = world.slide(start, half, delta);

    // A stair is a wall too low to be one. Taken only if it gets further,
    // so pressing into a real wall does not hop on the spot.
    let walled = |touched: &Touched| touched.iter().any(|n| n.y.abs() < WALKABLE);
    if player.on_ground() && !jumped && walled(&touched) {
        if let Some((stepped, over)) = world.step_up(start, half, delta, STEP_HEIGHT, WALKABLE) {
            let level = |p: Vec3| Vec2::new(p.x - start.x, p.z - start.z).length();
            if level(stepped) > level(position) + 1.0e-4 {
                (position, touched) = (stepped, over);
            }
        }
    }

    player.velocity = touched.clip(player.velocity);
    player.against_wall = walled(&touched);
    // Settled onto a floor found within the probe, so a body that ended a
    // fall just short of one does not stand on air.
    // A slope met in the air clips the move to run up it; counted as rising, the body would never
    // probe and would creep up the slope at air speed.
    let landed = touched.iter().any(|n| n.y >= WALKABLE) && player.velocity.y <= LANDING_RISE;
    let rising = jumped || (player.ground.is_none() && player.velocity.y > 0.0 && !landed);
    // Held to a floor up to a step below, as Source's `StayOnGround` does: over a ramp's crest a
    // running body moves further from the floor in a tick than `GROUND_PROBE` reaches.
    let reach = if walking && !jumped { STEP_HEIGHT } else { GROUND_PROBE };
    let ground = (!rising).then(|| world.ground(position, half, reach, WALKABLE)).flatten();
    if let Some((resting, floor)) = ground {
        position = resting;
        // A landing settled by the probe touched nothing in the slide, so
        // the fall is taken off here; left in, the next tick would turn
        // it into speed along the floor.
        let into = player.velocity.dot(floor);
        if into < 0.0 {
            player.velocity -= floor * into;
        }
    }
    player.ground = ground.map(|(_, normal)| normal);

    body.previous = body.current;
    body.current = position;
}

/// Noclip ignores collision, gravity and knockback, and stops when the keys are let go.
fn fly(player: &mut Player, body: &mut PhysicsBody, input: &PlayerInput, dt: f32) {
    let wish = Vec3::new(input.movement.x, 0.0, -input.movement.y).normalize_or_zero();
    let aim = Quat::from_euler(EulerRot::YXZ, player.yaw, player.pitch, 0.0);
    player.velocity = aim * wish * NOCLIP_SPEED;
    (player.ground, player.against_wall, player.sliding) = (None, false, 0.0);
    body.previous = body.current;
    body.current += player.velocity * dt;
}

/// Slow down, by [`FRICTION`] scaled by horizontal speed — a slope's rise is
/// not speed to be rubbed off — applied to the whole of it.
fn friction(velocity: Vec3, dt: f32) -> Vec3 {
    let speed = Vec2::new(velocity.x, velocity.z).length();
    if speed < 1.0e-3 {
        return Vec3::ZERO;
    }
    let drop = speed.max(STOP_SPEED) * FRICTION * dt;
    velocity * ((speed - drop).max(0.0) / speed)
}

/// Push along `direction` until the speed *along it* reaches `cap`, at most
/// `rate × wish_speed` per second. Speed along other directions is neither
/// added to nor taken away, which is what lets momentum carry and what makes
/// air strafing: past `cap` in one direction, a direction at right angles to
/// the motion still has all of `cap` to give.
fn accelerate(velocity: Vec3, direction: Vec3, wish_speed: f32, cap: f32, rate: f32, dt: f32) -> Vec3 {
    let short = cap - velocity.dot(direction);
    if short <= 0.0 {
        return velocity;
    }
    velocity + direction * (rate * wish_speed * dt).min(short)
}

/// Along the floor at the same speed, as Quake does: a slope neither slows a
/// body walking up it nor speeds one walking down.
fn onto_floor(velocity: Vec3, floor: Vec3) -> Vec3 {
    let speed = velocity.length();
    (velocity - floor * velocity.dot(floor)).normalize_or_zero() * speed
}

/// Move the duck a step toward `wants_crouch`, and change the box when it is time.
///
/// On the ground the box changes when the duck finishes, keeping the feet, and standing up goes
/// only as far as there is room to finish. In the air it changes at once, keeping the head and
/// lifting the feet, which is the crouch-jump; the drawn feet catch up at the duck's rate.
fn duck(player: &mut Player, stance: &mut Stance, body: &mut PhysicsBody, wants_crouch: bool, world: &CollisionWorld, dt: f32) {
    player.duck_before = player.duck;
    let shift = Stance::center_shift();
    let change = |stance: &mut Stance, body: &mut PhysicsBody, to: Stance, center: f32| {
        // Both ends, so the change is not drawn as a slide.
        body.current.y += center;
        body.previous.y += center;
        *stance = to;
    };
    let fits_standing = |center: Vec3| world.fits(center, Stance::Standing.half_extents());

    if !player.on_ground() {
        match (wants_crouch, *stance) {
            // Both ends of the duck as of the box, or the frame drawn between them has the feet
            // where neither step put them.
            (true, Stance::Standing) => {
                change(stance, body, Stance::Crouched, shift);
                player.duck.feet -= 2.0 * shift;
                player.duck_before.feet -= 2.0 * shift;
            }
            (false, Stance::Crouched) if fits_standing(body.current - Vec3::Y * shift) => {
                change(stance, body, Stance::Standing, -shift);
                player.duck.feet += 2.0 * shift;
                player.duck_before.feet += 2.0 * shift;
            }
            _ => {}
        }
    }

    let rate = dt / DUCK_SECONDS;
    let on_ground = player.on_ground();
    let down = if on_ground { wants_crouch } else { *stance == Stance::Crouched };
    let amount = &mut player.duck.amount;
    if down {
        *amount = (*amount + rate).min(1.0);
    } else if *stance == Stance::Standing || !on_ground || fits_standing(body.current + Vec3::Y * shift) {
        *amount = (*amount - rate).max(0.0);
    }
    if player.on_ground() {
        match *stance {
            Stance::Standing if player.duck.amount >= 1.0 => change(stance, body, Stance::Crouched, -shift),
            Stance::Crouched if player.duck.amount <= 0.0 => change(stance, body, Stance::Standing, shift),
            _ => {}
        }
    }
    let feet = &mut player.duck.feet;
    *feet = feet.signum() * (feet.abs() - 2.0 * shift * rate).max(0.0);
}

/// Draw a body this process steps between its last two fixed positions, and one the server moves
/// where its buffered states put it at the render tick ([`crate::game::remote_time`]).
///
/// `overstep_fraction` is how far the clock has run past the latest step.
/// Rotation is [`face_bodies`]'s. A rollback's correction is added here and nowhere in the step;
/// see [`crate::game::correction`].
pub fn interpolate_bodies(
    fixed: Res<Time<Fixed>>,
    mut bodies: Query<(&PhysicsBody, &mut Transform, Option<&crate::game::correction::DrawnCorrection>, Option<&crate::game::remote_time::StateBuffer>)>,
) {
    let alpha = fixed.overstep_fraction();
    for (body, mut transform, correction, remote) in &mut bodies {
        let drawn = match remote.and_then(crate::game::remote_time::StateBuffer::drawn) {
            Some(remote) => remote.position,
            None => body.previous.lerp(body.current, alpha) + correction.map_or(Vec3::ZERO, |correction| correction.position),
        };
        // Assigned only when it differs, as in `face_bodies`: a body standing
        // still lerps between two equal points to the same place every frame,
        // and a written transform re-propagates every bone mesh hanging off it.
        if transform.translation != drawn {
            transform.translation = drawn;
        }
    }
}

#[cfg(test)]
mod watched_aim_tests {
    use super::*;

    /// Breaks if the watched view snaps with the body, never arrives, turns the long way round,
    /// or swings across from the last body watched instead of cutting.
    #[test]
    fn the_watched_view_eases_onto_its_aim_and_cuts_to_a_new_body() {
        let (one, two) = (Entity::from_raw_u32(1).unwrap(), Entity::from_raw_u32(2).unwrap());
        let mut aim = WatchedAim { whom: one, yaw: 3.0, pitch: 0.0 };
        let (yaw, _) = aim.ease(one, -3.0, 0.0, WATCHED_EASE);
        // From 3 to -3 the short way is up through pi, not down through zero.
        assert!(yaw > 3.0, "turned the long way round: {yaw}");
        let gap = std::f32::consts::TAU - 6.0;
        assert!((yaw - 3.0 - gap * (1.0 - (-1.0f32).exp())).abs() < 1e-4, "one time constant did not close 63% of the turn");
        for _ in 0..100 {
            aim.ease(one, -3.0, 0.5, WATCHED_EASE);
        }
        let (yaw, pitch) = aim.ease(one, -3.0, 0.5, WATCHED_EASE);
        assert!((yaw.rem_euclid(std::f32::consts::TAU) - (-3.0f32).rem_euclid(std::f32::consts::TAU)).abs() < 1e-3 && (pitch - 0.5).abs() < 1e-3);
        assert_eq!(aim.ease(two, 1.0, -0.2, 0.0), (1.0, -0.2), "swung across to a new body");
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    /// Breaks if a press goes to a frame's first tick, which a server has already run after a
    /// long frame, or to more than one tick.
    #[test]
    fn a_press_goes_to_the_last_tick_of_its_frame() {
        let mut world = World::new();
        world.insert_resource(InputLatch(PlayerInput { attack: true, sprint: true, ..default() }));
        world.insert_resource(Time::<Fixed>::from_hz(64.0));
        let body = world.spawn((LocalPlayer, Inputs::default())).id();
        let step = world.resource::<Time<Fixed>>().timestep();
        let mut render = crate::game::remote_time::RenderTick::default();
        render.advance(Some(lightyear::prelude::Tick(92)), 0.0);
        render.measure_behind(100.0);
        world.insert_resource(render);
        let mut fired = Vec::new();
        // Three ticks in one frame: the overstep left as each runs is two steps, one, none.
        for left in [2, 1, 0] {
            let mut fixed = world.resource_mut::<Time<Fixed>>();
            let overstep = fixed.overstep();
            fixed.discard_overstep(overstep);
            fixed.accumulate_overstep(step * left);
            world.run_system_once(write_client_inputs).unwrap();
            let input = world.get::<Inputs>(body).unwrap().0;
            assert!(input.sprint, "what is held was dropped on a tick");
            assert_eq!(input.behind, 12 - left as u8, "each tick must refer to the same drawing");
            fired.push(input.attack);
        }
        assert_eq!(fired, [false, false, true]);
        assert!(!world.resource::<InputLatch>().0.attack, "the press outlived its frame");
    }

    use crate::tool::room::Room;

    /// Breaks if a spectator camera's width outlives looking through it.
    #[test]
    fn the_view_is_as_wide_as_what_it_looks_out_of() {
        use crate::common::player_settings::PlayerSettings;
        let mut world = World::new();
        world.insert_resource(PlayerSettings { field_of_view: 100, ..default() });
        let view = world.spawn((PlayerCamera, Projection::Perspective(PerspectiveProjection::default()))).id();
        let fov = |world: &mut World| {
            world.run_system_once(widen_the_view).unwrap();
            match world.get::<Projection>(view).unwrap() {
                Projection::Perspective(perspective) => perspective.fov,
                _ => unreachable!(),
            }
        };
        assert!((fov(&mut world) - 100f32.to_radians()).abs() < 1e-6, "our own setting was not used");

        world.insert_resource(ThroughCamera { translation: Vec3::ZERO, rotation: Quat::IDENTITY, fov: 0.5 });
        assert_eq!(fov(&mut world), 0.5, "the camera's width was not used");

        world.remove_resource::<ThroughCamera>();
        assert!((fov(&mut world) - 100f32.to_radians()).abs() < 1e-6, "the camera's width stayed on");
    }

    /// Breaks if the fallback stands a body in the room's middle whatever is
    /// there.
    #[test]
    fn the_fallback_spawn_steps_off_a_block_in_the_middle() {
        use crate::common::world_surface::Volume;
        let mut world = CollisionWorld::default();
        world.rebuild_volumes(&[
            Volume::air(Room::new(Vec3::new(-2.0, 0.0, -2.0), Vec3::new(2.0, 3.0, 2.0))),
            Volume::air(Room::new(Vec3::new(-10.0, 0.0, -10.0), Vec3::new(10.0, 3.0, 10.0))),
            Volume::solid(Room::new(Vec3::new(-4.0, 0.0, -4.0), Vec3::new(4.0, 3.0, 4.0))),
        ]);
        let spawn = fallback_spawn(&world);
        assert!(world.fits(body_center_from_feet(spawn.feet), PLAYER_HALF), "stood at {}", spawn.feet);
        assert!(spawn.feet.x.abs().max(spawn.feet.z.abs()) < 5.0, "went further than the block's edge: {}", spawn.feet);
    }

    fn a_death(id: PlayerId) -> crate::common::damage::Died {
        crate::common::damage::Died {
            victim: Entity::PLACEHOLDER,
            victim_name: None,
            victim_id: Some(id),
            killer: crate::common::damage::DamageSource::World,
            assist: None,
            at: Vec3::ZERO,
            cause: Default::default(),
            killer_health: None,
            rand: 0,
        }
    }

    const TICK: f32 = 1.0 / crate::constants::TICK_HZ as f32;

    fn run_on_the_ground(mut velocity: Vec3, direction: Vec3, ticks: usize) -> Vec3 {
        let speed = if direction == Vec3::ZERO { 0.0 } else { SPRINT_SPEED };
        for _ in 0..ticks {
            velocity = accelerate(friction(velocity, TICK), direction, speed, speed, GROUND_ACCELERATE, TICK);
        }
        velocity
    }

    #[test]
    fn a_run_builds_to_its_top_speed_and_no_further() {
        let early = run_on_the_ground(Vec3::ZERO, Vec3::NEG_Z, 3);
        assert!(early.length() < SPRINT_SPEED * 0.5, "at {early} after three ticks: no momentum");
        let later = run_on_the_ground(Vec3::ZERO, Vec3::NEG_Z, crate::constants::TICK_HZ as usize);
        assert!((later.length() - SPRINT_SPEED).abs() < 1e-3, "a second's run settled at {later}");
    }

    #[test]
    fn letting_go_coasts_and_then_stops() {
        let running = Vec3::NEG_Z * SPRINT_SPEED;
        let coasting = run_on_the_ground(running, Vec3::ZERO, 4);
        assert!(coasting.length() > SPRINT_SPEED * 0.5, "stopped dead at {coasting}");
        let stopped = run_on_the_ground(running, Vec3::ZERO, crate::constants::TICK_HZ as usize);
        assert_eq!(stopped, Vec3::ZERO, "still moving a second after letting go");
    }

    #[test]
    fn the_air_keeps_momentum_and_strafing_through_a_turn_adds_to_it() {
        let flying = Vec3::NEG_Z * SPRINT_SPEED;
        let air = |v: Vec3, wish: Vec3| accelerate(v, wish, SPRINT_SPEED, SPRINT_SPEED.min(AIR_WISH_SPEED), AIR_ACCELERATE, TICK);

        assert_eq!(air(flying, Vec3::ZERO), flying, "the air slowed a body with no keys down");
        let backpedal = air(flying, Vec3::Z);
        assert!(backpedal.length() < SPRINT_SPEED, "backpedaling in the air did nothing");

        // Holding a strafe key and turning with the motion: the wish stays at
        // right angles to where the body is going.
        let mut v = flying;
        for _ in 0..crate::constants::TICK_HZ as usize {
            let sideways = Vec3::Y.cross(v).normalize();
            v = air(v, sideways);
        }
        assert!(v.length() > SPRINT_SPEED * 1.2, "a second's air strafe reached only {}", v.length());
    }

    /// Breaks if the system stops being a thin wrapper round `step`: the nav bake and bots would
    /// then plan with physics the game does not run.
    #[test]
    fn the_system_and_the_pure_step_move_a_body_alike() {
        let start = body_center_from_feet(Vec3::new(0.0, 0.0, 5.0));
        let input = PlayerInput { movement: Vec2::Y, jump: true, yaw: 0.3, ..default() };
        let kick = Vec3::new(2.0, 4.0, 0.0);

        let mut world = World::new();
        world.insert_resource(open_room());
        world.insert_resource(MovementRules::default());
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_secs_f32(TICK));
        world.insert_resource(time);
        let body = world
            .spawn((Player::default(), PhysicsBody::at(start), Stance::Standing, ActionState(input.clone()), Impulse(kick), Simulated))
            .id();

        let collision = open_room();
        let rules = MovementRules::default();
        let mut mover = Mover { player: Player::default(), body: PhysicsBody::at(start), stance: Stance::Standing };
        for tick in 0..40 {
            world.run_system_once(step_player).unwrap();
            step(&mut mover, if tick == 0 { kick } else { Vec3::ZERO }, &input, &Condition::default(), None, &collision, &rules, 1.0, TICK);
        }

        assert_eq!(world.get::<Player>(body).unwrap(), &mover.player);
        assert_eq!(world.get::<PhysicsBody>(body).unwrap(), &mover.body);
        assert!(mover.body.current.distance(start) > 1.0, "the body never went anywhere");
    }

    /// Fails if a body whose barrels turn walks at full speed, or one whose barrels are still is
    /// slowed.
    #[test]
    fn spinning_barrels_slow_the_walk() {
        use crate::common::weapon::{RevSpec, Weapon, WeaponCatalog};
        use crate::game::spin::Spin;
        let mut weapon = Weapon::bare("minigun", None);
        weapon.rev = Some(RevSpec { walk: 0.5, ..default() });
        let id = weapon.id;
        let mut catalog = WeaponCatalog::default();
        catalog.insert(weapon);
        let start = body_center_from_feet(Vec3::new(0.0, 0.0, 5.0));
        let walked = |speed: f32| {
            let mut world = World::new();
            world.insert_resource(open_room());
            world.insert_resource(MovementRules::default());
            world.insert_resource(catalog.clone());
            let mut time = Time::<()>::default();
            time.advance_by(std::time::Duration::from_secs_f32(TICK));
            world.insert_resource(time);
            let input = PlayerInput { movement: Vec2::Y, ..default() };
            let spin = Spin { weapon: Some(id), speed, revved: 0.0 };
            let body = world
                .spawn((Player { ground: Some(Vec3::Y), ..default() }, PhysicsBody::at(start), Stance::Standing, ActionState(input), Impulse::default(), Simulated, spin))
                .id();
            for _ in 0..64 {
                world.run_system_once(step_player).unwrap();
            }
            world.get::<PhysicsBody>(body).unwrap().current.distance(start)
        };
        let (still, turning) = (walked(0.0), walked(0.1));
        assert!((turning / still - 0.5).abs() < 0.05, "still {still} m, turning {turning} m");
    }

    /// Breaks if a body meeting a slope in the air is counted as rising, and so creeps up it.
    #[test]
    fn a_jump_onto_a_ramp_lands_on_it_at_speed() {
        let mut collision = open_room();
        let rise = 5.0 * 30f32.to_radians().tan();
        let (a, b) = (Vec3::new(0.0, 0.0, -5.0), Vec3::new(0.0, 0.0, 5.0));
        let (c, d) = (Vec3::new(5.0, rise, 5.0), Vec3::new(5.0, rise, -5.0));
        collision.add_hulls([crate::game::collision::Hull::triangle(a, b, c), crate::game::collision::Hull::triangle(a, c, d)]);
        let rules = MovementRules::default();
        let start = Mover { player: Player { ground: Some(Vec3::Y), ..default() }, body: PhysicsBody::at(body_center_from_feet(Vec3::new(-3.0, 0.0, 0.0))), stance: Stance::Standing };
        // Jumped from the floor, meeting the slope falling and rising; and jumped from the slope.
        for jump_at in [16, 26, 45] {
            let mut mover = start.clone();
            let (mut landed, mut checked) = (None, false);
            for tick in 0..jump_at + 64 {
                let input = PlayerInput { movement: Vec2::Y, jump: tick == jump_at, yaw: -std::f32::consts::FRAC_PI_2, sprint: true, ..default() };
                step(&mut mover, Vec3::ZERO, &input, &Condition::default(), None, &collision, &rules, 1.0, TICK);
                if tick > jump_at && landed.is_none() && mover.player.on_ground() {
                    landed = Some(tick);
                }
                if landed.is_some_and(|at| tick == at + 16) {
                    let v = mover.player.velocity;
                    assert!(mover.player.on_ground(), "jumped at tick {jump_at}, left the slope again");
                    assert!(Vec2::new(v.x, v.z).length() > 5.0, "jumped at tick {jump_at}, creeping at {v}");
                    checked = true;
                }
            }
            assert!(landed.is_some(), "jumped at tick {jump_at} and never landed: {mover:?}");
            assert!(checked, "jumped at tick {jump_at}, landed too late to check: {landed:?}");
        }
    }

    /// Breaks if a body running over a ramp's crest leaves the floor. Without the snap the 2 m ramp
    /// does so at its downward crest and the 3.3 m ramp at its upward one.
    #[test]
    fn a_body_runs_over_a_ramps_crest_without_leaving_the_floor() {
        use crate::game::collision::Hull;
        let (up_foot, top_start, top_end, down_foot) = (-8.0, -4.0, 0.0, 4.0);
        let corner = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
        for rise in [2.0, 3.3] {
            let mut collision = open_room();
            collision.add_hulls([
                Hull::triangle(corner(up_foot, 0.0, -5.0), corner(up_foot, 0.0, 5.0), corner(top_start, rise, 5.0)),
                Hull::triangle(corner(up_foot, 0.0, -5.0), corner(top_start, rise, 5.0), corner(top_start, rise, -5.0)),
                Hull::cuboid(corner(top_start, 0.0, -5.0), corner(top_end, rise, 5.0)),
                Hull::triangle(corner(top_end, rise, -5.0), corner(top_end, rise, 5.0), corner(down_foot, 0.0, 5.0)),
                Hull::triangle(corner(top_end, rise, -5.0), corner(down_foot, 0.0, 5.0), corner(down_foot, 0.0, -5.0)),
            ]);
            let rules = MovementRules::default();
            let mut mover = Mover { player: Player { ground: Some(Vec3::Y), ..default() }, body: PhysicsBody::at(body_center_from_feet(Vec3::new(-9.5, 0.0, 0.0))), stance: Stance::Standing };
            let input = PlayerInput { movement: Vec2::Y, yaw: -std::f32::consts::FRAC_PI_2, sprint: true, ..default() };
            let floor_at = |x: f32| if x < up_foot { 0.0 } else if x < top_start { rise * (x - up_foot) / (top_start - up_foot) } else if x < top_end { rise } else if x < down_foot { rise * (down_foot - x) / (down_foot - top_end) } else { 0.0 };
            let half = Stance::Standing.half_extents().x;
            let mut highest_off = 0.0f32;
            for _ in 0..(3.0 / TICK) as usize {
                step(&mut mover, Vec3::ZERO, &input, &Condition::default(), None, &collision, &rules, 1.0, TICK);
                let feet = mover.body.current.y - Stance::Standing.half_extents().y;
                let x = mover.body.current.x;
                let floor = (0..=8).map(|i| floor_at(x - half + 2.0 * half * i as f32 / 8.0)).fold(0.0, f32::max);
                assert!(mover.player.on_ground(), "rising {rise} m, left the floor at x {x}, feet {feet}, floor {floor}");
                highest_off = highest_off.max(feet - floor);
            }
            assert!(mover.body.current.x > down_foot, "rising {rise} m, the body never got over the ramps: {mover:?}");
            assert!(highest_off < 0.1, "rising {rise} m, the feet rose {highest_off} m off the floor");
        }
    }

    #[test]
    fn a_slope_neither_slows_nor_speeds_a_body_along_it() {
        let floor = Vec3::new(0.5, 1.0, 0.0).normalize();
        let along = onto_floor(Vec3::X * 5.0, floor);
        assert!((along.length() - 5.0).abs() < 1e-4);
        assert!(along.dot(floor).abs() < 1e-4, "{along} is not along the floor");
    }

    /// Breaks if the death cam waits to see `Dying`. `Died` comes after the
    /// despawn here, as it may on a client.
    #[test]
    fn the_death_cam_starts_when_our_body_is_gone_and_died() {
        let mut world = World::new();
        world.init_resource::<Messages<Died>>();
        let start = world.register_system(start_the_death_cam);
        let body = world
            .spawn((LocalPlayer, Transform::from_xyz(1.0, 1.0, 0.0), Stance::default(), Player::default(), PlayerId(5)))
            .id();

        world.run_system(start).unwrap();
        assert!(!world.contains_resource::<DeathCam>(), "a living body started the death cam");

        world.despawn(body);
        world.run_system(start).unwrap();
        assert!(!world.contains_resource::<DeathCam>(), "started before we were told of a death");

        world.write_message(a_death(PlayerId(5)));
        world.run_system(start).unwrap();
        let death_cam = *world.resource::<DeathCam>();
        assert_eq!(death_cam.whose, Some(PlayerId(5)));
        assert!((death_cam.pivot.y - (1.0 + Stance::default().eye_offset())).abs() < 1e-5);
    }

    /// Breaks if a body lost without dying, or somebody else's death, starts it.
    #[test]
    fn losing_a_body_without_dying_is_not_a_death() {
        let mut world = World::new();
        world.init_resource::<Messages<Died>>();
        let start = world.register_system(start_the_death_cam);
        let body = world.spawn((LocalPlayer, Transform::default(), Stance::default(), PlayerId(5))).id();
        world.run_system(start).unwrap();

        world.despawn(body);
        world.write_message(a_death(PlayerId(6)));
        world.run_system(start).unwrap();
        assert!(!world.contains_resource::<DeathCam>());
    }

    /// No body yet at the start of a round is not a death.
    #[test]
    fn having_had_no_body_is_not_a_death() {
        let mut world = World::new();
        world.init_resource::<Messages<Died>>();
        world.run_system_once(start_the_death_cam).unwrap();
        assert!(!world.contains_resource::<DeathCam>());
    }

    /// Eased toward our own corpse, not whichever corpse is nearest.
    #[test]
    fn the_death_cam_follows_our_own_corpse() {
        use crate::common::skeleton::{rig::{humanoid}, Pose};
        use crate::game::ragdoll::{CorpseOf, Ragdoll};

        let skeleton = humanoid(crate::common::skeleton::rig::Build::default());
        let corpse_at = |x: f32| {
            Ragdoll::from_body(&skeleton, &Pose::rest(), &Transform::from_xyz(x, 0.0, 0.0), Vec3::ZERO)
        };
        let mut world = World::new();
        world.init_resource::<Time>();
        world.spawn((corpse_at(10.0), CorpseOf(PlayerId(1))));
        world.spawn((corpse_at(-10.0), CorpseOf(PlayerId(2))));
        world.insert_resource(DeathCam { pivot: Vec3::ZERO, whose: Some(PlayerId(1)) });

        for _ in 0..120 {
            world.resource_mut::<Time>().advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
            world.run_system_once(follow_our_corpse).unwrap();
        }

        let pivot = world.resource::<DeathCam>().pivot;
        assert!((pivot.x - 10.0).abs() < 0.1, "{pivot}");
        assert!(pivot.y > DEATH_CAM_LIFT, "not above the pelvis: {pivot}");
    }

    fn world(rooms: &[Room]) -> CollisionWorld {
        let mut world = CollisionWorld::default();
        world.rebuild(rooms);
        world
    }

    fn open_room() -> CollisionWorld {
        world(&[Room::new(Vec3::new(-10.0, 0.0, -10.0), Vec3::new(10.0, 6.0, 10.0))])
    }

    /// Fails if a noclipping body falls, stops at the ceiling, ignores its pitch, drifts, or
    /// changes stance.
    #[test]
    fn a_noclipping_body_flies_where_it_looks_through_the_ceiling() {
        let world = open_room();
        let start = crate::common::class::body_center_from_feet(Vec3::ZERO);
        let mut mover = Mover { player: Player { ground: Some(Vec3::Y), ..default() }, body: PhysicsBody::at(start), stance: Stance::Standing };
        let up = 45f32.to_radians();
        let input = PlayerInput { movement: Vec2::Y, pitch: up, ..default() };
        let noclip = Condition { noclip: true, ..default() };
        let rules = MovementRules::default();
        for _ in 0..crate::constants::TICK_HZ as usize {
            step(&mut mover, Vec3::ZERO, &input, &noclip, None, &world, &rules, 1.0, TICK);
        }
        let moved = mover.body.current - start;
        assert!((moved.length() - NOCLIP_SPEED).abs() < 0.01, "moved {moved} in a second");
        assert!((moved.y - moved.z.abs()).abs() < 0.01 && moved.z < 0.0, "not along a 45° look: {moved}");
        assert!(mover.body.current.y > 6.0, "stopped under the ceiling at {}", mover.body.current);

        let still = PlayerInput { pitch: up, ..default() };
        let hovering = mover.body.current;
        step(&mut mover, Vec3::ZERO, &still, &noclip, None, &world, &rules, 1.0, TICK);
        assert_eq!(mover.body.current, hovering, "fell or drifted with no keys held");

        mover.stance = Stance::Crouched;
        step(&mut mover, Vec3::ZERO, &PlayerInput { crouch: true, ..still }, &noclip, None, &world, &rules, 1.0, TICK);
        assert_eq!(mover.stance, Stance::Crouched, "noclip changed the stance");
    }

    /// Behind the head at the asked distance; `+Z` is behind a view facing `-Z`.
    #[test]
    fn the_third_person_camera_sits_behind_the_head() {
        let eye = Stance::Standing.eye_offset();
        let pivot = Vec3::Y * eye;
        let camera = third_person_camera(pivot, Quat::IDENTITY, &open_room());

        assert!((camera.y - eye).abs() < 1e-3, "at height {}", camera.y);
        assert!((camera.z - THIRD_PERSON_DISTANCE).abs() < 1e-3, "at {} behind", camera.z);
        assert!(camera.x.abs() < 1e-3);
    }

    /// Looking up swings the camera down at the same distance.
    #[test]
    fn looking_up_swings_the_camera_down() {
        let world = open_room();
        // Clear of the floor, which would pull the camera in.
        let pivot = Vec3::new(0.0, 3.0, 0.0);

        let level = third_person_camera(pivot, Quat::IDENTITY, &world);
        let looking_up = third_person_camera(pivot, Quat::from_rotation_x(0.3), &world);

        assert!(looking_up.y < level.y, "the camera did not drop: {} then {}", level.y, looking_up.y);
        assert!(
            ((looking_up - pivot).length() - (level - pivot).length()).abs() < 1e-3,
            "the camera changed distance while pitching"
        );
    }

    /// A wall behind pulls the camera in rather than leaving it inside.
    #[test]
    fn a_wall_behind_pulls_the_camera_in() {
        let world = open_room();
        let pivot = Vec3::new(0.0, Stance::Standing.eye_offset(), 8.0);
        let camera = third_person_camera(pivot, Quat::IDENTITY, &world);
        let behind = camera.z - pivot.z;

        assert!(behind < THIRD_PERSON_DISTANCE, "the camera kept its distance at {behind}");
        assert!(behind > 0.0, "the camera ended up in front of the body at {behind}");
        assert!(
            world.inside_map(camera),
            "the camera ended up outside the map"
        );
    }

    /// First person is at the eye height the class states.
    #[test]
    fn first_person_puts_the_camera_at_the_eye() {
        let mut app = App::new();
        app.init_resource::<CameraPull>();
        app.init_resource::<Time>();
        app.init_resource::<Time<Fixed>>();
        app.init_resource::<InputLatch>();
        app.insert_resource(open_room());
        let body = Vec3::new(0.0, 1.0, 0.0);
        app.world_mut().spawn((
            Player::default(),
            LocalPlayer,
            Stance::Standing,
            Transform::from_translation(body),
        ));
        let camera = app
            .world_mut()
            .spawn((PlayerCamera, Transform::default()))
            .id();

        app.world_mut().run_system_once(place_camera).unwrap();

        let placed = app.world().get::<Transform>(camera).unwrap().translation;
        let eye = Stance::Standing.eye_offset();
        assert_eq!(placed, body + Vec3::Y * eye);
        assert!(
            (eye + PLAYER_HALF.y - TALLEST_CLASS_EYE_HEIGHT).abs() < 1e-5,
            "the eye is not where the class says it is"
        );
    }

    /// The view is aimed by the latch, not by the body.
    #[test]
    fn the_view_is_aimed_by_the_latch_not_by_the_body() {
        let mut app = App::new();
        app.init_resource::<CameraPull>();
        app.init_resource::<Time>();
        app.init_resource::<Time<Fixed>>();
        app.insert_resource(open_room());
        let yaw = 1.1;
        app.insert_resource(InputLatch(PlayerInput { yaw, ..default() }));
        app.world_mut().spawn((
            Player { yaw: -2.0, ..default() },
            LocalPlayer,
            Stance::Standing,
            Transform::from_rotation(Quat::from_rotation_y(-2.0)),
        ));
        let camera = app.world_mut().spawn((PlayerCamera, Transform::default())).id();

        app.world_mut().run_system_once(place_camera).unwrap();

        let aimed = app.world().get::<Transform>(camera).unwrap().rotation;
        assert!(
            aimed.abs_diff_eq(Quat::from_rotation_y(yaw), 1e-5),
            "the view took its aim from the body rather than from the latch"
        );
    }

    /// Ducks for `ticks`, standing on a floor if `on_ground`; returns the eye's height each tick.
    fn ducking(world: &CollisionWorld, player: &mut Player, stance: &mut Stance, body: &mut PhysicsBody, on_ground: bool, wants: bool, ticks: usize) -> Vec<f32> {
        player.ground = on_ground.then_some(Vec3::Y);
        (0..ticks)
            .map(|_| {
                duck(player, stance, body, wants, world, TICK);
                body.current.y + player.duck.eye_from_center(*stance, player.eye)
            })
            .collect()
    }

    fn standing_at(feet: Vec3) -> (Player, Stance, PhysicsBody) {
        (Player::default(), Stance::Standing, PhysicsBody::at(body_center_from_feet(feet)))
    }

    /// Breaks if the box changes before the duck finishes on the ground, or the feet move.
    #[test]
    fn a_duck_on_the_ground_takes_its_time_and_keeps_the_feet() {
        let world = open_room();
        let (mut player, mut stance, mut body) = standing_at(Vec3::ZERO);
        let half = (DUCK_SECONDS / TICK / 2.0) as usize;
        ducking(&world, &mut player, &mut stance, &mut body, true, true, half);
        assert_eq!(stance, Stance::Standing, "the box changed halfway down");
        assert!((player.duck.amount - 0.5).abs() < 0.1);

        ducking(&world, &mut player, &mut stance, &mut body, true, true, half + 2);
        assert_eq!(stance, Stance::Crouched);
        assert_eq!(player.duck.amount, 1.0);
        let feet = body.current.y + player.duck.feet_from_center(stance);
        assert!(feet.abs() < 1e-5, "the feet moved to {feet}");
    }

    /// Breaks if a tap runs the whole duck: let go partway and it turns back from there.
    #[test]
    fn a_tap_turns_back_partway() {
        let world = open_room();
        let (mut player, mut stance, mut body) = standing_at(Vec3::ZERO);
        ducking(&world, &mut player, &mut stance, &mut body, true, true, 3);
        let deepest = player.duck.amount;
        let up = ducking(&world, &mut player, &mut stance, &mut body, true, false, 3);
        assert!(deepest < 0.5);
        assert_eq!(player.duck.amount, 0.0, "a three-tick tap took more than three ticks to undo");
        assert_eq!(stance, Stance::Standing);
        assert!((up[2] - body_center_from_feet(Vec3::ZERO).y - Stance::Standing.eye_offset()).abs() < 1e-5);
    }

    /// Breaks if the eye jumps anywhere in a duck down and back up: the change of box included.
    #[test]
    fn the_eye_moves_at_a_steady_rate() {
        let world = open_room();
        let (mut player, mut stance, mut body) = standing_at(Vec3::ZERO);
        let start = body.current.y + player.duck.eye_from_center(stance, player.eye);
        let mut eyes = vec![start];
        eyes.extend(ducking(&world, &mut player, &mut stance, &mut body, true, true, 20));
        eyes.extend(ducking(&world, &mut player, &mut stance, &mut body, true, false, 20));
        let most = (TALLEST_CLASS_EYE_HEIGHT - CROUCH_EYE_HEIGHT) * TICK / DUCK_SECONDS + 1e-4;
        for pair in eyes.windows(2) {
            assert!((pair[1] - pair[0]).abs() <= most, "the eye jumped {} in a tick", pair[1] - pair[0]);
        }
        assert!((eyes.last().unwrap() - start).abs() < 1e-5);
    }

    /// Breaks if a crouch-jump waits for the duck, or draws the feet jumping up with the box.
    #[test]
    fn a_duck_in_the_air_changes_the_box_at_once_and_draws_the_feet_catching_up() {
        let world = open_room();
        let (mut player, mut stance, mut body) = standing_at(Vec3::new(0.0, 2.0, 0.0));
        let head = body.current.y + Stance::Standing.half_extents().y;
        ducking(&world, &mut player, &mut stance, &mut body, false, true, 1);
        assert_eq!(stance, Stance::Crouched);
        assert!((body.current.y + Stance::Crouched.half_extents().y - head).abs() < 1e-5, "the head moved");
        let drawn_feet = body.current.y + player.duck.feet_from_center(stance);
        assert!(drawn_feet < 2.0 + 2.0 * Stance::center_shift() * 0.2, "the drawn feet jumped up to {drawn_feet}");

        ducking(&world, &mut player, &mut stance, &mut body, false, true, 20);
        assert_eq!(player.duck.feet, 0.0, "the drawn feet never caught up with the box");
    }

    /// Breaks if a box changing in the air is drawn for a frame with the feet where neither step
    /// put them: the eye flickers by the change of box.
    #[test]
    fn a_duck_in_the_air_draws_no_jump_between_steps() {
        let world = open_room();
        let (mut player, mut stance, mut body) = standing_at(Vec3::new(0.0, 2.0, 0.0));
        player.ground = None;
        let drawn = |player: &Player, stance: Stance, body: &PhysicsBody, overstep: f32| {
            body.previous.lerp(body.current, overstep).y + player.drawn_duck(overstep).eye_from_center(stance, player.eye)
        };
        let before = drawn(&player, stance, &body, 1.0);
        body.previous = body.current;
        duck(&mut player, &mut stance, &mut body, true, &world, TICK);
        assert_eq!(stance, Stance::Crouched);
        for overstep in [0.0, 0.5, 1.0] {
            let eye = drawn(&player, stance, &body, overstep);
            assert!((eye - before).abs() < 0.05, "drawn {overstep} of the way through the tick, the eye is {} off", eye - before);
        }
    }

    /// Breaks if a body stands into a ceiling, or never stands once out from under it.
    #[test]
    fn a_body_under_a_low_ceiling_stays_down() {
        let low = world(&[Room::new(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, Stance::Crouched.height() + 0.2, 5.0))]);
        let mut player = Player { duck: Duck { amount: 1.0, feet: 0.0 }, ..default() };
        let mut stance = Stance::Crouched;
        let mut body = PhysicsBody::at(Vec3::Y * Stance::Crouched.half_extents().y);
        ducking(&low, &mut player, &mut stance, &mut body, true, false, 30);
        assert_eq!(stance, Stance::Crouched, "stood up into the ceiling");
        assert_eq!(player.duck.amount, 1.0, "rose under a ceiling it cannot stand under");

        ducking(&open_room(), &mut player, &mut stance, &mut body, true, false, 30);
        assert_eq!(stance, Stance::Standing);
    }

    /// Breaks if a change of box moves only one end of the interpolation, which draws as a slide.
    #[test]
    fn a_stance_change_moves_both_ends_of_the_interpolation() {
        let world = open_room();
        let (mut player, mut stance, mut body) = standing_at(Vec3::ZERO);
        for _ in 0..30 {
            body.previous = body.current;
            ducking(&world, &mut player, &mut stance, &mut body, true, true, 1);
            assert_eq!(body.current, body.previous);
        }
        assert_eq!(stance, Stance::Crouched);
    }

    /// `F` swaps, and swaps back.
    #[test]
    fn f_toggles_the_view() {
        let mut app = App::new();
        app.init_resource::<ViewPreference>();
        app.add_plugins(bevy::input::InputPlugin);

        let press = |app: &mut App| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::KeyF);
            crate::common::keybind::resolve_now(app.world_mut());
            app.world_mut().run_system_once(toggle_view).unwrap();
            // Released too: a held key is not pressed again.
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.release(KeyCode::KeyF);
            keys.clear();
        };

        let view = |app: &App| *app.world().resource::<ViewPreference>();
        let body = app.world_mut().spawn(LocalPlayer).id();
        assert_eq!(view(&app).embodied, ViewMode::FirstPerson);
        press(&mut app);
        assert_eq!(view(&app).embodied, ViewMode::ThirdPerson);
        press(&mut app);
        assert_eq!(view(&app).embodied, ViewMode::FirstPerson);
        assert_eq!(view(&app).watching, ViewMode::ThirdPerson, "F with a body changed the spectator's view");

        // No body on screen, as in the death cam.
        app.world_mut().despawn(body);
        press(&mut app);
        assert_eq!(view(&app), ViewPreference::default(), "F with no body on screen changed a preference");

        // Watching somebody: `F` is the spectator's.
        app.world_mut().spawn(Watched);
        press(&mut app);
        assert_eq!(view(&app), ViewPreference { embodied: ViewMode::FirstPerson, watching: ViewMode::FirstPerson });
    }

    /// Your own body is hidden only in first person.
    #[test]
    fn only_third_person_shows_your_own_body() {
        assert!(!ViewMode::FirstPerson.shows_own_body());
        assert!(ViewMode::ThirdPerson.shows_own_body());
    }
}
