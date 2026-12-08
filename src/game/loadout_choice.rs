//! What a player asked to spawn with. A client sends the loadout it has in use for each class as
//! it connects ([`ChosenLoadouts`]), the server keeps it on the link ([`ClientLoadouts`]), and
//! `spawn_player` resolves it against the server's own tables ([`Outfit`]). See
//! [the plan](../../documentation/loadouts.md).

use std::collections::{BTreeMap, BTreeSet};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::assets::{Assets as PackAssets, PacksChanged};
use crate::common::channels::ControlChannel;
use crate::common::class::Class;
use crate::common::game_rules::GameRules;
use crate::common::match_phase::MatchPhase;
use crate::common::net::{NetSetsExt, NetSystems};
use crate::common::player_loadouts::{Choice, ChosenLoadout, PlayerLoadouts};
use crate::common::resource::sync::WornProps;
use crate::prop::archetype::Archetype;

/// More than any pack has classes. A longer message is cut.
const MOST_CLASSES: usize = 64;
/// In bytes, for a class key, a weapon key or a hat's stem.
const LONGEST_KEY: usize = 64;

/// The loadout in use for each class its sender has a file for, by class key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChosenLoadouts(pub Vec<(String, ChosenLoadout)>);

impl ChosenLoadouts {
    pub fn of(&self, class: Class) -> ChosenLoadout {
        self.0.iter().find(|(key, _)| key == class.as_str()).map(|(_, chosen)| chosen.clone()).unwrap_or_default()
    }

    /// A key over [`LONGEST_KEY`] is read as an empty slot, which is what a key nothing has comes to.
    fn cleaned(mut self) -> Self {
        self.0.truncate(MOST_CLASSES);
        self.0.retain(|(class, _)| class.len() <= LONGEST_KEY);
        for (_, chosen) in &mut self.0 {
            for choice in chosen.slots.iter_mut().chain([&mut chosen.hat]) {
                if matches!(choice, Choice::Named(key) if key.len() > LONGEST_KEY) {
                    *choice = Choice::Empty;
                }
            }
        }
        self
    }

    fn hats(&self) -> impl Iterator<Item = &str> {
        self.hats_of(None)
    }

    /// Only the hats of `classes`, where given: a hat of a class the mode leaves out is never worn.
    fn hats_of<'a>(&'a self, classes: Option<&'a [Class]>) -> impl Iterator<Item = &'a str> {
        self.0.iter().filter_map(move |(class, chosen)| match &chosen.hat {
            Choice::Named(hat) if classes.is_none_or(|classes| classes.iter().any(|allowed| allowed.as_str() == class)) => Some(hat.as_str()),
            _ => None,
        })
    }
}

/// A client's loadouts, on the server, on that client's link entity.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct ClientLoadouts(pub ChosenLoadouts);

/// Whether each hat somebody asked for is a hat prop in the match's packs. Asked once per stem,
/// since the answer reads and parses the prop's file, and forgotten when the packs change.
#[derive(Resource, Default, Debug)]
pub struct HatProps(BTreeMap<String, bool>);

impl HatProps {
    pub fn has(&self, stem: &str) -> bool {
        self.0.get(stem).copied().unwrap_or(false)
    }

    #[cfg(test)]
    pub fn knowing(stems: &[&str]) -> Self {
        Self(stems.iter().map(|stem| ((*stem).to_owned(), true)).collect())
    }
}

/// What `spawn_player` dresses a body from. The default is the class's own weapons and hat.
#[derive(Clone, Copy, Default)]
pub struct Outfit<'a> {
    pub chosen: Option<&'a ChosenLoadout>,
    pub hats: Option<&'a HatProps>,
}

#[derive(SystemParam)]
pub struct Outfits<'w, 's> {
    ours: Option<Res<'w, PlayerLoadouts>>,
    links: Query<'w, 's, &'static ClientLoadouts>,
    hats: Option<Res<'w, HatProps>>,
}

impl Outfits<'_, '_> {
    pub fn ours(&self, class: Class) -> ChosenLoadout {
        self.ours.as_deref().map(|ours| ours.in_use(class)).unwrap_or_default()
    }

    pub fn of_link(&self, link: Entity, class: Class) -> ChosenLoadout {
        self.links.get(link).map(|loadouts| loadouts.0.of(class)).unwrap_or_default()
    }

    pub fn outfit<'a>(&'a self, chosen: &'a ChosenLoadout) -> Outfit<'a> {
        Outfit { chosen: Some(chosen), hats: self.hats.as_deref() }
    }
}

pub struct LoadoutChoicePlugin;

