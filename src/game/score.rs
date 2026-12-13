//! What each player did this round, the frag limit, and the scoreboard. See "Scoring" in
//! [documentation/arena.md](../../documentation/arena.md).
//!
//! A score belongs to the player, not the body, so it lives on a
//! [`Standing`] entity of its own: one per identity, kept in step with who is
//! here by [`keep_standings`] on the authority and replicated to everybody.
//! Cleared on entering Play rather than leaving it, so the last round's
//! standings are still there in the editor.

use std::cmp::Reverse;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::app_mode::AppMode;
use crate::common::bot_names::{is_blank, BotNames};
use crate::common::damage::{DamageDealt, DamageSource, Died, Healed, PlayerId};
use crate::common::fonts::DisplayFont;
use crate::common::game_rules::GameRules;
use crate::common::match_phase::MatchPhase;
use crate::common::net::NetSystems;
use crate::common::player_color::PlayerColor;
use crate::common::round_settings::RoundSettings;
use crate::common::swatch::Swatch;
use crate::common::player_settings::{settings_of, ClientSettings, PlayerSettings};
use crate::common::team::Team;
use crate::game::body_mesh::body_look;
use crate::game::chat::{ChatEntry, MultiKill, RoundEvent, Speaker, Streak};
use crate::game::damage::DamageSystems;
use crate::game::player::{Player, Viewed};
use crate::game::respawn::{HueStart, Identity, OurIdentity};
use crate::game::rounds::RoundHistory;
use crate::get;

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[require(crate::common::net::Networked)]
pub struct Standing {
    pub id: PlayerId,
    /// As the player set it, already cleaned; empty is unnamed.
    pub name: String,
    pub team: Option<Team>,
    pub color: PlayerColor,
    /// What the frag limit counts. Negative is possible: killing yourself
    /// costs one.
    pub frags: i32,
    /// Other people killed; unlike `frags`, a suicide takes none away.
    pub kills: u32,
    pub assists: u32,
    pub deaths: u32,
    /// To other players, armor included; not to yourself or to a crate.
    pub damage_dealt: u32,
    /// From anything, yourself included.
    pub damage_taken: u32,
    /// Given, to yourself or anybody else.
    pub healing: u32,
    /// Other people killed since this player last died.
    pub streak: u32,
    /// False for a creep's: its frags reach no frag limit and win nothing.
    pub scores: bool,
    /// Seconds on the fixed clock of this life's kills in the last [`MULTI_KILL_SECONDS`].
    /// Only the authority keeps them.
    #[serde(skip)]
    pub kill_times: Vec<f32>,
}

/// Seconds within which kills count as one multi-kill.
pub const MULTI_KILL_SECONDS: f32 = 10.0;

/// What a round's points are made of. Every machine works them out from the
/// replicated counts, so they are never sent.
pub const POINTS_PER_KILL: i32 = 2;
pub const POINTS_PER_ASSIST: i32 = 1;
pub const POINTS_PER_DEATH: i32 = -1;
pub const HEALING_PER_POINT: u32 = 150;
pub const DAMAGE_PER_POINT: u32 = 300;

impl Standing {
    fn of(who: &Identity, name: &str, start: &HueStart) -> Self {
        Self {
            id: who.id,
            name: name.to_owned(),
            team: who.team(),
            color: who.color(start),
            frags: 0,
            kills: 0,
            assists: 0,
            deaths: 0,
            damage_dealt: 0,
            damage_taken: 0,
            healing: 0,
            streak: 0,
            scores: true,
            kill_times: Vec::new(),
        }
    }

    /// What players are ranked by. Partial hundreds of damage and healing
    /// count for nothing. Negative for somebody who dies more than they score.
    pub fn points(&self) -> i32 {
        POINTS_PER_KILL * self.kills as i32
            + POINTS_PER_ASSIST * self.assists as i32
            + POINTS_PER_DEATH * self.deaths as i32
            + (self.healing / HEALING_PER_POINT) as i32
            + (self.damage_dealt / DAMAGE_PER_POINT) as i32
    }

    /// What a scoreboard shows: never below zero, though the ranking still
    /// tells a −3 from a −1.
    pub fn shown_points(&self) -> u32 {
        self.points().max(0) as u32
    }

    /// The frags the HUD shows, floored at zero as `shown_points` is.
    pub fn shown_frags(&self) -> u32 {
        self.frags.max(0) as u32
    }

    /// What a row says: the name, or "Player {id}" for somebody unnamed.
    pub fn display_name(&self) -> String {
        match self.name.is_empty() {
            true => get!("scoreboard.player", "id", self.id.0),
            false => self.name.clone(),
        }
    }

