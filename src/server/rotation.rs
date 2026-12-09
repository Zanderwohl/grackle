//! A dedicated server's map rotation: as each match's time between rounds starts, the next map
//! of the list is opened, with nobody standing in the old one. The server stays in Play, so its
//! clients are sent the map as an edit between rounds would be.
//!
//! The console's `map_allow`, `map_deny` and `map_next` change it while the server runs
//! ([`RotationRequest`]). Nothing is written back to the server's config file.

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use lightyear::prelude::server::ClientOf;

use super::commands::apply;
use super::config::{maps_in, rotation, MapId, Maps, RotationMap};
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
use crate::game::console::{Answer, MapList, Reply, RotationEdit, RotationRequest};
use crate::game::match_cycle::HoldThePreGame;
use crate::game::respawn::{Identity, Seat};
use crate::game::team_choice::{seat_fits, teams_in_play};
use crate::tool::bake_job::{BakeKind, BakeProgress, BakeState};
use crate::tool::room::CalculateRoomGeometry;

#[derive(Resource, Debug)]
pub struct Rotation {
    /// As the config file set them, then as the console changed them.
    lists: Maps,
    packs: Vec<PathBuf>,
    /// The maps `lists` comes to, in order.
    maps: Vec<RotationMap>,
    /// The file of the last map played that was in the rotation then, which the next is picked
    /// after; a map from `map_next` that is not in it leaves this as it was.
    after: PathBuf,
    /// Where `after` is in `maps`, if it is there.
    at: Option<usize>,
    /// From `map_next`, opened at the next change of map before the rotation's own pick.
    next: Option<RotationMap>,
    /// Counts maps opened, as [`HostMap::opened`] does for a host's.
    opened: u64,
}