impl Plugin for LoadoutChoicePlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        crate::common::assets::ensure_packs_changed(app);
        app.net_sets_in(OnEnter(MatchPhase::PreGame));
        app.init_resource::<HatProps>()
            .init_resource::<WornProps>()
            .add_systems(
                Update,
                // Before the bodies, so a hat asked about this frame is known to the body stood up in it.
                learn_the_hats.before(crate::game::net_bodies::give_bodies_to_whoever_needs_one).in_set(NetSystems::Authority),
            )
            .add_systems(OnEnter(MatchPhase::PreGame), keep_only_hats_still_chosen.in_set(NetSystems::Authority));
    }
}

pub struct LoadoutChoiceSyncPlugin;

impl Plugin for LoadoutChoiceSyncPlugin {
    fn build(&self, app: &mut App) {
        crate::common::channels::ensure(app);
        app.register_message::<ChosenLoadouts>().add_direction(NetworkDirection::ClientToServer);
        app.add_systems(Update, (send_our_loadouts, take_client_loadouts.before(learn_the_hats)));
    }
}

/// Once, on connecting: the loadout screen is only on the title screen.
fn send_our_loadouts(
    loadouts: Option<Res<PlayerLoadouts>>,
    mut clients: Query<(&mut MessageSender<ChosenLoadouts>, Ref<Connected>), With<Client>>,
) {
    let Some(loadouts) = loadouts else { return };
    for (mut sender, connected) in &mut clients {
        if connected.is_added() {
            sender.send::<ControlChannel>(ChosenLoadouts(loadouts.all_in_use()).cleaned());
        }
    }
}

/// Only a link's first message is kept: each new hat stem costs the server a file read, and a
/// client has no reason to send twice.
fn take_client_loadouts(
    mut commands: Commands,
    mut links: Query<(Entity, &mut MessageReceiver<ChosenLoadouts>, Has<ClientLoadouts>), With<ClientOf>>,
) {
    for (link, mut receiver, has_one) in &mut links {
        let first = receiver.receive().next();
        if let Some(first) = first.filter(|_| !has_one) {
            commands.entity(link).insert(ClientLoadouts(first.cleaned()));
        }
    }
}

fn is_a_hat(packs: &PackAssets, stem: &str) -> bool {
    if crate::common::resource::LogicalPath::new(&format!("props/{stem}.gpp")).is_err() {
        return false;
    }
    // The highest pack's copy is the one a body would wear.
    packs
        .match_packs()
        .iter()
        .rev()
        .find_map(|pack| crate::prop::document::load(packs, pack, stem).ok())
        .is_some_and(|prop| prop.archetype == Archetype::Hat)
}

/// Asks about each hat a loadout names, and lists a client's in [`WornProps`], so its file is
/// in the manifest before a body wears it.
fn learn_the_hats(
    ours: Option<Res<PlayerLoadouts>>,
    links: Query<Ref<ClientLoadouts>>,
    packs: Option<Res<PackAssets>>,
    mut packs_changed: MessageReader<PacksChanged>,
    (props, rules): (Option<Res<crate::prop::baked::PropCache>>, Option<Res<GameRules>>),
    mut props_at: Local<u64>,
    mut hats: ResMut<HatProps>,
    mut worn: ResMut<WornProps>,
) {
    let Some(packs) = packs else { return };
    let new_packs = packs_changed.read().count() > 0;
    if new_packs && !hats.0.is_empty() {
        hats.0.clear();
    }
    // A prop saved in the prop editor is published without `PacksChanged`, and may now be a hat.
    let generation = props.as_deref().map(|props| props.generation()).unwrap_or(0);
    let new_props = std::mem::replace(&mut *props_at, generation) != generation;
    if new_props && hats.0.values().any(|known| !known) {
        hats.0.retain(|_, known| *known);
    }
    let asked_again = ours.as_ref().is_some_and(|ours| ours.is_changed())
        || rules.as_ref().is_some_and(|rules| rules.is_changed())
        || links.iter().any(|link| link.is_changed());
    if !new_packs && !new_props && !asked_again {
        return;
    }
    let allowed = rules.as_deref().map(|rules| rules.allowed_classes());
    let ours = ours.as_deref().map(|ours| ChosenLoadouts(ours.all_in_use()));
    let ask = |hat: &str, hats: &mut HatProps| match hats.0.get(hat) {
        Some(known) => *known,
        None => {
            let known = is_a_hat(&packs, hat);
            if !known {
                // Escaped: the stem may be a client's.
                debug!("Nobody will wear {hat:?}: no pack here has a hat prop by that name");
            }
            hats.0.insert(hat.to_owned(), known);
            known
        }
    };
    for hat in ours.iter().flat_map(ChosenLoadouts::hats) {
        ask(hat, &mut hats);
    }
    for link in &links {
        for hat in link.0.hats_of(allowed.as_deref()) {
            if ask(hat, &mut hats) && !worn.contains(hat) {
                worn.add(hat);
            }
        }
    }
}

