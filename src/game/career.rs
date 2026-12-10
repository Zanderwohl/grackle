//! What the person at this machine has done over every match they played, in
//! `assets/user/stats.toml`: under their profile's number (0 for the usual player), a `lifetime`
//! table and one per map and map hash, each a running total. Only this machine's player, and
//! nothing is sent.
//!
//! A match runs from its pre-game to the time between rounds, or until we leave Play or quit.
//! It is written then, if we were seated on a team (or in free for all) at any point in it.
//! Not `settings.toml`, which the Settings window writes whole from its draft.

use std::collections::BTreeMap;
use std::path::PathBuf;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::app_mode::AppMode;
use crate::common::assets::USER_PACK;
use crate::common::damage::PlayerId;
use crate::common::map_sync::ServerMapFile;
use crate::common::match_phase::MatchPhase;
use crate::common::net::NetRole;
use crate::common::player_settings::Profile;
use crate::editor::editable::FeatureTimeline;
use crate::editor::map_metadata::MapMetadata;
use crate::editor::panels::CurrentFilePath;
use crate::game::player::{LocalPlayer, Player};
use crate::game::respawn::OurIdentity;
use crate::game::score::Standing;
use crate::game::team_choice::TeamOptions;

pub const STATS_FILE: &str = "stats.toml";

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Totals {
    pub deaths: u64,
    /// As the frag limit counts them, so a suicide takes one away.
    pub frags: i64,
    pub assists: u64,
    /// Given, to ourselves or anybody else, as the scoreboard counts it.
    pub healing: u64,
    pub points: i64,
    /// Real seconds seated on a team or in free for all, with a body or without.
    pub seconds_played: f64,
    /// Matches we played in and were still in when the post-game began.
    pub rounds_completed: u64,
    /// Matches we played in at all.
    pub rounds_joined: u64,
}

impl Totals {
    fn add(&mut self, other: &Totals) {
        self.deaths += other.deaths;
        self.frags += other.frags;
        self.assists += other.assists;
        self.healing += other.healing;
        self.points += other.points;
        self.seconds_played += other.seconds_played;
        self.rounds_completed += other.rounds_completed;
        self.rounds_joined += other.rounds_joined;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileStats {
    pub lifetime: Totals,
    /// By map name, then by the map's content hash as 16 hex digits.
    pub maps: BTreeMap<String, BTreeMap<String, Totals>>,
}

/// By profile number.
pub type StatsTable = BTreeMap<String, ProfileStats>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filed {
    pub profile: String,
    pub map: String,
    pub hash: String,
}

/// `text` is `None` with no file. A file that will not read is refused, not written over.
pub fn add_to(text: Option<&str>, filed: &Filed, played: &Totals) -> Result<String, String> {
    let mut table: StatsTable = match text {
        Some(text) => toml::from_str(text).map_err(|e| format!("it will not read: {e}"))?,
        None => StatsTable::default(),
    };
    let profile = table.entry(filed.profile.clone()).or_default();
    profile.lifetime.add(played);
    profile.maps.entry(filed.map.clone()).or_default().entry(filed.hash.clone()).or_default().add(played);
    toml::to_string_pretty(&table).map_err(|e| format!("it will not write: {e}"))
}

/// `profile`'s totals on `map` over every version of it, from a stats file's `text`; `None` when
/// they never played it.
pub fn map_totals(text: &str, profile: &str, map: &str) -> Result<Option<Totals>, toml::de::Error> {
    let table: StatsTable = toml::from_str(text)?;
    let Some(versions) = table.get(profile).and_then(|stats| stats.maps.get(map)) else { return Ok(None) };
    let mut totals = Totals::default();
    versions.values().for_each(|version| totals.add(version));
    Ok((!versions.is_empty()).then_some(totals))
}

#[derive(Resource, Clone, Debug)]
pub struct StatsPath(pub PathBuf);

impl Default for StatsPath {
    fn default() -> Self {
        Self(std::path::Path::new(USER_PACK).join(STATS_FILE))
    }
}

#[derive(Resource, Debug, Default)]
pub struct MatchUnderWay {
    open: Option<Played>,
    /// Every standing live when the last match closed: a client can hold one a few frames into
    /// the next.
    stale: Vec<Entity>,
}

#[derive(Debug)]
struct Played {
    map: String,
    hash: String,
    us: Option<PlayerId>,
    standing: Option<Entity>,
    last: Option<Standing>,
    /// From standings gone before the match closed: one is despawned while we spectate.
    banked: Totals,
    seconds: f64,
    seated: bool,
    completed: bool,
}

impl Played {
    fn totals(&self) -> Totals {
        let mut totals = self.banked;
        totals.add(&Totals { seconds_played: self.seconds, rounds_completed: self.completed as u64, rounds_joined: 1, ..from(self.last.as_ref()) });
        totals
    }
}

fn from(standing: Option<&Standing>) -> Totals {
    Totals {
        deaths: standing.map_or(0, |s| s.deaths as u64),
        frags: standing.map_or(0, |s| s.frags as i64),
        assists: standing.map_or(0, |s| s.assists as u64),
        healing: standing.map_or(0, |s| s.healing as u64),
        points: standing.map_or(0, |s| s.points() as i64),
        ..default()
    }
}

/// Add after `MatchCyclePlugin`, whose phases mark a match's ends.
pub struct CareerPlugin;

impl Plugin for CareerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MatchUnderWay>()
            .init_resource::<StatsPath>()
            .init_resource::<TeamOptions>()
            .add_systems(OnEnter(MatchPhase::PreGame), (close_the_match, open_a_match).chain())
            .add_systems(OnEnter(MatchPhase::PostGame), complete_the_match)
            .add_systems(OnEnter(MatchPhase::BetweenRounds), close_the_match)
            .add_systems(OnExit(AppMode::Play), close_the_match)
            .add_systems(Update, follow_the_match.run_if(in_state(AppMode::Play)))
            .add_systems(Update, forget_the_seat.run_if(resource_exists_and_changed::<NetRole>))
            .add_systems(
                Last,
                close_the_match
                    .run_if(on_message::<AppExit>)
                    .before(crate::common::net_transport::close_the_server_before_quitting),
            );
    }
}

