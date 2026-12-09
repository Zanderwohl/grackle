//! Who gets a body. The server spawns every body, the host's included; a
//! client's arrives replicated and the client predicts only its own. See
//! "Who gets a body, and when it goes away" in CLAUDE.md.

use bevy::prelude::*;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::input::native::InputMarker;
use lightyear::prelude::*;

use crate::common::app_mode::AppMode;
use std::collections::HashMap;

use crate::common::damage::{Damageable, Died, NextPlayerId, PlayerId};
use crate::common::game_rules::{GameRules, ModeRules};
use crate::common::round_settings::RoundSettings;
use crate::common::player_color::lowest_free;
use crate::common::player_settings::{settings_of, ClientSettings, PlayerSettings};
use crate::common::net::NetSystems;
use crate::common::team::{Side, Team};
use crate::common::weapon::WeaponCatalog;
use crate::editor::spawn_point::SpawnPointMarker;
use crate::game::collision::CollisionWorld;
use crate::common::class::body_center_from_feet;
use crate::game::death::Dying;
use crate::game::player::{spawn_player, LocalPlayer, PhysicsBody, Player, Simulated, Spawn};
use crate::game::bot::{BotIntent, BotOf, BotRoute, BotSeat, BotStride, RouteCosts};
use crate::game::bot_sense::{BotMind, BotSenses};
use crate::game::bot_fight::BotAim;
use crate::game::bot_think::BotThought;
use crate::game::weapon::AutoReload;
use crate::game::respawn::{choose_spawn, placed_spawns, team_name, HueStart, Identity, OurIdentity, Seat};
use crate::game::score::Standing;
use crate::common::match_phase::MatchPhase;
use crate::game::match_cycle::{owed_a_body, Winners};
use crate::game::loadout_choice::{Outfit, Outfits};
use crate::game::picking::{AtAPicker, LinkAtAPicker};
use crate::game::team_choice::{seat_for_a_bot, teams_in_play};

/// Spawns bodies for connected clients and marks our own when it arrives.
pub struct NetBodiesPlugin;

impl Plugin for NetBodiesPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        // Also `DamagePlugin`'s; here too because the timers read it.
        app.add_message::<Died>()
            .init_resource::<RespawnTimers>()
            .add_systems(
                Update,
                (
                    (start_respawn_timers, give_bodies_to_whoever_needs_one)
                        .chain()
                        // A filler steps aside before somebody joining is given a body.
                        .after(crate::game::bot::fill_empty_slots)
                        .run_if(in_state(AppMode::Play))
                        .in_set(NetSystems::Authority),
                    claim_our_own_body,
                    apply_player_settings.run_if(in_state(AppMode::Play)).in_set(NetSystems::Authority),
                ),
            )
            .add_systems(OnEnter(AppMode::Play), (forget_respawn_timers, forget_client_identities));
    }
}

/// Seconds left before each dead player is owed a body again.
#[derive(Resource, Default, Debug)]
pub struct RespawnTimers(pub HashMap<PlayerId, f32>);

impl RespawnTimers {
    fn waiting(&self, id: PlayerId) -> bool {
        self.0.contains_key(&id)
    }
}

/// Chained before `give_bodies_to_whoever_needs_one` and not through
/// `Commands`: a slow frame runs the death and the reap before either runs.
fn start_respawn_timers(
    time: Res<Time>,
    round: Option<Res<RoundSettings>>,
    mut deaths: MessageReader<Died>,
    mut timers: ResMut<RespawnTimers>,
) {
    let deaths: Vec<PlayerId> = deaths.read().filter_map(|death| death.victim_id).collect();
    let dt = time.delta_secs();
    timers.0.retain(|_, left| {
        *left -= dt;
        *left > 0.0
    });
    let wait = round.map_or_else(|| RoundSettings::default().respawn_time, |round| round.respawn_time);
    for id in deaths {
        timers.0.insert(id, wait);
    }
}

fn forget_respawn_timers(mut timers: ResMut<RespawnTimers>) {
    timers.0.clear();
}