/// As files, since a map may be a path written another way than the pack's own.
fn file(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

impl Rotation {
    pub fn new(lists: Maps, packs: Vec<PathBuf>, first: &Path) -> Self {
        let available = maps_in(&packs);
        Self::with(lists, packs, &available, first)
    }

    fn with(lists: Maps, packs: Vec<PathBuf>, available: &[RotationMap], first: &Path) -> Self {
        let mut made = Rotation { lists, packs, maps: Vec::new(), after: file(first), at: None, next: None, opened: 0 };
        made.refresh(available);
        made
    }

    fn refresh(&mut self, available: &[RotationMap]) {
        self.maps = rotation(&self.lists, available).0;
        self.at = self.maps.iter().position(|map| file(&map.path) == self.after);
    }

    fn played(&mut self, map: &RotationMap) {
        let played = file(&map.path);
        if let Some(place) = self.maps.iter().position(|map| file(&map.path) == played) {
            self.after = played;
            self.at = Some(place);
        }
    }

    /// The places to try next, in order: every other map once, starting after the one played.
    /// Empty when the map being played is the rotation's only one.
    fn candidates(&self) -> Vec<usize> {
        let count = self.maps.len();
        let start = self.at.map_or(0, |at| at + 1);
        (0..count).map(|step| (start + step) % count).filter(|place| Some(*place) != self.at).collect()
    }

    fn order(&self) -> Vec<String> {
        self.maps.iter().map(|map| map.name.clone()).collect()
    }

    /// Adding a map to one list takes it off the other, so `map_allow add` plays a map that was
    /// denied.
    fn edit(&mut self, edit: &RotationEdit, available: &[RotationMap]) -> Reply {
        let parsed = |map: &str| MapId::parse(map).ok_or_else(|| Reply::BadMapName { map: map.to_owned() });
        match edit {
            RotationEdit::List { list, add, map } => {
                let id = match parsed(map) {
                    Ok(id) => id,
                    Err(refusal) => return refusal,
                };
                let shown = id.to_string();
                let place = |entries: &[String]| entries.iter().position(|entry| MapId::parse(entry).as_ref() == Some(&id));
                let (this, other) = match list {
                    MapList::Allow => (&mut self.lists.allow, &mut self.lists.deny),
                    MapList::Deny => (&mut self.lists.deny, &mut self.lists.allow),
                };
                match (*add, place(this)) {
                    (true, Some(_)) => return Reply::AlreadyListed { list: *list, map: shown },
                    (true, None) if id.find(available).is_none() => return Reply::NoSuchMap { map: shown },
                    (true, None) => {
                        this.push(shown.clone());
                        let map = id.find(available).expect("a map found above").clone();
                        // A deny entry that names the map blocks it, so it goes; an allow entry
                        // goes only if it plays this very file, since deny outranks it anyway.
                        other.retain(|entry| {
                            let Some(entry) = MapId::parse(entry) else { return true };
                            !match list {
                                MapList::Allow => entry.names(&map),
                                MapList::Deny => entry.find(available).is_some_and(|found| found.path == map.path),
                            }
                        });
                    }
                    (false, None) => return Reply::NotListed { list: *list, map: shown },
                    (false, Some(here)) => {
                        this.remove(here);
                    }
                }
                self.refresh(available);
                let order = self.order();
                match add {
                    true => Reply::Listed { list: *list, map: shown, order },
                    false => Reply::Unlisted { list: *list, map: shown, order },
                }
            }
            RotationEdit::Next { map } => {
                let id = match parsed(map) {
                    Ok(id) => id,
                    Err(refusal) => return refusal,
                };
                match id.find(available) {
                    Some(found) => {
                        self.next = Some(found.clone());
                        Reply::NextMap { map: id.to_string() }
                    }
                    None => Reply::NoSuchMap { map: id.to_string() },
                }
            }
        }
    }
}

/// The packs are listed again for each frame's requests, so a map saved since startup is found.
fn answer_rotation_requests(mut requests: MessageReader<RotationRequest>, mut rotation: ResMut<Rotation>, mut answers: MessageWriter<Answer>) {
    let requests: Vec<RotationRequest> = requests.read().cloned().collect();
    if requests.is_empty() {
        return;
    }
    let available = maps_in(&rotation.packs);
    for request in requests {
        let reply = rotation.edit(&request.edit, &available);
        info!("Rotation: {:?} answered {reply:?}", request.edit);
        answers.write(Answer { to: request.to, reply });
    }
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Held>()
        .add_message::<RotationRequest>()
        .add_message::<Answer>()
        .add_systems(OnEnter(MatchPhase::BetweenRounds), play_the_next_map)
        .add_systems(Update, answer_rotation_requests)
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
    let asked = rotation.next.take();
    let picks: Vec<RotationMap> = asked.into_iter().chain(rotation.candidates().into_iter().map(|place| rotation.maps[place].clone())).collect();
    for map in picks {
        let blueprint = match read(&map.path) {
            Ok(blueprint) => blueprint,
            Err(error) => {
                error!("The rotation's map {} would not read: {error}", map.name);
                continue;
            }
        };
        rotation.opened += 1;
        rotation.played(&map);
        info!("The next map is {}:{}", map.pack, map.name);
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

    fn available(names: &[&str]) -> Vec<RotationMap> {
        names.iter().map(|name| RotationMap { pack: "default".into(), name: name.to_string(), path: format!("{name}.gmb").into() }).collect()
    }

    fn rotation(names: &[&str], first: &str) -> Rotation {
        let lists = Maps { allow: names.iter().map(|name| name.to_string()).collect(), ..Maps::default() };
        Rotation::with(lists, Vec::new(), &available(names), Path::new(first))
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

    /// Fails if adding to one list leaves the map on the other, a map no pack has is listed, or
    /// the rotation does not follow the lists.
    #[test]
    fn the_console_edits_the_lists_and_the_rotation_follows() {
        let maps = available(&["a", "b", "c"]);
        let mut rotation = rotation(&["a", "b"], "a.gmb");
        let list = |list, add, map: &str| RotationEdit::List { list, add, map: map.into() };
        assert_eq!(rotation.edit(&list(MapList::Deny, true, "b"), &maps), Reply::Listed { list: MapList::Deny, map: "b".into(), order: vec!["a".into()] });
        assert_eq!(rotation.lists.allow, ["a"], "denying a map took it off the allow list");
        assert_eq!(rotation.edit(&list(MapList::Allow, true, "c"), &maps), Reply::Listed { list: MapList::Allow, map: "c".into(), order: vec!["a".into(), "c".into()] });
        assert_eq!(rotation.candidates(), [1]);
        assert_eq!(rotation.edit(&list(MapList::Allow, true, "b"), &maps), Reply::Listed { list: MapList::Allow, map: "b".into(), order: vec!["a".into(), "c".into(), "b".into()] });
        assert!(rotation.lists.deny.is_empty());
        assert_eq!(rotation.edit(&list(MapList::Allow, true, "b"), &maps), Reply::AlreadyListed { list: MapList::Allow, map: "b".into() });
        assert_eq!(rotation.edit(&list(MapList::Allow, true, "zz"), &maps), Reply::NoSuchMap { map: "zz".into() });
        assert_eq!(rotation.edit(&list(MapList::Deny, false, "a"), &maps), Reply::NotListed { list: MapList::Deny, map: "a".into() });
        assert_eq!(rotation.edit(&list(MapList::Allow, false, "a"), &maps), Reply::Unlisted { list: MapList::Allow, map: "a".into(), order: vec!["c".into(), "b".into()] });
        assert_eq!(rotation.edit(&list(MapList::Allow, true, "../a"), &maps), Reply::BadMapName { map: "../a".into() });

        rotation.lists.deny.push("c".into());
        rotation.edit(&list(MapList::Allow, true, "default:c"), &maps);
        assert!(rotation.lists.deny.is_empty(), "a bare deny entry kept blocking a pack's copy that was allowed");
    }

    /// Fails if `map_next` cannot name a denied map, or playing a map outside the rotation loses
    /// the rotation's place.
    #[test]
    fn the_next_map_may_be_any_map_and_keeps_the_rotations_place() {
        let maps = available(&["a", "b", "c"]);
        let mut rotation = rotation(&["a", "b"], "a.gmb");
        rotation.lists.deny.push("c".into());
        assert_eq!(rotation.edit(&RotationEdit::Next { map: "c".into() }, &maps), Reply::NextMap { map: "c".into() });
        assert_eq!(rotation.next.as_ref().map(|map| map.name.as_str()), Some("c"));
        let c = maps[2].clone();
        rotation.played(&c);
        assert_eq!(rotation.candidates(), [1], "after a map outside the rotation, the one after a is still next");
        assert_eq!(rotation.edit(&RotationEdit::Next { map: "user:a".into() }, &maps), Reply::NoSuchMap { map: "user:a".into() });
    }

    #[test]
    fn one_map_or_none_changes_nothing() {
        assert!(rotation(&["a"], "a.gmb").candidates().is_empty());
        assert!(rotation(&[], "a.gmb").candidates().is_empty());
    }
}