/// The map is the whole map here: entering Play rolls the editor to the end.
fn open_a_match(
    mut under_way: ResMut<MatchUnderWay>,
    timeline: Option<Res<FeatureTimeline>>,
    metadata: Option<Res<MapMetadata>>,
    server_file: Option<Res<ServerMapFile>>,
    file: Option<Res<CurrentFilePath>>,
) {
    let map = crate::game::match_banner::map_name(metadata.as_deref(), server_file.as_deref(), file.as_deref());
    let map = if map.is_empty() { "untitled".to_owned() } else { map };
    let hash = format!("{:016x}", timeline.map_or(0, |timeline| timeline.content_hash()));
    under_way.open = Some(Played { map, hash, us: None, standing: None, last: None, banked: Totals::default(), seconds: 0.0, seated: false, completed: false });
}

fn complete_the_match(mut under_way: ResMut<MatchUnderWay>) {
    if let Some(played) = &mut under_way.open {
        played.completed = true;
    }
}

/// A client knows who it is only by its body, so the id is kept once seen.
fn follow_the_match(
    time: Res<Time<Real>>,
    mut under_way: ResMut<MatchUnderWay>,
    seats: Res<TeamOptions>,
    role: Option<Res<NetRole>>,
    identity: Option<Res<OurIdentity>>,
    body: Query<&PlayerId, (With<LocalPlayer>, With<Player>)>,
    standings: Query<(Entity, &Standing)>,
) {
    let MatchUnderWay { open, stale } = &mut *under_way;
    let Some(played) = open else { return };
    let client = role.is_some_and(|role| !role.is_authority());
    let seated = match (&identity, client) {
        (Some(identity), _) => identity.0.seat.is_playing(),
        (None, true) => seats.seat.is_playing(),
        (None, false) => false,
    };
    if seated {
        played.seconds += time.delta_secs_f64();
        played.seated = true;
    }
    if let Some(id) = body.iter().next().copied().or(identity.map(|identity| identity.0.id)) {
        played.us = Some(id);
    }
    let Some(us) = played.us else { return };
    if let Some(entity) = played.standing
        && standings.get(entity).is_err()
    {
        played.banked.add(&from(played.last.take().as_ref()));
        played.standing = None;
    }
    let ours = match played.standing {
        Some(entity) => standings.get(entity).ok(),
        None => standings.iter().find(|(entity, standing)| standing.id == us && !stale.contains(entity)),
    };
    if let Some((entity, standing)) = ours {
        played.standing = Some(entity);
        played.last = Some(standing.clone());
    }
}