/// A new match is a new player for everybody, as `enter_play` makes it for the
/// host by dropping `OurIdentity`: the next body a connection is given comes
/// with a fresh id, team and color. Only identities are on link entities, so
/// there is nothing else to tell apart.
fn forget_client_identities(mut commands: Commands, links: Query<Entity, With<Identity>>) {
    for link in &links {
        commands.entity(link).remove::<Identity>();
    }
}

/// Stand a body up for one client and start replicating it.
///
/// `PredictionTarget` replicates the `Predicted` marker to the owner only, on
/// the same entity rather than a second copy. No `InterpolationTarget`: that
/// would make a second entity, with no interpolation functions registered;
/// `interpolate_bodies` smooths the others instead.
fn spawn_body_for(
    commands: &mut Commands,
    spawn: Spawn,
    (who, start, class): (Identity, HueStart, crate::common::class::Class),
    (link, peer): (Entity, PeerId),
    rules: &ModeRules,
    catalog: &WeaponCatalog,
    outfit: Outfit,
) {
    let body = spawn_player(commands, spawn, &who, who.color(&start), class, rules, catalog, outfit);
    commands.entity(body).insert((
        Replicate::to_clients(NetworkTarget::All),
        PredictionTarget::to_clients(NetworkTarget::Single(peer)),
        // Despawns the body when the connection goes.
        ControlledBy { owner: link, lifetime: Lifetime::default() },
    ));
}