    /// What their HUD and panels are painted in.
    pub fn hud_swatch(&self) -> Swatch {
        Swatch::of_body(self.team, Some(self.color))
    }

    /// The same rule a body is drawn by, so a row matches its body.
    pub fn swatch(&self) -> Color {
        body_look(self.team.as_ref(), Some(&self.color), None, None).color
    }

    pub fn speaker(&self) -> Speaker {
        Speaker { id: self.id, name: self.name.clone(), team: self.team, color: Some(self.color) }
    }

    /// `now` is seconds on the fixed clock. Returns what the chat announces of the killer.
    fn count(standings: &mut [Mut<Standing>], died: &Died, now: f32) -> Vec<RoundEvent> {
        let mut feats = Vec::new();
        let Some(victim) = died.victim_id else { return feats };
        // A body with no standing (a grid's dummy) is nobody's frag.
        let Some(index) = standings.iter().position(|standing| standing.id == victim) else { return feats };
        standings[index].deaths += 1;
        standings[index].streak = 0;
        standings[index].kill_times.clear();
        match died.killer {
            DamageSource::Player(killer) if killer != victim => {
                if let Some(killer) = standings.iter_mut().find(|standing| standing.id == killer) {
                    killer.frags += 1;
                    killer.kills += 1;
                    killer.streak += 1;
                    killer.kill_times.retain(|&at| now - at <= MULTI_KILL_SECONDS);
                    killer.kill_times.push(now);
                    if let Some(multi) = MultiKill::of(killer.kill_times.len() as u32) {
                        feats.push(RoundEvent::MultiKill { who: killer.speaker(), multi });
                    }
                    if let Some(streak) = Streak::at(killer.streak) {
                        feats.push(RoundEvent::Streak { who: killer.speaker(), streak });
                    }
                }
            }
            // Yourself, or the map.
            _ => standings[index].frags -= 1,
        }
        if let Some(DamageSource::Player(helper)) = died.assist
            && helper != victim
            && died.killer != DamageSource::Player(helper)
            && let Some(helper) = standings.iter_mut().find(|standing| standing.id == helper)
        {
            helper.assists += 1;
        }
        feats
    }
}

/// Most frags first, then fewest deaths, then by id, so every machine draws
/// the same order.
pub fn ranked<'a>(standings: impl IntoIterator<Item = &'a Standing>) -> Vec<&'a Standing> {
    let mut ranked: Vec<&Standing> = standings.into_iter().collect();
    ranked.sort_by_key(|standing| (Reverse(standing.frags), standing.deaths, standing.id));
    ranked
}

/// Most points first, then most kills, then fewest deaths, then by id.
pub fn ranked_by_points<'a>(standings: impl IntoIterator<Item = &'a Standing>) -> Vec<&'a Standing> {
    let mut ranked: Vec<&Standing> = standings.into_iter().collect();
    ranked.sort_by_key(|standing| (Reverse(standing.points()), Reverse(standing.kills), standing.deaths, standing.id));
    ranked
}

pub struct ScorePlugin;

impl Plugin for ScorePlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::net::NetSetsExt::net_sets_in(app, OnEnter(AppMode::Play));
        // Also `DamagePlugin`'s; here too for an app without weapons.
        app.add_message::<Died>()
            .add_message::<DamageDealt>()
            .add_message::<ChatEntry>()
            .add_message::<Healed>()
            .add_systems(Startup, crate::common::bot_names::load_bot_names)
            .add_systems(
                FixedUpdate,
                // Before the reaping, while a hit's target still says who it was.
                (record_damage, record_frags)
                    .chain()
                    .run_if(crate::common::match_phase::live)
                    .after(crate::game::death::announce_the_dead)
                    .before(crate::game::death::reap_the_dead)
                    .in_set(DamageSystems::Resolve),
            )
            .add_systems(Update, record_healing.run_if(in_state(AppMode::Play)).run_if(crate::common::match_phase::live).in_set(NetSystems::Authority))
        .add_systems(
            Update,
            (keep_standings.run_if(standings_may_be_out_of_step), end_the_round_at_the_frag_limit)
                .chain()
                .run_if(in_state(AppMode::Play))
                .in_set(NetSystems::Authority),
        )
        .add_systems(OnEnter(AppMode::Play), clear_standings.in_set(NetSystems::Authority))
        .add_systems(Update, end_the_round_at_the_time_limit.run_if(in_state(AppMode::Play)).in_set(NetSystems::Authority))
        .add_systems(
            Update,
            (spawn_the_scoreboard, fill_in_the_scoreboard).chain().run_if(in_state(AppMode::Play)),
        )
        .add_systems(OnExit(AppMode::Play), despawn_the_scoreboard);
    }
}