/// Without this the list would keep the hat of everybody who ever connected.
fn keep_only_hats_still_chosen(links: Query<&ClientLoadouts>, rules: Option<Res<GameRules>>, hats: Res<HatProps>, mut worn: ResMut<WornProps>) {
    let allowed = rules.as_deref().map(|rules| rules.allowed_classes());
    let chosen: BTreeSet<String> = links.iter().flat_map(|link| link.0.hats_of(allowed.as_deref())).filter(|hat| hats.has(hat)).map(str::to_owned).collect();
    if !worn.is(&chosen) {
        worn.replace(chosen);
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::common::assets::NativeFiles;
    use crate::common::weapon::Slot;

    fn wearing(class: &str, hat: &str) -> ChosenLoadouts {
        ChosenLoadouts(vec![(class.to_owned(), ChosenLoadout { hat: Choice::Named(hat.to_owned()), ..default() })])
    }

    fn a_server() -> World {
        let mut world = World::new();
        world.insert_resource(PackAssets::new(Box::new(NativeFiles)));
        world.init_resource::<Messages<PacksChanged>>();
        world.init_resource::<HatProps>();
        world.init_resource::<WornProps>();
        world
    }

    #[test]
    fn the_loadouts_survive_the_wire_encoding() {
        let mut chosen = ChosenLoadout { hat: Choice::Named("top_hat".into()), ..default() };
        chosen.slots[1] = Choice::Named("pistol".into());
        chosen.slots[2] = Choice::Empty;
        let sent = ChosenLoadouts(vec![("mercenary".into(), chosen), ("scout".into(), ChosenLoadout::default())]);
        let bytes = postcard::to_allocvec(&sent).unwrap();
        assert_eq!(postcard::from_bytes::<ChosenLoadouts>(&bytes).unwrap(), sent);
    }

    #[test]
    fn a_key_too_long_to_be_one_is_an_empty_slot() {
        let long = "x".repeat(LONGEST_KEY + 1);
        let mut chosen = ChosenLoadout { hat: Choice::Named(long.clone()), ..default() };
        chosen.slots[0] = Choice::Named(long.clone());
        let cleaned = ChosenLoadouts(vec![("mercenary".into(), chosen), (long, ChosenLoadout::default())]).cleaned();
        assert_eq!(cleaned.0.len(), 1);
        assert_eq!(cleaned.0[0].1.hat, Choice::Empty);
        assert_eq!(*cleaned.0[0].1.at(Slot::Primary), Choice::Empty);
    }

    #[test]
    fn a_clients_hat_is_listed_once_the_server_has_it() {
        let mut world = a_server();
        world.spawn(ClientLoadouts(wearing("scout", "top_hat")));
        world.spawn(ClientLoadouts(wearing("scout", "no_such_hat")));
        // A prop, and not a hat.
        world.spawn(ClientLoadouts(wearing("scout", "crate")));
        world.run_system_once(learn_the_hats).unwrap();

        let hats = world.resource::<HatProps>();
        assert!(hats.has("top_hat"));
        assert!(!hats.has("no_such_hat"));
        assert!(!hats.has("crate"));
        let worn = world.resource::<WornProps>();
        assert!(worn.contains("top_hat"));
        assert!(!worn.contains("no_such_hat") && !worn.contains("crate"));
    }

    #[test]
    fn a_hat_of_a_class_the_mode_leaves_out_is_not_listed() {
        use crate::common::game_rules::ModeRules;
        let mut world = a_server();
        world.insert_resource(GameRules(ModeRules { classes: vec![Class::Mercenary], ..default() }));
        world.spawn(ClientLoadouts(wearing("scout", "top_hat")));
        world.run_system_once(learn_the_hats).unwrap();
        assert!(world.resource::<WornProps>().is_empty());

        world.spawn(ClientLoadouts(wearing("mercenary", "top_hat")));
        world.run_system_once(learn_the_hats).unwrap();
        assert!(world.resource::<WornProps>().contains("top_hat"));
    }

    #[test]
    fn a_hat_nobody_connected_chose_is_dropped_at_the_pre_game() {
        let mut world = a_server();
        let link = world.spawn(ClientLoadouts(wearing("scout", "top_hat"))).id();
        world.run_system_once(learn_the_hats).unwrap();
        world.run_system_once(keep_only_hats_still_chosen).unwrap();
        assert!(world.resource::<WornProps>().contains("top_hat"), "a connected client's hat was dropped");

        world.despawn(link);
        world.run_system_once(keep_only_hats_still_chosen).unwrap();
        assert!(world.resource::<WornProps>().is_empty());
    }
}