/// Give a body to everybody who should have one and does not.
///
/// Keyed on absence, so joining, round start and death are one case with no
/// queue. A player who died is not owed one until their [`RespawnTimers`]
/// entry runs out, nor while they have a picker up ([`crate::game::picking`]),
/// and one still choosing a team, or a class where the mode offers more than
/// one, is owed none at all.
pub(crate) fn give_bodies_to_whoever_needs_one(
    mut commands: Commands,
    links: Query<(Entity, &RemoteId), (With<ClientOf>, With<Connected>)>,
    identities: Query<&Identity>,
    owners: Query<&ControlledBy, With<Player>>,
    ours: Query<(), (With<Player>, With<LocalPlayer>)>,
    us: Option<Res<OurIdentity>>,
    collision: Res<CollisionWorld>,
    spawns: Query<(&Transform, Option<&Side>), With<SpawnPointMarker>>,
    mut ids: ResMut<NextPlayerId>,
    hue_start: Option<Res<HueStart>>,
    rules: Res<GameRules>,
    (catalog, outfits): (Res<WeaponCatalog>, Outfits),
    timers: Option<Res<RespawnTimers>>,
    (seats, driven, (round, level), mut taken, phase, winners, standing, (we_pick, links_picking)): (
        Query<(Entity, Option<&RouteCosts>, Option<&BotMind>), With<BotSeat>>,
        Query<&BotOf, With<Player>>,
        (Option<Res<RoundSettings>>, Option<Res<crate::common::round_settings::BotLevel>>),
        Local<bevy::ecs::entity::EntityHashSet>,
        Option<Res<State<MatchPhase>>>,
        Option<Res<Winners>>,
        // Health too: `Dying` is inserted by command, a frame after the pool empties.
        Query<(&PhysicsBody, &Damageable), (With<Player>, Without<Dying>)>,
        (Option<Res<AtAPicker>>, Query<(), With<LinkAtAPicker>>),
    ),
    standings: Query<&Standing>,
    nobody_here: Option<Res<crate::game::respawn::NobodyHere>>,
) {
    // Not yet owed one counts as waiting, so identities are still made in the pre-game.
    let phase = crate::common::match_phase::phase_of(&phase);
    let waiting = |who: Identity| {
        timers.as_deref().is_some_and(|timers| timers.waiting(who.id)) || !owed_a_body(phase, winners.as_deref(), who.id)
    };
    let our_identity = us.as_deref().map(|us| us.0);

    // Worked out only once somebody needs a body, so a frame with nobody waiting allocates nothing.
    let placed_once = std::cell::OnceCell::new();
    let placed = || placed_once.get_or_init(|| placed_spawns(&spawns));
    // Each body stood up this frame is added, so a round start shares the spawns out.
    // With teams a body starts beside its own team, so distance is not asked.
    let mut occupied: Option<Vec<Vec3>> = None;
    let mut place = |team: Option<Team>| {
        if rules.teams {
            return choose_spawn(placed(), team, &[], &collision);
        }
        let others = occupied.get_or_insert_with(|| {
            standing.iter().filter(|(_, health)| health.is_alive()).map(|(body, _)| body.current).collect()
        });
        let spawn = choose_spawn(placed(), team, others, &collision);
        others.push(body_center_from_feet(spawn.feet));
        spawn
    };

    // Decides the next player's color. Counted from existing identities, so
    // somebody leaving frees their hue up. A team is theirs to choose.
    let mut hues: Option<Vec<usize>> = None;
    let start = match hue_start {
        Some(start) => *start,
        None => {
            let start = HueStart::random();
            commands.insert_resource(start);
            start
        }
    };
    let mut meet = |ids: &mut NextPlayerId| {
        let hues = hues.get_or_insert_with(|| identities.iter().copied().chain(our_identity).map(|who| who.color).collect());
        let who = Identity { id: ids.allocate(), seat: Seat::Choosing, color: lowest_free(hues.iter().copied()), class: None };
        hues.push(who.color);
        who
    };

    if ours.is_empty() && nobody_here.is_none() {
        // The identity outlives the body, so a respawn is the same player on
        // the same team. `enter_play` drops it for a new match.
        let who = match us {
            Some(us) => us.0,
            None => {
                let who = meet(&mut ids);
                commands.insert_resource(OurIdentity(who));
                who
            }
        };
        let picking = we_pick.as_deref().is_some_and(|picking| picking.0);
        if !waiting(who) && !picking && who.seat.is_playing()
            && let Some(class) = rules.class_for(who.class)
        {
            let spawn = place(who.team());
            debug!("Standing our own body up as {} on {}", who.id, team_name(who.team()));
            let chosen = outfits.ours(class);
            let body = spawn_player(&mut commands, spawn, &who, who.color(&start), class, &rules, &catalog, outfits.outfit(&chosen));
            commands.entity(body).insert(LocalPlayer);
        }
    }

    // Reused across frames, so filling it allocates nothing once it has grown.
    taken.clear();
    if !links.is_empty() {
        taken.extend(owners.iter().map(|owned| owned.owner));
    }
    for (link, peer) in &links {
        if taken.contains(&link) {
            continue;
        }
        // On the link entity, which lives exactly as long as the connection.
        let who = match identities.get(link) {
            Ok(who) => *who,
            Err(_) => {
                let who = meet(&mut ids);
                commands.entity(link).insert(who);
                who
            }
        };
        if waiting(who) || links_picking.contains(link) || !who.seat.is_playing() {
            continue;
        }
        let Some(class) = rules.class_for(who.class) else { continue };
        let spawn = place(who.team());
        debug!("Standing a client's body up as {} on {}", who.id, team_name(who.team()));
        let chosen = outfits.of_link(link, class);
        spawn_body_for(&mut commands, spawn, (who, start, class), (link, peer.0), &rules, &catalog, outfits.outfit(&chosen));
    }

    // Everybody seated, the points and the teams in play, worked out only once a bot needs a seat.
    let mut seating: Option<(Vec<Identity>, std::collections::HashMap<PlayerId, i32>, Vec<Team>)> = None;
    // Seats and links are different entities, so one set holds both.
    if !seats.is_empty() {
        taken.extend(driven.iter().map(|of| of.0));
    }
    for (seat, temperament, mind) in &seats {
        if taken.contains(&seat) {
            continue;
        }
        // On the seat, like the identity, so a bot keeps its temperament across lives.
        let costs = temperament.copied().unwrap_or_else(|| {
            let rolled = RouteCosts::temperament();
            commands.entity(seat).insert(rolled);
            rolled
        });
        let mind = mind.copied().unwrap_or_else(|| {
            let asked = level.as_deref().and_then(|level| level.0);
            let rolled = BotMind::temperament(asked.or(round.as_deref().map(|round| round.bot_skill)).unwrap_or_default());
            commands.entity(seat).insert(rolled);
            rolled
        });
        // Wrong about different places each life.
        let costs = RouteCosts { beliefs: rand::random(), ..costs };
        // On the seat, as a client's is on its link. A bot has no picker: it takes the seat
        // Random would give a person.
        let mut who = identities.get(seat).copied().unwrap_or_else(|_| meet(&mut ids));
        if who.seat == Seat::Choosing {
            let (seated, points, teams) = seating.get_or_insert_with(|| {
                let seated = identities.iter().copied().chain(our_identity).collect();
                let points = standings.iter().map(|standing| (standing.id, standing.points())).collect();
                (seated, points, teams_in_play(placed().iter().map(|spawn| spawn.side)))
            });
            let others = seated.iter().copied().filter(|other| other.id != who.id);
            if let Some(taken) = seat_for_a_bot(teams, others, points, !rules.teams) {
                who.seat = taken;
            }
            // Counted at once, so two bots seated in one pass do not both take the side the
            // other has not joined yet.
            seated.retain(|other| other.id != who.id);
            seated.push(who);
            commands.entity(seat).insert(who);
        }
        // Refused a seat, a bot waits choosing, as a person would, rather than playing for nobody.
        if waiting(who) || who.seat == Seat::Choosing {
            continue;
        }
        // Rolled once and kept on the seat, so a bot is one class for the whole match.
        let class = match who.class.filter(|class| rules.allowed_classes().contains(class)) {
            Some(class) => class,
            None => {
                let class = rules.random_class_for_a_bot(&catalog, &mut rand::rng());
                who.class = Some(class);
                commands.entity(seat).insert(who);
                class
            }
        };
        let spawn = place(who.team());
        debug!("Standing a bot's body up as {} on {} as the {:?}", who.id, team_name(who.team()), class);
        let body = spawn_player(&mut commands, spawn, &who, who.color(&start), class, &rules, &catalog, default());
        commands.entity(body).insert((BotOf(seat), BotIntent::default(), BotRoute::default(), BotStride::default(), costs, mind, BotSenses::default(), BotThought::default(), BotAim::default(), Name::new("Bot")));
    }
}