pub(crate) fn clear_standings(mut commands: Commands, standings: Query<Entity, With<Standing>>) {
    for standing in &standings {
        commands.entity(standing).despawn();
    }
}

/// Whether anything [`keep_standings`] reads has changed: an identity, a name, the hue start,
/// or a standing gone (the round's clear). A resource's removal shows only as its absence, so
/// whether each was there is remembered.
#[allow(clippy::too_many_arguments)]
fn standings_may_be_out_of_step(
    us: Option<Res<OurIdentity>>,
    our_settings: Option<Res<PlayerSettings>>,
    start: Option<Res<HueStart>>,
    identities: Query<(), Changed<Identity>>,
    settings: Query<(), Changed<ClientSettings>>,
    mut gone_identities: RemovedComponents<Identity>,
    mut gone_settings: RemovedComponents<ClientSettings>,
    mut gone_standings: RemovedComponents<Standing>,
    mut present: Local<(bool, bool, bool)>,
) -> bool {
    let now = (us.is_some(), our_settings.is_some(), start.is_some());
    let toggled = *present != now;
    *present = now;
    let gone = gone_identities.read().count() + gone_settings.read().count() + gone_standings.read().count() > 0;
    toggled
        || gone
        || us.is_some_and(|us| us.is_changed())
        || our_settings.is_some_and(|settings| settings.is_changed())
        || start.is_some_and(|start| start.is_changed())
        || !identities.is_empty()
        || !settings.is_empty()
}

/// One standing per identity, keyed on absence like the bodies are: a player
/// with none gets one, a standing with nobody behind it goes.
fn keep_standings(
    mut commands: Commands,
    us: Option<Res<OurIdentity>>,
    our_settings: Option<Res<PlayerSettings>>,
    links: Query<(&Identity, Option<&ClientSettings>, Has<crate::game::creep::CreepSeat>)>,
    start: Option<Res<HueStart>>,
    bot_names: Option<Res<BotNames>>,
    mut standings: Query<(Entity, &mut Standing)>,
) {
    // Made in the same command flush as the first identity.
    let Some(start) = start else { return };
    let unset = PlayerSettings::default();
    // Nobody choosing a team or watching is in the round.
    let creeps: Vec<PlayerId> = links.iter().filter(|(.., creep)| *creep).map(|(who, ..)| who.id).collect();
    let given: Vec<(Identity, &str)> = links
        .iter()
        .map(|(who, link, _)| (*who, settings_of(false, link, None, &unset).name.as_str()))
        .chain(us.map(|us| (us.0, settings_of(true, None, our_settings.as_deref(), &unset).name.as_str())))
        .filter(|(who, _)| who.seat.is_playing())
        .collect();
    // A blank name is dealt one nobody here has; a name already dealt is kept while it stays free.
    let mut taken: Vec<&str> = given.iter().map(|(_, name)| *name).filter(|name| !is_blank(name)).collect();
    let mut here: Vec<(Identity, String)> = Vec::with_capacity(given.len());
    for (who, name) in &given {
        if !is_blank(name) {
            here.push((*who, (*name).to_owned()));
            continue;
        }
        let held = standings.iter().find(|(_, standing)| standing.id == who.id).map(|(_, standing)| standing.name.as_str());
        let dealt = bot_names.as_deref().and_then(|names| names.deal(who.id, held, &taken));
        taken.extend(dealt);
        here.push((*who, dealt.unwrap_or_default().to_owned()));
    }

    for (entity, mut standing) in &mut standings {
        match here.iter().find(|(who, _)| who.id == standing.id) {
            None => commands.entity(entity).despawn(),
            Some((who, name)) => {
                let color = who.color(&start);
                // Compared first: a written `Standing` is a packet.
                if standing.team != who.team() || standing.color != color || standing.name != *name {
                    standing.team = who.team();
                    standing.color = color;
                    name.clone_into(&mut standing.name);
                }
            }
        }
    }

    for (who, name) in &here {
        if standings.iter().any(|(_, standing)| standing.id == who.id) {
            continue;
        }
        let standing = Standing { scores: !creeps.contains(&who.id), ..Standing::of(who, name, &start) };
        commands.spawn((standing, Name::new("Standing")));
    }
}

fn record_frags(
    mut died: MessageReader<Died>,
    time: Res<Time>,
    mut standings: Query<&mut Standing>,
    mut chat: MessageWriter<ChatEntry>,
) {
    if died.is_empty() {
        return;
    }
    let mut standings: Vec<Mut<Standing>> = standings.iter_mut().collect();
    for died in died.read() {
        for feat in Standing::count(&mut standings, died, time.elapsed_secs()) {
            info!("{}", feat.words());
            chat.write(ChatEntry::Round(feat));
        }
    }
}

