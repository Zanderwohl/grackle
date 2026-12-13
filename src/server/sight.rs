//! A client is not sent an enemy body or projectile that no line from its own body's cell could
//! reach, by the map's BSP bake ([`map_cells`]), so a modified client cannot draw enemies through
//! walls. Effects are sorted the same way as they are relayed ([`crate::common::net_events`]). See
//! "Which clients are sent what" in documentation/cell-culling.md.
//!
//! A hidden entity is despawned on that client (Lightyear's `lose_visibility`) and spawned again
//! when it comes into sight, so the client holds no stale position for it. The host's window and
//! operators are sent everything, and so is a client with no living body, since it spectates.

use bevy::ecs::entity::hash_map::EntityHashMap;
use bevy::prelude::*;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::{ControlledBy, VisibilityExt};
use map_cells::{CellSet, Cells};

use crate::common::auth::join::{Admitted, ServerAuth, Verified};
use crate::common::class::Stance;
use crate::common::damage::PlayerId;
use crate::common::host_commands::HostBakes;
use crate::common::live_config::{LiveConfig, OperatorsFile, WarnOnce};
use crate::common::net::Dedicated;
use crate::common::net_events::Unseen;
use crate::common::player_settings::ClientSettings;
use crate::common::team::Team;
use crate::game::laser_dot::LaserDot;
use crate::game::player::{PhysicsBody, Player};
use crate::game::projectile::Projectile;
use crate::tool::cell_bake::CellBake;

use super::HostLink;

/// Meters added round both bodies' boxes, about how far a sprinting body moves while news of it
/// reaches a client and is drawn, so an enemy is sent before it can step into sight.
const MARGIN: f32 = 1.5;

/// Seconds a body is still sent after it was last in sight. Cells can be centimeters thick, and a
/// body walking along a boundary would otherwise be despawned and spawned again many times.
const LINGER: f32 = 1.0;

/// Seconds between readings of the operator list.
const OPERATORS_EVERY: f32 = 1.0;

/// Seconds between looks for the host window's cells on disk, which may be written after the
/// window says which they are.
const LOOK_FOR_CELLS_EVERY: f32 = 1.0;

/// On a link that is sent every body: the host's window and operators.
#[derive(Component)]
pub struct SeesEverything;

/// Per link: server seconds at which each body was last in sight.
#[derive(Component, Default)]
pub struct LastSeen(EntityHashMap<f32>);

#[derive(Clone, Copy)]
pub struct BodyBox {
    pub center: Vec3,
    pub stance: Stance,
    pub team: Option<Team>,
}

impl BodyBox {
    fn cells(&self, cells: &Cells) -> CellSet {
        grown_through_air(cells, self.center, self.stance.half_extents(), Vec3::splat(MARGIN))
    }

}

/// The cells a box grown by `grow` touches, less those its own cells do not see, so growing it
/// does not reach through a wall. A box in no cell (in a wall) keeps every cell its grown box
/// touches.
fn grown_through_air(cells: &Cells, center: Vec3, half: Vec3, grow: Vec3) -> CellSet {
    let mut grown = cells.in_box(center, half + grow);
    let inside = cells.in_box(center, half);
    if !inside.is_empty() {
        grown.keep(&cells.seeing(&inside));
    }
    grown
}

/// The cells a viewer's box sees, or `None` when it touches no cell (deep in a wall in noclip),
/// where nothing is hidden.
pub fn seen_from(cells: &Cells, viewer: &BodyBox) -> Option<CellSet> {
    let inside = viewer.cells(cells);
    (!inside.is_empty()).then(|| cells.seeing(&inside))
}

pub fn in_sight(cells: &Cells, seen: &CellSet, theirs: &CellSet, dot: Option<Vec3>) -> bool {
    // A sniper's dot is drawn for everybody, so where it is seen, its sniper is not hidden.
    seen.meets(theirs) || dot.and_then(|dot| cells.at(dot)).is_some_and(|cell| seen.contains(cell))
}