/// Copy each player's settings onto their body, on the authority, which is
/// where they are acted on. Compared first, so a still body is not a changed
/// one.
#[allow(clippy::type_complexity)]
fn apply_player_settings(
    ours: Option<Res<PlayerSettings>>,
    links: Query<&ClientSettings>,
    mut bodies: Query<(&mut AutoReload, Has<LocalPlayer>, Option<&ControlledBy>), With<Player>>,
) {
    let unset = PlayerSettings::default();
    for (mut auto, local, owner) in &mut bodies {
        let link = owner.and_then(|owner| links.get(owner.owner).ok());
        let wanted = AutoReload(settings_of(local, link, ours.as_deref(), &unset).auto_reload);
        if *auto != wanted {
            *auto = wanted;
        }
    }
}

/// Recognize the body the server says is ours, by `Controlled` (the receiver
/// half of `ControlledBy`). The server predicts a body only to its
/// controller, so `LocalPlayer`, `InputMarker` and `Simulated` belong on the
/// same entity.
fn claim_our_own_body(
    mut commands: Commands,
    ours: Query<Entity, (Added<Controlled>, With<Player>, Without<LocalPlayer>)>,
) {
    for body in &ours {
        info!("The server has given us a body");
        commands.entity(body).insert((
            LocalPlayer,
            Simulated,
            InputMarker::<crate::game::player::PlayerInput>::default(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::common::damage::{Damageable, PlayerId};
    use crate::common::player_color::PlayerColor;
    use crate::common::team::Team;
    use crate::tool::room::Room;

    fn a_map(world: &mut World) {
        let room = Room::new(Vec3::new(-8.0, 0.0, -8.0), Vec3::new(8.0, 6.0, 8.0));
        let mut collision = CollisionWorld::default();
        collision.rebuild(std::slice::from_ref(&room));
        world.insert_resource(collision);
        world.init_resource::<NextPlayerId>();
        // The real catalog, so test bodies are armed as in a round.
        world.insert_resource(crate::common::weapon_file::default_catalog());
        // One class, so nobody is asked for one before their body.
        world.insert_resource(GameRules(ModeRules { classes: vec![crate::common::class::Class::Mercenary], ..default() }));
        world.spawn(room);
        world.spawn((Transform::from_xyz(2.0, 0.0, -3.0), SpawnPointMarker));
    }

    /// One pass of the rule. No `NetRole` means a solo game.
    fn a_turn(world: &mut World) {
        world.run_system_once(give_bodies_to_whoever_needs_one).unwrap();
        world.flush();
    }

    /// Meets us, then takes a seat, as the picker would.
    fn sit_down(world: &mut World, seat: Seat) {
        a_turn(world);
        world.resource_mut::<OurIdentity>().0.seat = seat;
    }

    /// The host's is dropped by `enter_play`; this is the same for a client.
    #[test]
    fn a_new_match_forgets_every_clients_identity() {
        let mut world = World::new();
        let who = Identity { id: PlayerId(4), seat: Seat::Playing(None), color: 2, class: None };
        let link = world.spawn(who).id();

        world.run_system_once(forget_client_identities).unwrap();
        world.flush();
        assert!(world.get::<Identity>(link).is_none(), "the client is the same player next match");
    }

    #[test]
    fn nobody_choosing_a_team_is_given_a_body() {
        let mut world = World::new();
        a_map(&mut world);

        for _ in 0..3 {
            a_turn(&mut world);
        }
        assert_eq!(world.resource::<OurIdentity>().0.seat, Seat::Choosing);
        assert_eq!(world.query_filtered::<(), With<Player>>().iter(&world).count(), 0);
    }

    #[test]
    fn whoever_has_no_body_gets_one() {
        let mut world = World::new();
        a_map(&mut world);
        sit_down(&mut world, Seat::Playing(Some(Team::Red)));

        a_turn(&mut world);

        let (placed, team) = world
            .query_filtered::<(&Transform, &Team), (With<Player>, With<PlayerId>)>()
            .single(&world)
            .unwrap();
        assert_eq!(*team, Team::Red, "the first player was put on nobody's side");
        assert!(
            (placed.translation.x - 2.0).abs() < 0.01
                && (placed.translation.z + 3.0).abs() < 0.01,
            "not put on the spawn point: {}",
            placed.translation
        );
    }

    /// Breaks if a bot is served differently from a person: a seat gets a body it drives, the
    /// identity stays on the seat across a death, and the seat going takes the body with it.
    #[test]
    fn a_bot_seat_is_served_a_body_like_a_client() {
        use crate::game::bot::{BotOf, BotSeat};
        let mut world = World::new();
        a_map(&mut world);
        // The host has chosen Red, so the bot, which has no picker, takes the other side.
        // Seated after, or the bot is seated beside nobody and tosses a coin.
        sit_down(&mut world, Seat::Playing(Some(Team::Red)));
        let seat = world.spawn(BotSeat).id();
        a_turn(&mut world);
        let bots = |world: &mut World| world.query_filtered::<(Entity, &BotOf, &PlayerId), (With<Player>, With<Simulated>)>().iter(world).map(|(body, of, id)| (body, of.0, *id)).collect::<Vec<_>>();
        let first = bots(&mut world);
        assert_eq!(first.len(), 1, "the seat was not given exactly one body");
        assert_eq!(first[0].1, seat);
        let who = *world.get::<Identity>(seat).expect("the identity is not on the seat");
        assert_eq!(first[0].2, who.id);
        assert_eq!(who.seat, Seat::Playing(Some(Team::Blue)), "the bot did not take the open side");
        assert_eq!(world.query_filtered::<(), (With<Player>, With<LocalPlayer>)>().iter(&world).count(), 1, "the bot took the host's place");

        world.despawn(first[0].0);
        a_turn(&mut world);
        let second = bots(&mut world);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].2, who.id, "a bot came back as somebody else");
        let temperament = world.get::<crate::game::bot::RouteCosts>(seat).copied();
        assert!(temperament.is_some(), "the seat holds no temperament");
        let reborn = world.get::<crate::game::bot::RouteCosts>(second[0].0).copied().unwrap();
        assert_eq!(crate::game::bot::RouteCosts { beliefs: 0, ..reborn }, crate::game::bot::RouteCosts { beliefs: 0, ..temperament.unwrap() }, "a bot came back with a different temperament");
    }

    fn a_link_asking_for(world: &mut World, chosen: crate::common::player_loadouts::ChosenLoadout) -> Entity {
        use crate::game::loadout_choice::{ChosenLoadouts, ClientLoadouts};
        let who = Identity { id: PlayerId(7), seat: Seat::Playing(None), color: 0, class: None };
        world
            .spawn((ClientOf, Connected, RemoteId(PeerId::Netcode(7)), who, ClientLoadouts(ChosenLoadouts(vec![("mercenary".into(), chosen)]))))
            .id()
    }

    fn carried_by_the_body_of(world: &mut World, link: Entity) -> (Vec<crate::common::weapon::WeaponId>, Option<String>) {
        let mut bodies = world.query::<(&ControlledBy, &crate::common::weapon::Equipped, &crate::game::hat::Cosmetics)>();
        let (_, equipped, cosmetics) = bodies.iter(world).find(|(owned, ..)| owned.owner == link).expect("the client was given no body");
        (equipped.carried().to_vec(), cosmetics.hat.clone())
    }

    fn ids(keys: &[&str]) -> Vec<crate::common::weapon::WeaponId> {
        keys.iter().map(|key| crate::common::weapon::WeaponId::of(key)).collect()
    }

    #[test]
    fn a_client_spawns_with_the_loadout_it_chose() {
        use crate::common::player_loadouts::{Choice, ChosenLoadout};
        let mut world = World::new();
        a_map(&mut world);
        world.insert_resource(crate::game::loadout_choice::HatProps::default());
        let mut chosen = ChosenLoadout { hat: Choice::Empty, ..default() };
        chosen.slots[0] = Choice::Named("shotgun".into());
        chosen.slots[1] = Choice::Named("pistol".into());
        chosen.slots[3] = Choice::Empty;
        let link = a_link_asking_for(&mut world, chosen);
        a_turn(&mut world);

        let (carried, hat) = carried_by_the_body_of(&mut world, link);
        assert_eq!(carried, ids(&["shotgun", "pistol", "pill_launcher", "rpg"]));
        assert_eq!(hat, None);
    }

    /// `shotgun` exists, and the Mercenary's secondary does not permit it.
    #[test]
    fn a_weapon_the_server_lacks_is_skipped() {
        use crate::common::player_loadouts::{Choice, ChosenLoadout};
        let mut world = World::new();
        a_map(&mut world);
        let mut chosen = ChosenLoadout::default();
        chosen.slots[0] = Choice::Named("no_such_gun".into());
        chosen.slots[1] = Choice::Named("shotgun".into());
        let link = a_link_asking_for(&mut world, chosen);
        a_turn(&mut world);

        let (carried, _) = carried_by_the_body_of(&mut world, link);
        assert_eq!(carried, ids(&["flamethrower", "pill_launcher", "rpg"]));
    }

    #[test]
    fn a_hat_the_server_lacks_is_skipped() {
        use crate::common::player_loadouts::{Choice, ChosenLoadout};
        use crate::game::loadout_choice::HatProps;
        for (known, worn) in [(HatProps::default(), None), (HatProps::knowing(&["bowler"]), Some("bowler".to_owned()))] {
            let mut world = World::new();
            a_map(&mut world);
            world.insert_resource(known);
            let link = a_link_asking_for(&mut world, ChosenLoadout { hat: Choice::Named("bowler".into()), ..default() });
            a_turn(&mut world);
            assert_eq!(carried_by_the_body_of(&mut world, link).1, worn);
        }
    }

    /// Our own loadout is read from the resource, and a bot's from nowhere.
    #[test]
    fn a_bot_takes_the_defaults() {
        use crate::common::class::Class;
        use crate::common::player_loadouts::{Choice, PlayerLoadouts};
        use crate::common::weapon::{Equipped, Slot};
        use crate::game::bot::{BotOf, BotSeat};
        use crate::game::hat::Cosmetics;
        let mut world = World::new();
        a_map(&mut world);
        let mut ours = PlayerLoadouts::default();
        ours.edit(Class::Mercenary).weapons[0].set(Slot::Secondary, Choice::Empty);
        ours.edit(Class::Mercenary).cosmetics[0].hat = Choice::Empty;
        world.insert_resource(ours);
        sit_down(&mut world, Seat::Playing(None));
        world.spawn(BotSeat);
        a_turn(&mut world);

        let defaults = world.resource::<WeaponCatalog>().starting_equipment(Class::Mercenary, None).0;
        let (bot, hat) = world.query_filtered::<(&Equipped, &Cosmetics), With<BotOf>>().single(&world).expect("the bot has no body");
        assert_eq!(bot.carried(), defaults.carried());
        assert_eq!(hat.hat, world.resource::<WeaponCatalog>().loadout(Class::Mercenary).and_then(|loadout| loadout.hat.clone()));
        let (us, hat) = world.query_filtered::<(&Equipped, &Cosmetics), With<LocalPlayer>>().single(&world).expect("we have no body");
        assert_eq!(us.carried(), ids(&["flamethrower", "pill_launcher", "rpg"]));
        assert_eq!(hat.hat, None);
    }

    /// Breaks if a bot rolls a new class on each life rather than once for the match.
    #[test]
    fn a_bot_keeps_the_class_it_rolled_across_lives() {
        use crate::common::class::Class;
        use crate::game::bot::{BotOf, BotSeat};
        let mut world = World::new();
        a_map(&mut world);
        // Two armed classes, so a roll per life would change it about half the time.
        world.insert_resource(GameRules(ModeRules { classes: vec![Class::Mercenary, Class::Scout], ..default() }));
        let seat = world.spawn(BotSeat).id();
        let mut classes = Vec::new();
        for _ in 0..12 {
            a_turn(&mut world);
            let (body, class) = world.query_filtered::<(Entity, &Class), With<BotOf>>().single(&world).unwrap();
            classes.push(*class);
            world.despawn(body);
        }
        assert_eq!(world.get::<Identity>(seat).unwrap().class, Some(classes[0]), "the seat does not hold the class");
        assert!(classes.iter().all(|class| *class == classes[0]), "the bot changed class between lives: {classes:?}");
    }

    /// Dead, nobody is owed a body until the timer runs out.
    #[test]
    fn the_dead_wait_out_their_respawn_timer() {
        let mut world = World::new();
        a_map(&mut world);
        let us = Identity { id: PlayerId(7), seat: Seat::Playing(Some(Team::Red)), color: 0, class: None };
        world.insert_resource(OurIdentity(us));
        world.init_resource::<RespawnTimers>();
        world.resource_mut::<RespawnTimers>().0.insert(us.id, RoundSettings::default().respawn_time);

        a_turn(&mut world);
        assert_eq!(world.query_filtered::<(), With<Player>>().iter(&world).count(), 0);

        world.resource_mut::<RespawnTimers>().0.clear();
        a_turn(&mut world);
        assert_eq!(world.query_filtered::<(), With<Player>>().iter(&world).count(), 1);
    }

    /// Breaks if a body is handed out while its player has the team or class picker up.
    #[test]
    fn nobody_comes_back_while_at_a_picker() {
        let mut world = World::new();
        a_map(&mut world);
        let us = Identity { id: PlayerId(7), seat: Seat::Playing(Some(Team::Red)), color: 0, class: None };
        world.insert_resource(OurIdentity(us));
        world.insert_resource(AtAPicker(true));

        a_turn(&mut world);
        assert_eq!(world.query_filtered::<(), With<Player>>().iter(&world).count(), 0, "a body came back under the picker");

        world.insert_resource(AtAPicker(false));
        a_turn(&mut world);
        assert_eq!(world.query_filtered::<(), With<Player>>().iter(&world).count(), 1);
    }

    /// Breaks if dying allocates a new id or team.
    #[test]
    fn a_new_life_keeps_the_same_identity() {
        let mut world = World::new();
        a_map(&mut world);
        sit_down(&mut world, Seat::Playing(Some(Team::Red)));

        let mut lives = Vec::new();
        for _ in 0..3 {
            a_turn(&mut world);
            let body = world
                .query_filtered::<Entity, With<Player>>()
                .single(&world)
                .unwrap();
            lives.push((*world.get::<PlayerId>(body).unwrap(), *world.get::<Team>(body).unwrap()));
            world.despawn(body);
        }

        assert_eq!(lives[0], lives[1], "a life cost the player their identity");
        assert_eq!(lives[1], lives[2], "a life cost the player their identity");
    }

    /// The rule runs every frame, so this breaking fills the map with bodies.
    #[test]
    fn a_living_body_is_not_joined_by_another() {
        let mut world = World::new();
        a_map(&mut world);
        sit_down(&mut world, Seat::Playing(Some(Team::Red)));

        for _ in 0..4 {
            a_turn(&mut world);
        }

        assert_eq!(world.query_filtered::<(), With<Player>>().iter(&world).count(), 1);
    }

    /// Breaks if a body at zero health, not yet reaped, gets a second body
    /// beside it.
    #[test]
    fn a_body_at_zero_health_is_still_a_body() {
        let mut world = World::new();
        a_map(&mut world);
        sit_down(&mut world, Seat::Playing(Some(Team::Red)));
        a_turn(&mut world);

        let body = world.query_filtered::<Entity, With<Player>>().single(&world).unwrap();
        world.get_mut::<Damageable>(body).unwrap().apply(1000);
        a_turn(&mut world);

        assert_eq!(world.query_filtered::<(), With<Player>>().iter(&world).count(), 1);
    }

    #[test]
    fn without_teams_a_body_has_no_side_but_a_color_and_the_modes_loadout() {
        let mut world = World::new();
        a_map(&mut world);
        let wrench = crate::common::weapon::WeaponId::of("stop_sign");
        world.insert_resource(GameRules(ModeRules { teams: false, classes: vec![crate::common::class::Class::Mercenary], loadout: Some(vec![wrench]), ..default() }));
        sit_down(&mut world, Seat::Playing(None));

        a_turn(&mut world);

        let body = world.query_filtered::<Entity, With<Player>>().single(&world).unwrap();
        assert!(world.get::<Team>(body).is_none(), "put on a side in a mode without teams");
        let start = *world.resource::<HueStart>();
        assert_eq!(world.get::<PlayerColor>(body), Some(&PlayerColor::nth(start.0, 0)));
        assert_eq!(world.get::<crate::common::weapon::Equipped>(body).unwrap().held(), Some(wrench));
    }

    #[test]
    fn a_new_life_keeps_its_color() {
        let mut world = World::new();
        a_map(&mut world);
        sit_down(&mut world, Seat::Playing(Some(Team::Red)));

        a_turn(&mut world);
        let body = world.query_filtered::<Entity, With<Player>>().single(&world).unwrap();
        let first = *world.get::<PlayerColor>(body).unwrap();
        world.despawn(body);
        a_turn(&mut world);

        let body = world.query_filtered::<Entity, With<Player>>().single(&world).unwrap();
        assert_eq!(*world.get::<PlayerColor>(body).unwrap(), first);
    }

    #[test]
    fn a_map_without_a_spawn_point_still_puts_you_somewhere() {
        let mut world = World::new();
        a_map(&mut world);
        sit_down(&mut world, Seat::Playing(Some(Team::Red)));
        let marker = world
            .query_filtered::<Entity, With<SpawnPointMarker>>()
            .single(&world)
            .unwrap();
        world.despawn(marker);

        a_turn(&mut world);

        assert_eq!(world.query_filtered::<(), With<Player>>().iter(&world).count(), 1);
    }
}