fn record_damage(
    mut dealt: MessageReader<DamageDealt>,
    ids: Query<&PlayerId>,
    mut standings: Query<&mut Standing>,
) {
    for hit in dealt.read() {
        if hit.amount == 0 {
            continue;
        }
        let Ok(&victim) = ids.get(hit.target) else { continue };
        let dealer = match hit.source {
            DamageSource::Player(dealer) if dealer != victim => Some(dealer),
            _ => None,
        };
        let mut left = 1 + dealer.is_some() as u8;
        for mut standing in &mut standings {
            if standing.id == victim {
                standing.damage_taken += hit.amount;
                left -= 1;
            } else if Some(standing.id) == dealer {
                standing.damage_dealt += hit.amount;
                left -= 1;
            }
            if left == 0 {
                break;
            }
        }
    }
}

fn record_healing(mut healed: MessageReader<Healed>, mut standings: Query<&mut Standing>) {
    for heal in healed.read() {
        if let Some(mut standing) = standings.iter_mut().find(|standing| standing.id == heal.healer) {
            standing.healing += heal.amount;
        }
    }
}

/// Ends a live match into its post-game; with no match cycle, back to the editor, through the
/// transition F5 uses, so `match_state` carries everybody with it.
struct RoundEnd<'w> {
    phase: Option<Res<'w, State<MatchPhase>>>,
    next_phase: Option<ResMut<'w, NextState<MatchPhase>>>,
    next: ResMut<'w, NextState<AppMode>>,
}

impl RoundEnd<'_> {
    /// Whether a limit may end the round now: live, and nothing else already pending.
    fn may_end(&self) -> bool {
        match (&self.phase, &self.next_phase) {
            (Some(phase), Some(next)) => *phase.get() == MatchPhase::Live && matches!(**next, NextState::Unchanged),
            _ => !matches!(*self.next, NextState::Pending(_)),
        }
    }

    fn end(&mut self) {
        match (&self.phase, self.next_phase.as_mut()) {
            (Some(_), Some(next)) => next.set(MatchPhase::PostGame),
            _ => self.next.set(AppMode::Editor),
        }
    }
}

fn end_the_round_at_the_frag_limit(
    settings: Option<Res<RoundSettings>>,
    standings: Query<&Standing>,
    history: Option<ResMut<RoundHistory>>,
    phase: Option<Res<State<MatchPhase>>>,
    next_phase: Option<ResMut<NextState<MatchPhase>>>,
    next: ResMut<NextState<AppMode>>,
) {
    let Some(limit) = settings.and_then(|settings| settings.frag_limit) else { return };
    let Some(winner) = standings.iter().find(|standing| standing.scores && standing.frags >= limit as i32) else { return };
    let mut end = RoundEnd { phase, next_phase, next };
    if !end.may_end() {
        return;
    }
    info!("{} reached {limit} frags; the round is over", winner.id);
    if let Some(mut history) = history {
        history.run_out();
    }
    end.end();
}

/// On the clock [`RoundHistory`] records a round's length by, so a limit of five minutes is a
/// round the Rounds tab says lasted five.
fn end_the_round_at_the_time_limit(
    settings: Option<Res<RoundSettings>>,
    history: Option<ResMut<RoundHistory>>,
    time: Res<Time<Real>>,
    phase: Option<Res<State<MatchPhase>>>,
    next_phase: Option<ResMut<NextState<MatchPhase>>>,
    next: ResMut<NextState<AppMode>>,
) {
    let Some(limit) = settings.and_then(|settings| settings.time_limit) else { return };
    let Some(mut history) = history else { return };
    let Some(elapsed) = history.elapsed(time.elapsed_secs()) else { return };
    let mut end = RoundEnd { phase, next_phase, next };
    if elapsed < limit || !end.may_end() {
        return;
    }
    info!("{limit} seconds are up; the round is over");
    history.run_out();
    end.end();
}

const ROW_TEXT: f32 = 20.0;
const SWATCH: f32 = 14.0;
const FRAGS_WIDTH: f32 = 28.0;
const MARGIN: f32 = 16.0;

#[derive(Component)]
struct Scoreboard;