fn close_the_match(mut under_way: ResMut<MatchUnderWay>, path: Res<StatsPath>, profile: Option<Res<Profile>>, standings: Query<Entity, With<Standing>>) {
    let Some(played) = under_way.open.take() else { return };
    under_way.stale = standings.iter().collect();
    if !played.seated {
        return;
    }
    let filed = Filed { profile: profile.and_then(|profile| profile.0).unwrap_or(0).to_string(), map: played.map.clone(), hash: played.hash.clone() };
    write(&path.0, &filed, &played.totals());
}

/// An offer from a server we have left is not our seat; the next server sends its own.
fn forget_the_seat(mut seats: ResMut<TeamOptions>) {
    seats.set_if_neq(TeamOptions::default());
}

#[cfg(not(target_arch = "wasm32"))]
fn write(path: &std::path::Path, filed: &Filed, played: &Totals) {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return error!("Could not read {} to add this match to it: {e}", path.display()),
    };
    let text = match add_to(text.as_deref(), filed, played) {
        Ok(text) => text,
        Err(e) => return error!("Did not add this match to {}: {e}", path.display()),
    };
    if let Some(dir) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            return error!("Could not create {} to add this match to {}: {e}", dir.display(), path.display());
        }
    }
    match std::fs::write(path, text) {
        Ok(()) => info!("Added this match on {} to {}", filed.map, path.display()),
        Err(e) => error!("Could not write {}: {e}", path.display()),
    }
}

