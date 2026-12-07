//! A dedicated server's map rotation: as each match's time between rounds starts, the next map
//! of the list is opened, with nobody standing in the old one. The server stays in Play, so its
//! clients are sent the map as an edit between rounds would be.

use std::path::Path;

use bevy::prelude::*;
use lightyear::prelude::server::ClientOf;

use super::commands::apply;
use super::config::RotationMap;
use crate::common::game_rules::GameRules;
use crate::common::host_commands::HostMap;
use crate::common::match_phase::MatchPhase;
use crate::common::round_settings::RoundSettings;
use crate::common::team::Side;
use crate::editor::editable::FeatureTimeline;
use crate::editor::map_metadata::MapMetadata;
use crate::editor::panels::CurrentFilePath;
use crate::editor::spawn_point::SpawnPointMarker;
use crate::game::bot::BotSeat;
use crate::game::match_cycle::HoldThePreGame;
use crate::game::respawn::{Identity, Seat};
use crate::game::team_choice::{seat_fits, teams_in_play};
use crate::tool::bake_job::{BakeKind, BakeProgress, BakeState};
use crate::tool::room::CalculateRoomGeometry;

#[derive(Resource, Debug)]
pub struct Rotation {
    maps: Vec<RotationMap>,
    /// The map being played, if it is one of `maps`.
    at: Option<usize>,
    /// Counts maps opened, as [`HostMap::opened`] does for a host's.
    opened: u64,
}

impl Rotation {
    pub fn new(maps: Vec<RotationMap>, first: &Path) -> Self {
        // As files, since `map` may be a path written another way than the pack's own.
        let file = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let first = file(first);
        let at = maps.iter().position(|map| file(&map.path) == first);
        Rotation { maps, at, opened: 0 }
    }

    /// The places to try next, in order: every other map once, starting after the one played.
    /// Empty when the map being played is the rotation's only one.
    fn candidates(&self) -> Vec<usize> {
        let count = self.maps.len();
        let start = self.at.map_or(0, |at| at + 1);
        (0..count).map(|step| (start + step) % count).filter(|place| Some(*place) != self.at).collect()
    }
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Held>()
        .add_systems(OnEnter(MatchPhase::BetweenRounds), play_the_next_map)
        .add_systems(Update, (hold_for_the_graph, reseat_whoever_the_map_cannot_seat.run_if(in_state(MatchPhase::PreGame))));
}

/// A bot seat left choosing is seated again by `give_bodies_to_whoever_needs_one`. Only in the
/// pre-game: by then the new map's spawns have taken their sides.
fn reseat_whoever_the_map_cannot_seat(
    rules: Res<GameRules>,
    spawns: Query<Option<&Side>, With<SpawnPointMarker>>,
    mut seated: Query<&mut Identity, Or<(With<ClientOf>, With<BotSeat>)>>,
) {
    let teams = teams_in_play(spawns.iter().map(|side| side.map(|side| side.0)));
    for mut who in &mut seated {
        if !seat_fits(who.seat, rules.teams, &teams) {
            info!("{} is choosing again: the map has no such seat", who.id);
            who.seat = Seat::Choosing;
        }
    }
}

/// A map that will not read is passed over with an error in the log, and the one after it tried,
/// so one bad file does not stop the rotation.
fn play_the_next_map(
    mut rotation: ResMut<Rotation>,
    mut timeline: ResMut<FeatureTimeline>,
    mut metadata: ResMut<MapMetadata>,
    mut file: ResMut<CurrentFilePath>,
    mut bake: MessageWriter<CalculateRoomGeometry>,
) {
    for place in rotation.candidates() {
        let map = rotation.maps[place].clone();
        let blueprint = match read(&map.path) {
            Ok(blueprint) => blueprint,
            Err(error) => {
                error!("The rotation's map {} would not read: {error}", map.name);
                continue;
            }
        };
        rotation.opened += 1;
        rotation.at = Some(place);
        info!("The next map is {}", map.name);
        let map = HostMap { blueprint, opened: rotation.opened, path: Some(map.path) };
        apply(&map, true, &mut timeline, &mut metadata, &mut file, &mut bake);
        return;
    }
}

/// The blueprint's bytes, once they parse.
pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    crate::editor::save::parse(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(text.into_bytes())
}

/// Seconds the pre-game waits for a new map's bakes before it starts without them. A dev build
/// takes a few minutes over a large map's sightlines.
const LONGEST_HOLD: f32 = 300.0;

/// When the wait under way began, in real seconds.
#[derive(Resource, Default)]
struct Held(Option<f32>);

/// A match does not start while the new map's nav graph or sightlines are still baking: bots
/// would stand still. Not past [`LONGEST_HOLD`], so a bake that never lands cannot stop every
/// match after it.
fn hold_for_the_graph(
    progress: Res<BakeProgress>,
    settings: Res<RoundSettings>,
    time: Res<Time<Real>>,
    mut held: ResMut<Held>,
    mut hold: ResMut<HoldThePreGame>,
) {
    let baking = settings.bots_enabled
        && [BakeKind::Nav, BakeKind::Sight]
            .iter()
            .any(|kind| progress.get(*kind).is_some_and(|status| matches!(status.state, BakeState::Waiting | BakeState::Baking)));
    if !baking {
        held.0 = None;
        hold.set_if_neq(HoldThePreGame(false));
        return;
    }
    let now = time.elapsed_secs();
    let since = *held.0.get_or_insert(now);
    let waiting = now - since < LONGEST_HOLD;
    if !waiting && hold.0 {
        warn!("The map's nav bakes are still running after {LONGEST_HOLD} s; the match starts without them");
    }
    hold.set_if_neq(HoldThePreGame(waiting));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rotation(names: &[&str], first: &str) -> Rotation {
        let maps = names.iter().map(|name| RotationMap { name: name.to_string(), path: format!("{name}.gmb").into() }).collect();
        Rotation::new(maps, Path::new(first))
    }

    #[test]
    fn the_rotation_goes_on_from_the_map_being_played_and_wraps() {
        assert_eq!(rotation(&["a", "b", "c"], "b.gmb").candidates(), [2, 0]);
        assert_eq!(rotation(&["a", "b", "c"], "c.gmb").candidates(), [0, 1]);
    }

    #[test]
    fn a_first_map_outside_the_rotation_leads_into_its_start() {
        assert_eq!(rotation(&["a", "b"], "elsewhere.gmb").candidates(), [0, 1]);
    }

    #[test]
    fn one_map_or_none_changes_nothing() {
        assert!(rotation(&["a"], "a.gmb").candidates().is_empty());
        assert!(rotation(&[], "a.gmb").candidates().is_empty());
    }
}