/// Up with the round, like the HUD, so a spectator has one too.
fn spawn_the_scoreboard(mut commands: Commands, existing: Query<(), With<Scoreboard>>) {
    if !existing.is_empty() {
        return;
    }
    commands.spawn((
        Scoreboard,
        crate::game::hud::GameHud,
        crate::game::postcards::KeptClear,
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(MARGIN),
            top: Val::Px(MARGIN),
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(2.0),
            padding: UiRect::all(Val::Px(6.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.35)),
        Pickable::IGNORE,
        Name::new("Scoreboard"),
    ));
}

/// What one row of the top-left board shows, compared so a hit, which changes
/// only the damage totals, rebuilds nothing.
#[derive(PartialEq)]
struct BoardRow {
    id: PlayerId,
    name: String,
    team: Option<Team>,
    hue: u32,
    frags: u32,
    ours: bool,
}

/// Rebuilt only when what a row shows changes, a standing comes or goes, or
/// whose row is lit does: ours, or the body a spectator watches.
#[allow(clippy::too_many_arguments)]
fn fill_in_the_scoreboard(
    mut commands: Commands,
    rules: Res<GameRules>,
    font: Res<DisplayFont>,
    standings: Query<&Standing>,
    changed: Query<(), Changed<Standing>>,
    mut removed: RemovedComponents<Standing>,
    us: Query<&PlayerId, (Viewed, With<Player>)>,
    mut boards: Query<(Entity, &mut Node, Option<&Children>), With<Scoreboard>>,
    mut drawn: Local<Option<(Entity, Option<PlayerId>, Vec<BoardRow>)>>,
) {
    let gone = removed.read().count() > 0;
    let Ok((board, mut node, rows)) = boards.single_mut() else { return };

    let display = if rules.frag_limit.is_some() { Display::Flex } else { Display::None };
    let shown_again = node.display != display;
    if shown_again {
        node.display = display;
    }
    if display == Display::None {
        return;
    }

    let ours = us.single().ok().copied();
    let fresh = drawn.as_ref().is_none_or(|(drawn_on, drawn_for, _)| *drawn_on != board || *drawn_for != ours);
    if !fresh && !shown_again && !gone && changed.is_empty() {
        return;
    }
    let ranked = ranked(standings.iter());
    let wanted: Vec<BoardRow> = ranked
        .iter()
        .map(|standing| BoardRow {
            id: standing.id,
            name: standing.name.clone(),
            team: standing.team,
            hue: standing.color.hue.to_bits(),
            frags: standing.shown_frags(),
            ours: Some(standing.id) == ours,
        })
        .collect();
    if !fresh && drawn.as_ref().is_some_and(|(_, _, rows)| *rows == wanted) {
        return;
    }
    *drawn = Some((board, ours, wanted));

    if let Some(rows) = rows {
        for row in rows {
            commands.entity(*row).despawn();
        }
    }
    commands.entity(board).with_children(|board| {
        for standing in ranked {
            board.spawn(row(standing, Some(standing.id) == ours, &font.0));
        }
    });
}

fn row(standing: &Standing, ours: bool, font: &Handle<Font>) -> impl Bundle {
    let text = |value: String| {
        (
            Text::new(value),
            TextFont { font: font.into(), font_size: bevy::text::FontSize::Px(ROW_TEXT), ..default() },
            TextColor(Color::WHITE),
            Pickable::IGNORE,
        )
    };
    (
        Node {
            column_gap: Val::Px(8.0),
            align_items: AlignItems::Center,
            padding: UiRect::horizontal(Val::Px(4.0)),
            ..default()
        },
        BackgroundColor(if ours { Color::srgba(1.0, 1.0, 1.0, 0.18) } else { Color::NONE }),
        Pickable::IGNORE,
        children![
            (
                Node { width: Val::Px(SWATCH), height: Val::Px(SWATCH), ..default() },
                BackgroundColor(standing.swatch()),
                Pickable::IGNORE,
            ),
            // Rows stretch to the widest, so a growing name puts every row's frags at the right edge.
            (
                Node { min_width: Val::Px(120.0), flex_grow: 1.0, ..default() },
                Pickable::IGNORE,
                children![text(standing.display_name())],
            ),
            (
                Node { min_width: Val::Px(FRAGS_WIDTH), justify_content: JustifyContent::FlexEnd, ..default() },
                Pickable::IGNORE,
                children![text(standing.shown_frags().to_string())],
            ),
        ],
    )
}