/// Seconds of flight a projectile's box reaches, in every direction since a grenade bounces.
/// Longer than news of it takes to reach a client and be drawn, so it is sent before it flies
/// into sight.
const LOOKAHEAD: f32 = 0.3;

pub fn projectile_reach(radius: f32, velocity: Vec3) -> Vec3 {
    Vec3::splat(radius + velocity.length() * LOOKAHEAD + MARGIN)
}

struct Subject {
    entity: Entity,
    /// `None` without cells.
    cells: Option<CellSet>,
    team: Option<Team>,
    /// A body's player, or who fired a projectile.
    player: Option<PlayerId>,
    dot: Option<Vec3>,
    link: Option<Entity>,
    body: Option<BodyBox>,
}

#[allow(clippy::type_complexity)]
fn hide_what_each_client_cannot_see(
    mut commands: Commands,
    time: Res<Time>,
    bake: Option<Res<CellBake>>,
    mut links: Query<(Entity, Option<&mut Unseen>, Option<&mut LastSeen>, Has<SeesEverything>), (With<ClientOf>, With<Admitted>)>,
    bodies: Query<(Entity, &PhysicsBody, &Stance, Option<&Team>, Option<&PlayerId>, Option<&ControlledBy>, Option<&LaserDot>), With<Player>>,
    projectiles: Query<(Entity, &PhysicsBody, &Projectile)>,
) {
    let now = time.elapsed_secs();
    let cells = bake.as_deref().and_then(CellBake::cells);
    let generation = bake.as_deref().map_or(0, CellBake::generation);
    let mut subjects: Vec<Subject> = bodies
        .iter()
        .map(|(body, at, stance, team, player, owner, dot)| {
            let seat = BodyBox { center: at.current, stance: *stance, team: team.copied() };
            Subject {
                entity: body,
                cells: cells.map(|cells| seat.cells(cells)),
                team: seat.team,
                player: player.copied(),
                dot: dot.and_then(|dot| dot.0),
                link: owner.map(|owner| owner.owner),
                body: Some(seat),
            }
        })
        .collect();
    let team_of = |player: Option<PlayerId>| subjects.iter().find(|subject| player.is_some() && subject.player == player).and_then(|subject| subject.team);
    let flying: Vec<Subject> = projectiles
        .iter()
        .map(|(projectile, at, flight)| Subject {
            entity: projectile,
            cells: cells.map(|cells| {
                let radius = flight.spec.radius.get();
                grown_through_air(cells, at.current, Vec3::splat(radius), projectile_reach(radius, flight.velocity) - radius)
            }),
            team: team_of(flight.owner),
            player: flight.owner,
            dot: None,
            link: None,
            body: None,
        })
        .collect();
    subjects.extend(flying);
    for (link, unseen, last_seen, sees_everything) in &mut links {
        let (Some(mut unseen), Some(mut last_seen)) = (unseen, last_seen) else {
            commands.entity(link).insert((Unseen::default(), LastSeen::default()));
            continue;
        };
        let viewer = subjects.iter().find(|subject| subject.body.is_some() && subject.link == Some(link));
        let seen = match (cells, viewer, sees_everything) {
            (Some(cells), Some(viewer), false) => seen_from(cells, viewer.body.as_ref().expect("a body")).map(|seen| (cells, viewer, seen)),
            _ => None,
        };
        unseen.seen = seen.as_ref().map(|(_, _, seen)| (generation, seen.clone()));
        unseen.players.clear();
        for subject in &subjects {
            let shown = match (&seen, &subject.cells) {
                (Some((cells, viewer, seen)), Some(theirs)) => {
                    let ours = subject.entity == viewer.entity || (subject.player.is_some() && subject.player == viewer.player);
                    let allied = viewer.team.is_some() && viewer.team == subject.team;
                    ours || allied || in_sight(cells, seen, theirs, subject.dot)
                }
                _ => true,
            };
            if shown {
                last_seen.0.insert(subject.entity, now);
            }
            let hidden = last_seen.0.get(&subject.entity).is_none_or(|at| now - at > LINGER);
            if hidden && unseen.entities.insert(subject.entity) {
                commands.lose_visibility(subject.entity, link);
            } else if !hidden && unseen.entities.remove(&subject.entity) {
                commands.gain_visibility(subject.entity, link);
            }
            if hidden && subject.body.is_some() {
                unseen.players.extend(subject.player);
            }
        }
        let standing = |entity: &Entity| bodies.contains(*entity) || projectiles.contains(*entity);
        unseen.entities.retain(standing);
        last_seen.0.retain(|entity, _| standing(entity));
    }
}