#[cfg(target_arch = "wasm32")]
fn write(_path: &std::path::Path, _filed: &Filed, _played: &Totals) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::player_color::PlayerColor;
    use crate::game::respawn::{Identity, Seat};

    fn filed(map: &str, hash: &str) -> Filed {
        Filed { profile: "0".into(), map: map.into(), hash: hash.into() }
    }

    fn played(frags: i64) -> Totals {
        Totals { deaths: 2, frags, assists: 1, healing: 50, points: 3, seconds_played: 60.0, rounds_completed: 1, rounds_joined: 1 }
    }

    #[test]
    fn matches_add_up_per_map_and_over_a_lifetime() {
        let text = add_to(None, &filed("Arena", "00000000000000aa"), &played(4)).unwrap();
        let text = add_to(Some(&text), &filed("Arena", "00000000000000aa"), &played(1)).unwrap();
        let text = add_to(Some(&text), &filed("Cloister", "00000000000000bb"), &played(-1)).unwrap();
        let table: StatsTable = toml::from_str(&text).unwrap();
        let profile = &table["0"];
        assert_eq!(profile.maps["Arena"]["00000000000000aa"].frags, 5);
        assert_eq!(profile.maps["Arena"]["00000000000000aa"].rounds_joined, 2);
        assert_eq!(profile.maps["Cloister"]["00000000000000bb"].frags, -1);
        assert_eq!(profile.lifetime.frags, 4);
        assert_eq!(profile.lifetime.deaths, 6);
        assert_eq!(profile.lifetime.seconds_played, 180.0);
        assert!(text.contains("[0.lifetime]"), "{text}");
    }

    #[test]
    fn a_maps_totals_add_up_over_its_versions() {
        let text = add_to(None, &filed("Foundry", "a"), &played(2)).unwrap();
        let text = add_to(Some(&text), &filed("Foundry", "b"), &played(3)).unwrap();
        let text = add_to(Some(&text), &filed("Cloister", "a"), &played(7)).unwrap();
        assert_eq!(map_totals(&text, "0", "Foundry").unwrap().map(|totals| totals.frags), Some(5));
        assert_eq!(map_totals(&text, "0", "Waterworks").unwrap(), None);
        assert_eq!(map_totals(&text, "1", "Foundry").unwrap(), None);
        assert!(map_totals("not = [toml", "0", "Foundry").is_err());
    }

    #[test]
    fn a_file_that_will_not_read_is_not_written_over() {
        assert!(add_to(Some("not = [toml"), &filed("Arena", "aa"), &played(1)).is_err());
    }

    #[test]
    fn profiles_keep_their_own_totals() {
        let text = add_to(None, &filed("Arena", "aa"), &played(4)).unwrap();
        let other = Filed { profile: "3".into(), ..filed("Arena", "aa") };
        let text = add_to(Some(&text), &other, &played(7)).unwrap();
        let table: StatsTable = toml::from_str(&text).unwrap();
        assert_eq!(table["0"].lifetime.frags, 4);
        assert_eq!(table["3"].lifetime.frags, 7);
    }

    fn standing(id: u64, frags: i32) -> Standing {
        Standing {
            id: PlayerId(id),
            name: String::new(),
            team: None,
            color: PlayerColor { hue: 0.0 },
            frags,
            kills: frags.max(0) as u32,
            assists: 0,
            deaths: 1,
            damage_dealt: 0,
            damage_taken: 0,
            healing: 0,
            streak: 0,
            scores: true,
            kill_times: Vec::new(),
        }
    }

    fn app(path: PathBuf) -> App {
        let mut app = App::new();
        app.add_plugins((bevy::time::TimePlugin, bevy::state::app::StatesPlugin))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::from_millis(100)))
            .init_state::<AppMode>()
            .add_sub_state::<MatchPhase>()
            .insert_resource(StatsPath(path))
            .add_plugins(CareerPlugin);
        app.update();
        app
    }

    fn enter(app: &mut App, phase: MatchPhase) {
        app.world_mut().resource_mut::<NextState<MatchPhase>>().set(phase);
        app.update();
    }

    fn read(path: &std::path::Path) -> ProfileStats {
        toml::from_str::<StatsTable>(&std::fs::read_to_string(path).unwrap()).unwrap().remove("0").unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("grackle-career-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(STATS_FILE)
    }

    /// Breaks if a match is filed twice, or the next match's fresh standing is taken for it.
    #[test]
    fn a_completed_match_and_a_left_one_are_each_written_once() {
        let path = scratch("cycle");
        let mut app = app(path.clone());
        app.world_mut().insert_resource(OurIdentity(Identity { id: PlayerId(1), seat: Seat::Playing(None), color: 0, class: None }));
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        app.update();
        enter(&mut app, MatchPhase::Live);
        app.world_mut().spawn(standing(1, 3));
        app.world_mut().spawn(standing(2, 9));
        app.update();
        enter(&mut app, MatchPhase::PostGame);
        enter(&mut app, MatchPhase::BetweenRounds);
        let stats = read(&path);
        assert_eq!(stats.lifetime.frags, 3);
        assert_eq!(stats.lifetime.rounds_completed, 1);
        assert_eq!(stats.lifetime.rounds_joined, 1);
        assert!(stats.lifetime.seconds_played > 0.0);
        assert_eq!(stats.maps["untitled"].len(), 1);

        // The old standing is still about as the next match starts.
        enter(&mut app, MatchPhase::PreGame);
        enter(&mut app, MatchPhase::Live);
        app.update();
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Editor);
        app.update();
        let stats = read(&path);
        assert_eq!(stats.lifetime.frags, 3, "the last match's standing was counted again");
        assert_eq!(stats.lifetime.rounds_completed, 1);
        assert_eq!(stats.lifetime.rounds_joined, 2);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Breaks if a standing despawned while we spectate takes what it held with it.
    #[test]
    fn a_standing_gone_partway_through_still_counts() {
        let path = scratch("rejoin");
        let mut app = app(path.clone());
        app.world_mut().insert_resource(OurIdentity(Identity { id: PlayerId(1), seat: Seat::Playing(None), color: 0, class: None }));
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        app.update();
        enter(&mut app, MatchPhase::Live);
        let first = app.world_mut().spawn(standing(1, 3)).id();
        app.update();
        app.world_mut().despawn(first);
        app.update();
        app.world_mut().spawn(standing(1, 5));
        app.update();
        enter(&mut app, MatchPhase::PostGame);
        enter(&mut app, MatchPhase::BetweenRounds);
        assert_eq!(read(&path).lifetime.frags, 8);
        assert_eq!(read(&path).lifetime.deaths, 2);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_spectator_files_nothing() {
        let path = scratch("spectator");
        let mut app = app(path.clone());
        app.world_mut().insert_resource(OurIdentity(Identity { id: PlayerId(1), seat: Seat::Spectating, color: 0, class: None }));
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Play);
        app.update();
        enter(&mut app, MatchPhase::Live);
        enter(&mut app, MatchPhase::PostGame);
        enter(&mut app, MatchPhase::BetweenRounds);
        assert!(!path.exists());
    }
}