fn despawn_the_scoreboard(mut commands: Commands, boards: Query<Entity, With<Scoreboard>>) {
    for board in &boards {
        commands.entity(board).despawn();
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    fn standing(id: u64, frags: i32, deaths: u32) -> Standing {
        Standing {
            id: PlayerId(id),
            name: String::new(),
            team: None,
            color: PlayerColor { hue: 0.0 },
            frags,
            kills: 0,
            assists: 0,
            deaths,
            damage_dealt: 0,
            damage_taken: 0,
            healing: 0,
            streak: 0,
            scores: true,
            kill_times: Vec::new(),
        }
    }

    fn died(victim: u64, killer: DamageSource) -> Died {
        Died {
            victim: Entity::PLACEHOLDER,
            victim_name: None,
            victim_id: Some(PlayerId(victim)),
            killer,
            assist: None,
            at: Vec3::ZERO,
            cause: Default::default(),
            killer_health: None,
            rand: 0,
        }
    }

    fn after(deaths: &[Died]) -> Vec<Standing> {
        let mut world = World::new();
        world.init_resource::<Messages<Died>>();
        world.init_resource::<Messages<ChatEntry>>();
        world.init_resource::<Time>();
        for id in 0..3 {
            world.spawn(standing(id, 0, 0));
        }
        for death in deaths {
            world.write_message(death.clone());
        }
        world.run_system_once(record_frags).unwrap();
        let mut all: Vec<Standing> = world.query::<&Standing>().iter(&world).cloned().collect();
        all.sort_by_key(|standing| standing.id);
        all
    }

    #[test]
    fn a_kill_is_a_frag_to_the_killer_and_a_death_to_the_victim() {
        let all = after(&[died(1, DamageSource::Player(PlayerId(0)))]);
        assert_eq!((all[0].frags, all[0].deaths), (1, 0));
        assert_eq!((all[1].frags, all[1].deaths), (0, 1));
    }

    #[test]
    fn killing_yourself_or_dying_to_the_map_costs_a_frag() {
        let all = after(&[died(2, DamageSource::Player(PlayerId(2))), died(2, DamageSource::World)]);
        assert_eq!((all[2].frags, all[2].deaths), (-2, 2));
        assert_eq!(all[2].shown_frags(), 0);
    }

    #[test]
    fn a_kill_with_help_is_an_assist_and_a_suicide_is_no_kill() {
        let mut death = died(2, DamageSource::Player(PlayerId(0)));
        death.assist = Some(DamageSource::Player(PlayerId(1)));
        let all = after(&[death, died(0, DamageSource::Player(PlayerId(0)))]);
        assert_eq!((all[0].kills, all[0].frags, all[0].assists), (1, 0, 0));
        assert_eq!((all[1].kills, all[1].assists), (0, 1));
    }

    /// Breaks if finishing somebody off, by their own hand or the map's, stops scoring a point.
    #[test]
    fn a_body_finished_off_by_itself_or_the_map_is_an_assist() {
        let mut suicide = died(2, DamageSource::Player(PlayerId(2)));
        suicide.assist = Some(DamageSource::Player(PlayerId(1)));
        let mut pit = died(2, DamageSource::World);
        pit.assist = Some(DamageSource::Player(PlayerId(1)));
        let all = after(&[suicide, pit]);
        assert_eq!((all[1].kills, all[1].assists, all[1].points()), (0, 2, 2 * POINTS_PER_ASSIST));
        assert_eq!((all[2].frags, all[2].deaths), (-2, 2));
    }

    #[test]
    fn damage_counts_given_to_others_and_taken_from_anybody() {
        let mut world = World::new();
        world.init_resource::<Messages<DamageDealt>>();
        for id in 0..2 {
            world.spawn(standing(id, 0, 0));
        }
        let body = |world: &mut World, id: u64| world.spawn(PlayerId(id)).id();
        let (zero, one) = (body(&mut world, 0), body(&mut world, 1));
        let crate_ = world.spawn_empty().id();
        let hit = |target, source, amount| DamageDealt { target, source, amount, remaining: 0, point: Vec3::ZERO, from: None, cause: Default::default() };
        world.write_message(hit(one, DamageSource::Player(PlayerId(0)), 40));
        world.write_message(hit(zero, DamageSource::Player(PlayerId(0)), 15));
        world.write_message(hit(crate_, DamageSource::Player(PlayerId(0)), 99));
        world.write_message(hit(one, DamageSource::World, 5));
        world.run_system_once(record_damage).unwrap();

        let mut all: Vec<Standing> = world.query::<&Standing>().iter(&world).cloned().collect();
        all.sort_by_key(|standing| standing.id);
        assert_eq!((all[0].damage_dealt, all[0].damage_taken), (40, 15));
        assert_eq!((all[1].damage_dealt, all[1].damage_taken), (0, 45));
    }

    #[test]
    fn healing_is_credited_to_the_healer() {
        let mut world = World::new();
        world.init_resource::<Messages<Healed>>();
        world.spawn(standing(0, 0, 0));
        world.write_message(Healed { target: Entity::PLACEHOLDER, healer: PlayerId(0), amount: 75 });
        world.run_system_once(record_healing).unwrap();
        assert_eq!(world.query::<&Standing>().single(&world).unwrap().healing, 75);
    }

    #[test]
    fn points_add_up_and_partial_hundreds_count_for_nothing() {
        let mut someone = standing(0, 0, 2);
        someone.kills = 3;
        someone.assists = 1;
        someone.healing = 299;
        someone.damage_dealt = 650;
        // 6 for kills, 1 assist, 1 for healing, 2 for damage, -2 for deaths.
        assert_eq!(someone.points(), 8);

        let unlucky = standing(1, 0, 5);
        assert_eq!((unlucky.points(), unlucky.shown_points()), (-5, 0));
    }

    #[test]
    fn the_tab_board_ranks_by_points_then_kills() {
        let mut a = standing(0, 0, 0);
        a.kills = 1;
        let mut b = standing(1, 0, 0);
        b.assists = 2;
        let mut c = standing(2, 0, 3);
        c.kills = 3;
        let all = [a, b, c];
        let order: Vec<u64> = ranked_by_points(&all).iter().map(|standing| standing.id.0).collect();
        assert_eq!(order, vec![2, 0, 1]);
    }

    /// The chat's announcements after each death, each at its time in seconds.
    fn announced(deaths: &[(f32, Died)]) -> (Vec<Standing>, Vec<Vec<RoundEvent>>) {
        let mut world = World::new();
        world.init_resource::<Messages<Died>>();
        world.init_resource::<Messages<ChatEntry>>();
        world.init_resource::<Time>();
        for id in 0..3 {
            world.spawn(standing(id, 0, 0));
        }
        let mut said = Vec::new();
        for (at, death) in deaths {
            world.resource_mut::<Time>().advance_to(std::time::Duration::from_secs_f32(*at));
            world.write_message(death.clone());
            world.run_system_once(record_frags).unwrap();
            // A one-off run's reader starts at the oldest message, so read ones must go.
            world.resource_mut::<Messages<Died>>().clear();
            let events: Vec<RoundEvent> = world
                .resource_mut::<Messages<ChatEntry>>()
                .drain()
                .map(|entry| match entry {
                    ChatEntry::Round(event) => event,
                    other => panic!("{other:?} is no feat"),
                })
                .collect();
            said.push(events);
        }
        let mut all: Vec<Standing> = world.query::<&Standing>().iter(&world).cloned().collect();
        all.sort_by_key(|standing| standing.id);
        (all, said)
    }

    /// Breaks if a streak outlives a death, counts a suicide, or a milestone is missed or repeated.
    #[test]
    fn a_streak_is_kills_in_one_life_announced_at_its_milestones() {
        let kill = |victim| died(victim, DamageSource::Player(PlayerId(0)));
        // A minute apart, so no two are a multi-kill.
        let mut deaths: Vec<(f32, Died)> = (0..15).map(|n| (60.0 * n as f32, kill(1 + n % 2))).collect();
        deaths.push((1000.0, died(0, DamageSource::Player(PlayerId(0)))));
        deaths.extend((0..3).map(|n| (1100.0 + 60.0 * n as f32, kill(1))));
        let (all, said) = announced(&deaths);
        let streaks: Vec<(usize, Streak)> = said
            .iter()
            .enumerate()
            .flat_map(|(n, events)| events.iter().map(move |event| (n, event)))
            .filter_map(|(n, event)| match event {
                RoundEvent::Streak { who, streak } if who.id == PlayerId(0) => Some((n, *streak)),
                RoundEvent::Streak { .. } => panic!("somebody else's streak"),
                _ => None,
            })
            .collect();
        assert_eq!(
            streaks,
            vec![(2, Streak::HatTrick), (4, Streak::Spree), (9, Streak::Dominating), (14, Streak::Unstoppable), (18, Streak::HatTrick)]
        );
        assert_eq!(all[0].streak, 3);
        assert_eq!(all[1].streak, 0);
    }

    /// Breaks if kills more than ten seconds apart or either side of a death are joined, or the
    /// third in a window is not a multi-kill.
    #[test]
    fn kills_within_ten_seconds_are_a_double_then_a_multi_kill() {
        let kill = |victim| died(victim, DamageSource::Player(PlayerId(0)));
        let (_, said) = announced(&[(0.0, kill(1)), (6.0, kill(2)), (12.0, kill(1)), (14.0, kill(2)), (30.0, kill(1)), (40.5, kill(2))]);
        let multis: Vec<Option<MultiKill>> = said
            .iter()
            .map(|events| {
                events.iter().find_map(|event| match event {
                    RoundEvent::MultiKill { multi, .. } => Some(*multi),
                    _ => None,
                })
            })
            .collect();
        assert_eq!(multis, vec![None, Some(MultiKill::Double), Some(MultiKill::Double), Some(MultiKill::Multi), None, None]);

        let (_, said) = announced(&[(0.0, kill(1)), (1.0, died(0, DamageSource::World)), (8.0, kill(2))]);
        assert!(
            said.iter().flatten().all(|event| !matches!(event, RoundEvent::MultiKill { .. })),
            "kills either side of a death were a multi-kill"
        );
    }

    #[test]
    fn a_body_with_no_standing_is_nobodys_frag() {
        let all = after(&[died(40, DamageSource::Player(PlayerId(0)))]);
        assert!(all.iter().all(|standing| standing.frags == 0 && standing.deaths == 0));
    }

    #[test]
    fn the_board_ranks_by_frags_then_fewest_deaths_then_id() {
        let all = [standing(3, 2, 5), standing(1, 4, 1), standing(2, 2, 1), standing(0, 2, 1)];
        let order: Vec<u64> = ranked(&all).iter().map(|standing| standing.id.0).collect();
        assert_eq!(order, vec![1, 0, 2, 3]);
    }

    #[test]
    fn every_player_gets_one_standing_and_a_leaver_loses_theirs() {
        let mut world = World::new();
        world.insert_resource(HueStart(0.0));
        let who = |id: u64, color: usize| Identity { id: PlayerId(id), seat: crate::game::respawn::Seat::Playing(None), color, class: None };
        world.insert_resource(OurIdentity(who(0, 0)));
        let client = world.spawn(who(1, 1)).id();

        for _ in 0..2 {
            world.run_system_once(keep_standings).unwrap();
            world.flush();
        }
        let ids = |world: &mut World| {
            let mut ids: Vec<u64> = world.query::<&Standing>().iter(world).map(|standing| standing.id.0).collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(&mut world), vec![0, 1]);

        world.despawn(client);
        world.run_system_once(keep_standings).unwrap();
        world.flush();
        assert_eq!(ids(&mut world), vec![0]);
    }

    #[test]
    fn somebody_unnamed_is_dealt_a_name_from_the_packs() {
        let mut world = World::new();
        world.insert_resource(HueStart(0.0));
        world.insert_resource(BotNames::from_files(["Salad"], &mut rand::rng()));
        world.spawn(Identity { id: PlayerId(4), seat: crate::game::respawn::Seat::Playing(None), color: 0, class: None });

        world.run_system_once(keep_standings).unwrap();
        world.flush();
        let names: Vec<String> = world.query::<&Standing>().iter(&world).map(|standing| standing.display_name()).collect();
        assert_eq!(names, vec!["Salad".to_owned()]);
    }

    #[test]
    fn reaching_the_frag_limit_ends_the_round() {
        let mut world = World::new();
        world.init_resource::<NextState<AppMode>>();
        world.insert_resource(RoundSettings { frag_limit: Some(3), ..default() });
        let leader = world.spawn(standing(0, 2, 0)).id();
        world.spawn(Standing { scores: false, ..standing(1, 10, 0) });

        world.run_system_once(end_the_round_at_the_frag_limit).unwrap();
        assert!(matches!(world.resource::<NextState<AppMode>>(), NextState::Unchanged), "a creep's frags ended the round");

        world.get_mut::<Standing>(leader).unwrap().frags = 3;
        world.run_system_once(end_the_round_at_the_frag_limit).unwrap();
        assert!(matches!(world.resource::<NextState<AppMode>>(), NextState::Pending(AppMode::Editor)));
    }

    #[test]
    fn running_out_of_time_ends_the_round() {
        let mut world = World::new();
        world.init_resource::<NextState<AppMode>>();
        world.insert_resource(RoundSettings { time_limit: Some(60.0), ..default() });
        world.insert_resource(Time::<Real>::default());
        world.insert_resource(RoundHistory::started_at(0.0));

        world.resource_mut::<Time<Real>>().advance_by(std::time::Duration::from_secs(59));
        world.run_system_once(end_the_round_at_the_time_limit).unwrap();
        assert!(matches!(world.resource::<NextState<AppMode>>(), NextState::Unchanged));

        world.resource_mut::<Time<Real>>().advance_by(std::time::Duration::from_secs(1));
        world.run_system_once(end_the_round_at_the_time_limit).unwrap();
        assert!(matches!(world.resource::<NextState<AppMode>>(), NextState::Pending(AppMode::Editor)));
    }
}