/// Marks the host's link and each operator's with [`SeesEverything`], reading the list once a
/// second and as somebody is admitted or names themself.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn mark_who_sees_everything(
    mut commands: Commands,
    time: Res<Time>,
    mut wait: Local<f32>,
    mut warned: Local<WarnOnce>,
    live: Option<Res<LiveConfig>>,
    auth: Option<Res<ServerAuth>>,
    links: Query<(Entity, Option<&ClientSettings>, Option<&Verified>, Has<HostLink>, Has<SeesEverything>), (With<ClientOf>, With<Admitted>)>,
    arrived: Query<(), (With<ClientOf>, Or<(Added<Admitted>, Changed<ClientSettings>, Added<Verified>)>)>,
) {
    *wait -= time.delta_secs();
    if *wait > 0.0 && arrived.is_empty() {
        return;
    }
    *wait = OPERATORS_EVERY;
    // `None` while the list will not read: operators stay marked as they were.
    let operators = match &live {
        Some(live) => warned.read(live.operators(), "Could not read the operators, so who sees every body stays as it was"),
        None => Some(OperatorsFile::default()),
    };
    for (link, settings, verified, host, marked) in &links {
        let operator = || match &operators {
            Some(operators) => crate::common::kick::who_is(auth.as_deref(), settings, verified).is_some_and(|who| operators.level_of(&who).is_some()),
            None => marked,
        };
        match (host || operator(), marked) {
            (true, false) => {
                commands.entity(link).insert(SeesEverything);
            }
            (false, true) => {
                commands.entity(link).remove::<SeesEverything>();
            }
            _ => {}
        }
    }
}

/// A dedicated server bakes its own cells, as it does its nav graph; a hosted one reads its
/// window's from `cache/cells/`.
fn bake_cells_only_when_dedicated(dedicated: Option<Res<Dedicated>>, mut bake: ResMut<CellBake>) {
    bake.set_auto(dedicated.is_some());
}

/// Once per hash the window names, once its file is on disk.
fn look_for_the_hosts_cells(time: Res<Time>, mut wait: Local<f32>, mut tried: Local<Option<u64>>, hosts: Option<Res<HostBakes>>, mut bake: ResMut<CellBake>) {
    *wait -= time.delta_secs();
    let Some(hash) = hosts.and_then(|hosts| hosts.cells) else { return };
    if *wait > 0.0 || *tried == Some(hash) || bake.cells().is_some() {
        return;
    }
    *wait = LOOK_FOR_CELLS_EVERY;
    if crate::tool::bake_cache::file(crate::tool::cell_bake::CACHE_FOLDER, hash).is_file() {
        *tried = Some(hash);
        bake.look_on_disk_again();
    }
}

pub struct SightPlugin;

impl Plugin for SightPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(crate::tool::cell_bake::CellBakePlugin)
            .add_systems(Startup, bake_cells_only_when_dedicated)
            .add_systems(Update, (mark_who_sees_everything, look_for_the_hosts_cells))
            // Before replicon writes the tick's replication, so a body hidden from a client as it
            // is stood up is never sent to it.
            .add_systems(PostUpdate, hide_what_each_client_cannot_see.before(bevy_replicon::server::ServerSystems::Send));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::world_surface::Volume;
    use crate::tool::room::Room;

    fn room(min: [f32; 3], max: [f32; 3]) -> Volume {
        Volume::air(Room::new(Vec3::from(min), Vec3::from(max)))
    }

    fn seat(feet: [f32; 3], team: Option<Team>) -> BodyBox {
        BodyBox { center: crate::common::class::body_center_from_feet(Vec3::from(feet)), stance: Stance::Standing, team }
    }

    /// Two 10 m rooms joined at their corners by an L of corridor, so neither sees into the other.
    fn rooms_round_a_corner() -> Vec<Volume> {
        vec![
            room([0.0, 0.0, 0.0], [10.0, 4.0, 10.0]),
            room([10.0, 0.0, 0.0], [30.0, 4.0, 2.0]),
            room([28.0, 0.0, 2.0], [30.0, 4.0, 20.0]),
            room([20.0, 0.0, 20.0], [30.0, 4.0, 30.0]),
        ]
    }

    fn sees(cells: &Cells, viewer: &BodyBox, other: &BodyBox, dot: Option<Vec3>) -> bool {
        let seen = seen_from(cells, viewer).expect("the viewer stands in air");
        in_sight(cells, &seen, &other.cells(cells), dot)
    }

    /// Fails if a body round two corners is sent, or one across an open room is not.
    #[test]
    fn a_body_round_a_corner_is_hidden_and_one_in_the_room_is_not() {
        let cells = crate::tool::cell_bake::bake_now(&rooms_round_a_corner());
        let here = seat([3.0, 0.0, 3.0], None);
        assert!(sees(&cells, &here, &seat([8.0, 0.0, 8.0], None), None), "a body across the room was hidden");
        assert!(sees(&cells, &here, &seat([15.0, 0.0, 1.0], None), None), "a body in the doorway's sight line was hidden");
        assert!(!sees(&cells, &here, &seat([25.0, 0.0, 25.0], None), None), "a body two corners away was sent");
    }

    /// Fails if the margins reach through a thin wall, sending a body just behind it.
    #[test]
    fn a_body_just_behind_a_thin_wall_is_hidden() {
        let wall = Volume::solid(Room::new(Vec3::new(4.75, 0.0, 0.0), Vec3::new(5.25, 4.0, 10.0)));
        let cells = crate::tool::cell_bake::bake_now(&[room([0.0, 0.0, 0.0], [10.0, 4.0, 10.0]), wall]);
        let here = seat([4.3, 0.0, 5.0], None);
        assert!(!sees(&cells, &here, &seat([5.7, 0.0, 5.0], None), None), "a body 1.4 m away through the wall was sent");
        assert!(sees(&cells, &here, &seat([1.0, 0.0, 1.0], None), None));
    }

    /// Fails if a scoped sniper is hidden from somebody who can see their dot.
    #[test]
    fn a_sniper_whose_dot_is_in_sight_is_sent() {
        let cells = crate::tool::cell_bake::bake_now(&rooms_round_a_corner());
        let here = seat([3.0, 0.0, 3.0], None);
        let sniper = seat([25.0, 0.0, 25.0], None);
        assert!(sees(&cells, &here, &sniper, Some(Vec3::new(5.0, 1.0, 5.0))));
    }

    fn sight_from(cells: &Cells, viewer: &BodyBox) -> Unseen {
        Unseen { seen: Some((1, seen_from(cells, viewer).unwrap())), ..default() }
    }

    fn sent(effect: crate::common::effects::Effect, unseen: &Unseen, cells: &Cells) -> bool {
        use crate::common::net_events::{Relayed, Sight, Told};
        !matches!(effect.told(&Sight { unseen, cells: Some((1, cells)) }), Told::Not)
    }

    /// Fails if a blast out of sight is sent, one in sight is not, or a hitscan's trail is ever kept
    /// back.
    #[test]
    fn only_effects_in_sight_are_sent_but_every_trail_is() {
        use crate::common::effects::Effect;
        let cells = crate::tool::cell_bake::bake_now(&rooms_round_a_corner());
        let unseen = sight_from(&cells, &seat([3.0, 0.0, 3.0], None));
        let far = Vec3::new(25.0, 1.0, 25.0);
        assert!(!sent(Effect::Blast { at: far, radius: 3.0 }, &unseen, &cells), "a blast two corners away was sent");
        assert!(sent(Effect::Blast { at: Vec3::new(8.0, 1.0, 8.0), radius: 3.0 }, &unseen, &cells));
        let trail = Effect::Tracer { from: far, to: far + Vec3::X, hit: false, by: None, trail: default() };
        assert!(sent(trail, &unseen, &cells), "a trail was kept back");
    }

    /// Fails if a client is told to kick a body it is not sent.
    #[test]
    fn a_hidden_body_firing_is_not_sent() {
        use crate::common::effects::Effect;
        let cells = crate::tool::cell_bake::bake_now(&rooms_round_a_corner());
        let mut unseen = sight_from(&cells, &seat([3.0, 0.0, 3.0], None));
        unseen.players.insert(PlayerId(4));
        let fired = |by| Effect::Fired { by: PlayerId(by), button: crate::game::weapon::Button::Primary };
        assert!(!sent(fired(4), &unseen, &cells));
        assert!(sent(fired(5), &unseen, &cells));
    }

    /// Fails if a rocket flying round a corner is not sent at least 0.2 s of flight before it
    /// touches a cell the client sees.
    #[test]
    fn a_rocket_is_sent_before_it_flies_into_sight() {
        let mut volumes = rooms_round_a_corner();
        volumes.push(room([20.0, 0.0, 30.0], [30.0, 4.0, 60.0]));
        let cells = crate::tool::cell_bake::bake_now(&volumes);
        let seen = seen_from(&cells, &seat([3.0, 0.0, 3.0], None)).unwrap();
        let velocity = Vec3::new(0.0, 0.0, -30.0);
        let at = |z: f32| Vec3::new(29.0, 1.0, z);
        let first = |reach: Vec3| (0..600).map(|step| 59.0 - step as f32 * 0.1).find(|z| in_sight(&cells, &seen, &cells.in_box(at(*z), reach), None));
        let touches = first(Vec3::splat(0.2)).expect("the rocket reaches the room's sight");
        let sent = first(projectile_reach(0.2, velocity)).unwrap();
        assert!(touches < 59.0 && sent - touches >= velocity.length() * 0.2, "sent at z = {sent}, touches sight at z = {touches}");
    }

    /// Fails if an operator is not sent every body, somebody else is, or an operator taken off the
    /// list keeps it.
    #[test]
    fn the_host_and_operators_see_everything() {
        let dir = std::env::temp_dir().join(format!("grackle_sight_operators_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let live = LiveConfig { dir: dir.clone() };
        std::fs::write(live.operators_path(), "[[users]]\nname = \"Ada\"\nlevel = 2\n").unwrap();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).insert_resource(live.clone()).add_systems(Update, mark_who_sees_everything);
        let named = |name: &str| ClientSettings(crate::common::player_settings::PlayerSettings { name: name.into(), ..default() });
        let ada = app.world_mut().spawn((ClientOf, Admitted, named("ada"))).id();
        let grace = app.world_mut().spawn((ClientOf, Admitted, named("Grace"))).id();
        let host = app.world_mut().spawn((ClientOf, Admitted, HostLink)).id();
        app.update();
        let sees = |app: &App, link: Entity| app.world().entity(link).contains::<SeesEverything>();
        assert!(sees(&app, ada) && sees(&app, host) && !sees(&app, grace));

        std::fs::write(live.operators_path(), "").unwrap();
        // A newcomer makes the list be read again this frame.
        app.world_mut().spawn((ClientOf, Admitted));
        app.update();
        assert!(!sees(&app, ada) && sees(&app, host));
        std::fs::remove_dir_all(dir).ok();
    }
}
