//! A player's loadouts: for each class, five weapon loadouts and five cosmetic loadouts, with one
//! of each in use. One file per class in `assets/user/player_loadouts/` (`player_loadouts-N/` for
//! `--profile N`). The plan is `documentation/loadouts.md`.
//!
//! A class loadout is the pack's entry in `loadouts.toml` ([`Loadout`]); a player loadout is a
//! choice within it, and [`Loadout::resolve`] is the one place the two meet.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::assets::USER_PACK;
use crate::common::class::Class;
use crate::common::player_settings::Profile;
use crate::common::weapon::{Loadout, Slot, WeaponCatalog, WeaponId, SLOTS};

/// Loadouts of each kind per class.
pub const LOADOUTS: usize = 5;
/// Characters in a loadout's name.
pub const NAME_LIMIT: usize = 24;

const FOLDER: &str = "player_loadouts";
#[cfg(not(target_arch = "wasm32"))]
const WRITE_AFTER_SECONDS: f32 = 0.5;

/// What a player wants in one slot. In a file: no key, `""`, or a file stem.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Choice {
    /// The class's own default, whatever a pack makes it.
    #[default]
    Default,
    Empty,
    Named(String),
}

impl Choice {
    fn is_default(&self) -> bool {
        *self == Choice::Default
    }
}

/// A [`Choice`] as a class file writes it. `Default` has no string of its own, so every field
/// written this way also skips it.
mod in_file {
    use super::Choice;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(choice: &Choice, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match choice {
            Choice::Named(key) => key,
            Choice::Default | Choice::Empty => "",
        })
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Choice, D::Error> {
        let key = String::deserialize(deserializer)?;
        Ok(if key.is_empty() { Choice::Empty } else { Choice::Named(key) })
    }
}

fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(NAME_LIMIT).collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WeaponLoadout {
    /// Empty is shown as "Loadout N".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(with = "in_file", skip_serializing_if = "Choice::is_default")]
    pub primary: Choice,
    #[serde(with = "in_file", skip_serializing_if = "Choice::is_default")]
    pub secondary: Choice,
    #[serde(with = "in_file", skip_serializing_if = "Choice::is_default")]
    pub melee: Choice,
    #[serde(with = "in_file", skip_serializing_if = "Choice::is_default")]
    pub utility: Choice,
    #[serde(with = "in_file", skip_serializing_if = "Choice::is_default")]
    pub gadget: Choice,
    #[serde(with = "in_file", skip_serializing_if = "Choice::is_default")]
    pub special: Choice,
}

impl WeaponLoadout {
    pub fn at(&self, slot: Slot) -> &Choice {
        match slot {
            Slot::Primary => &self.primary,
            Slot::Secondary => &self.secondary,
            Slot::Melee => &self.melee,
            Slot::Utility => &self.utility,
            Slot::Gadget => &self.gadget,
            Slot::Special => &self.special,
        }
    }

    pub fn set(&mut self, slot: Slot, choice: Choice) {
        *match slot {
            Slot::Primary => &mut self.primary,
            Slot::Secondary => &mut self.secondary,
            Slot::Melee => &mut self.melee,
            Slot::Utility => &mut self.utility,
            Slot::Gadget => &mut self.gadget,
            Slot::Special => &mut self.special,
        } = choice;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CosmeticLoadout {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// A prop's file stem.
    #[serde(with = "in_file", skip_serializing_if = "Choice::is_default")]
    pub hat: Choice,
}

/// One class's file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ClassFile", into = "ClassFile")]
pub struct ClassLoadouts {
    /// Index into `weapons`.
    weapons_in_use: usize,
    /// Index into `cosmetics`.
    cosmetics_in_use: usize,
    pub weapons: [WeaponLoadout; LOADOUTS],
    pub cosmetics: [CosmeticLoadout; LOADOUTS],
}

impl ClassLoadouts {
    pub fn weapons_in_use(&self) -> usize {
        self.weapons_in_use
    }

    pub fn cosmetics_in_use(&self) -> usize {
        self.cosmetics_in_use
    }

    /// `index` past the last loadout is the last.
    pub fn use_weapons(&mut self, index: usize) {
        self.weapons_in_use = index.min(LOADOUTS - 1);
    }

    pub fn use_cosmetics(&mut self, index: usize) {
        self.cosmetics_in_use = index.min(LOADOUTS - 1);
    }

    pub fn in_use(&self) -> ChosenLoadout {
        let weapons = &self.weapons[self.weapons_in_use];
        ChosenLoadout { slots: Slot::ALL.map(|slot| weapons.at(slot).clone()), hat: self.cosmetics[self.cosmetics_in_use].hat.clone() }
    }
}

/// The file's shape: loadouts numbered from 1, and only those that differ from the default.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct ClassFile {
    #[serde(skip_serializing_if = "is_first")]
    weapons_in_use: i64,
    #[serde(skip_serializing_if = "is_first")]
    cosmetics_in_use: i64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    weapons: BTreeMap<String, WeaponLoadout>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    cosmetics: BTreeMap<String, CosmeticLoadout>,
}

fn is_first(number: &i64) -> bool {
    *number == 1
}

/// A number outside 1 to [`LOADOUTS`] is the first; 0 is what an absent key reads as.
fn index_of(number: i64) -> usize {
    usize::try_from(number - 1).ok().filter(|index| *index < LOADOUTS).unwrap_or(0)
}

fn numbered<T: Default + PartialEq + Clone>(loadouts: &[T; LOADOUTS]) -> BTreeMap<String, T> {
    let unset = T::default();
    loadouts.iter().enumerate().filter(|(_, loadout)| **loadout != unset).map(|(index, loadout)| ((index + 1).to_string(), loadout.clone())).collect()
}

fn in_places<T: Default>(mut numbered: BTreeMap<String, T>) -> [T; LOADOUTS] {
    std::array::from_fn(|index| numbered.remove(&(index + 1).to_string()).unwrap_or_default())
}

impl From<ClassFile> for ClassLoadouts {
    fn from(file: ClassFile) -> Self {
        let mut weapons = in_places(file.weapons);
        let mut cosmetics = in_places(file.cosmetics);
        for loadout in &mut weapons {
            loadout.name = clean_name(&loadout.name);
        }
        for loadout in &mut cosmetics {
            loadout.name = clean_name(&loadout.name);
        }
        Self { weapons_in_use: index_of(file.weapons_in_use), cosmetics_in_use: index_of(file.cosmetics_in_use), weapons, cosmetics }
    }
}

impl From<ClassLoadouts> for ClassFile {
    fn from(mut loadouts: ClassLoadouts) -> Self {
        for loadout in &mut loadouts.weapons {
            loadout.name = clean_name(&loadout.name);
        }
        for loadout in &mut loadouts.cosmetics {
            loadout.name = clean_name(&loadout.name);
        }
        Self {
            weapons_in_use: loadouts.weapons_in_use as i64 + 1,
            cosmetics_in_use: loadouts.cosmetics_in_use as i64 + 1,
            weapons: numbered(&loadouts.weapons),
            cosmetics: numbered(&loadouts.cosmetics),
        }
    }
}

/// The loadout a player has in use for one class: a choice per [`Slot::ALL`] and one for the hat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChosenLoadout {
    pub slots: [Choice; SLOTS],
    pub hat: Choice,
}

impl ChosenLoadout {
    pub fn at(&self, slot: Slot) -> &Choice {
        &self.slots[Slot::ALL.iter().position(|at| *at == slot).unwrap_or(0)]
    }
}

/// What a body gets from a [`ChosenLoadout`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    /// In the class loadout's slot order; a slot left empty is absent.
    pub weapons: Vec<(Slot, WeaponId)>,
    pub hat: Option<String>,
}

impl Loadout {
    /// A weapon the slot does not permit, or a hat `has_hat` does not know, is skipped: the slot is
    /// empty. A slot the class does not use is not read.
    pub fn resolve(&self, chosen: &ChosenLoadout, has_hat: impl Fn(&str) -> bool) -> Resolved {
        let weapons = self
            .slots
            .iter()
            .filter_map(|(slot, choices)| {
                let weapon = match chosen.at(*slot) {
                    Choice::Default => choices.default,
                    Choice::Empty => None,
                    Choice::Named(key) => Some(WeaponId::of(key)).filter(|id| choices.permitted.contains(id)),
                };
                Some((*slot, weapon?))
            })
            .collect();
        let hat = match &chosen.hat {
            Choice::Default => self.hat.clone(),
            Choice::Empty => None,
            Choice::Named(name) => has_hat(name).then(|| name.clone()),
        };
        Resolved { weapons, hat }
    }

    /// The weapon keys in `loadouts` this class loadout would skip, each with its slot.
    fn skipped(&self, loadouts: &ClassLoadouts) -> Vec<(Slot, String)> {
        let mut skipped = Vec::new();
        for weapons in &loadouts.weapons {
            for slot in Slot::ALL {
                let Choice::Named(key) = weapons.at(slot) else { continue };
                let permitted = self.at(slot).is_some_and(|choices| choices.permitted.contains(&WeaponId::of(key)));
                if !permitted && !skipped.iter().any(|(at, other)| *at == slot && other == key) {
                    skipped.push((slot, key.clone()));
                }
            }
        }
        skipped
    }
}

/// This machine's player's loadouts, by class key. A class with no entry has the defaults.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerLoadouts {
    classes: BTreeMap<String, ClassLoadouts>,
}

impl PlayerLoadouts {
    pub fn of(&self, class: Class) -> ClassLoadouts {
        self.classes.get(class.as_str()).cloned().unwrap_or_default()
    }

    /// Writing through this is what saves: the file plugin compares by value.
    pub fn edit(&mut self, class: Class) -> &mut ClassLoadouts {
        self.classes.entry(Class::key(class)).or_default()
    }

    pub fn in_use(&self, class: Class) -> ChosenLoadout {
        self.classes.get(class.as_str()).map(ClassLoadouts::in_use).unwrap_or_default()
    }

    /// By class key, for every class with an entry.
    pub fn all_in_use(&self) -> Vec<(String, ChosenLoadout)> {
        self.classes.iter().map(|(class, loadouts)| (class.clone(), loadouts.in_use())).collect()
    }
}

pub fn folder(profile: Profile) -> PathBuf {
    let folder = match profile.0 {
        None => FOLDER.to_owned(),
        Some(n) => format!("{FOLDER}-{n}"),
    };
    Path::new(USER_PACK).join(folder)
}

/// Every class file in `folder` that reads. No folder is a first run.
#[cfg(not(target_arch = "wasm32"))]
pub fn load(folder: &Path) -> PlayerLoadouts {
    let mut loadouts = PlayerLoadouts::default();
    let Ok(entries) = std::fs::read_dir(folder) else { return loadouts };
    for path in entries.flatten().map(|entry| entry.path()) {
        let Some(class) = path.file_stem().and_then(|stem| stem.to_str()).filter(|stem| Class::is_key(stem)) else { continue };
        if path.extension().and_then(|extension| extension.to_str()) != Some("toml") {
            continue;
        }
        let read = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| toml::from_str::<ClassLoadouts>(&text).map_err(|e| e.to_string()));
        match read {
            Ok(class_loadouts) => {
                loadouts.classes.insert(class.to_owned(), class_loadouts);
            }
            Err(e) => warn!("{} will not read, so that class has the default loadouts: {e}", path.display()),
        }
    }
    loadouts
}

/// A browser has no folder to read.
#[cfg(target_arch = "wasm32")]
pub fn load(_folder: &Path) -> PlayerLoadouts {
    PlayerLoadouts::default()
}

#[cfg(not(target_arch = "wasm32"))]
/// `text` with `loadouts` written into it, touching only what differs from what `text` holds.
/// `None` if `text` is not a class file, which is then left alone.
fn written_into(text: &str, loadouts: &ClassLoadouts) -> Option<String> {
    let before: ClassLoadouts = toml::from_str(text).ok()?;
    let mut doc: toml_edit::DocumentMut = text.parse().ok()?;
    let before = crate::common::toml_merge::to_table(&before).ok()?;
    let after = crate::common::toml_merge::to_table(loadouts).ok()?;
    crate::common::toml_merge::merge_at(&mut doc, &[], &before, &after);
    Some(doc.to_string())
}

/// Says once per class, when its class loadout is first known, which saved choices will be skipped.
/// Run only when the catalog changes.
pub(crate) fn warn_about_skipped_choices(loadouts: Res<PlayerLoadouts>, catalog: Res<WeaponCatalog>, mut checked: Local<std::collections::BTreeSet<String>>) {
    for (key, class_loadouts) in &loadouts.classes {
        if checked.contains(key) {
            continue;
        }
        let Some(loadout) = Class::named(key).and_then(|class| catalog.loadout(class)) else { continue };
        checked.insert(key.clone());
        for (slot, weapon) in loadout.skipped(class_loadouts) {
            warn!("The {key} loadouts ask for `{weapon}` as {slot:?}, which the class does not permit there, so that slot is empty");
        }
    }
}

/// Writes each changed class file half a second after the last change. The app binary only, so
/// tests write nothing.
pub struct PlayerLoadoutsFilePlugin;

impl Plugin for PlayerLoadoutsFilePlugin {
    #[cfg(not(target_arch = "wasm32"))]
    fn build(&self, app: &mut App) {
        app.add_systems(Update, write_changed_files.run_if(resource_exists::<PlayerLoadouts>));
    }

    #[cfg(target_arch = "wasm32")]
    fn build(&self, _app: &mut App) {}
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Written {
    written: Option<PlayerLoadouts>,
    /// The loadouts last seen, and since when.
    seen: Option<(PlayerLoadouts, f32)>,
}

#[cfg(not(target_arch = "wasm32"))]
fn write_changed_files(loadouts: Res<PlayerLoadouts>, profile: Option<Res<Profile>>, time: Res<Time<Real>>, mut state: Local<Written>) {
    let now = time.elapsed_secs();
    let written = state.written.get_or_insert_with(|| loadouts.clone()).clone();
    if state.seen.as_ref().is_none_or(|(seen, _)| *seen != *loadouts) {
        state.seen = Some((loadouts.clone(), now));
    }
    let Some((_, since)) = state.seen else { return };
    if *loadouts == written || now - since < WRITE_AFTER_SECONDS {
        return;
    }
    let folder = folder(profile.map(|profile| *profile).unwrap_or_default());
    for (class, class_loadouts) in &loadouts.classes {
        let was = written.classes.get(class);
        // `edit` makes an entry for a class it only looked at.
        if was == Some(class_loadouts) || (was.is_none() && *class_loadouts == ClassLoadouts::default()) {
            continue;
        }
        let path = folder.join(format!("{class}.toml"));
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                error!("Could not read {} to save the loadouts into it: {error}", path.display());
                continue;
            }
        };
        let text = match written_into(&text, class_loadouts) {
            Some(text) => Some(text),
            // The class has played as its defaults since startup, so the file is moved aside
            // rather than losing what was edited since.
            None => {
                // Stamped, so a second bad file does not replace the first.
                let aside = path.with_extension(format!("unreadable-{}.toml", chrono::Local::now().format("%Y%m%d-%H%M%S")));
                match std::fs::rename(&path, &aside) {
                    Ok(()) => {
                        warn!("{} will not read, so it was moved to {} and the loadouts saved fresh", path.display(), aside.display());
                        written_into("", class_loadouts)
                    }
                    Err(error) => {
                        error!("{} will not read and could not be moved aside, so the loadouts were not saved: {error}", path.display());
                        None
                    }
                }
            }
        };
        let Some(text) = text else { continue };
        if let Err(error) = crate::common::toml_merge::write_atomically(&path, &text) {
            error!("Could not save the loadouts: {error}");
        }
    }
    // Not tried again until they change, whether or not a write went through.
    state.written = Some(loadouts.clone());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::weapon::SlotChoices;

    const FILE: &str = r#"# mine
weapons_in_use = 2
cosmetics_in_use = 3

[weapons.1]
name = "Close range"
primary = "shotgun"   # for corridors
secondary = "pistol"

[weapons.2]
name = "Rockets"
secondary = "rocket_launcher"
special = ""

[cosmetics.1]
name = "Formal"
hat = "top_hat"

[cosmetics.3]
hat = ""
"#;

    fn read(text: &str) -> ClassLoadouts {
        toml::from_str(text).unwrap()
    }

    fn mercenary() -> Loadout {
        let id = WeaponId::of;
        let mut loadout = Loadout { hat: Some("top_hat".into()), ..default() };
        loadout.set(Slot::Primary, SlotChoices { permitted: vec![id("sniper_rifle"), id("shotgun")], default: None });
        loadout.set(Slot::Secondary, SlotChoices { permitted: vec![id("rocket_launcher"), id("pistol")], default: Some(id("rocket_launcher")) });
        loadout.set(Slot::Special, SlotChoices { permitted: vec![id("rpg")], default: Some(id("rpg")) });
        loadout
    }

    #[test]
    fn a_class_file_reads_as_written() {
        let loadouts = read(FILE);
        assert_eq!(loadouts.weapons_in_use(), 1);
        assert_eq!(loadouts.cosmetics_in_use(), 2);
        assert_eq!(loadouts.weapons[0].name, "Close range");
        assert_eq!(loadouts.weapons[0].primary, Choice::Named("shotgun".into()));
        assert_eq!(loadouts.weapons[1].primary, Choice::Default);
        assert_eq!(loadouts.weapons[1].special, Choice::Empty);
        assert_eq!(loadouts.weapons[2], WeaponLoadout::default());
        assert_eq!(loadouts.in_use().hat, Choice::Empty);
    }

    #[test]
    fn an_empty_file_is_five_defaults_with_the_first_in_use() {
        assert_eq!(read(""), ClassLoadouts::default());
        assert_eq!(read("weapons_in_use = 9\ncosmetics_in_use = -1\n"), ClassLoadouts::default());
    }

    #[test]
    fn a_long_name_is_cut_when_read() {
        let loadouts = read("[weapons.1]\nname = \"abcdefghijklmnopqrstuvwxyz0123\"\n");
        assert_eq!(loadouts.weapons[0].name.chars().count(), NAME_LIMIT);
    }

    /// Fails if a save rewrites a file nobody edited, which would drop its comments and spacing.
    #[test]
    fn saving_an_untouched_file_changes_no_bytes() {
        assert_eq!(written_into(FILE, &read(FILE)).unwrap(), FILE);
    }

    #[test]
    fn one_edit_changes_one_line() {
        let mut loadouts = read(FILE);
        loadouts.weapons[0].set(Slot::Secondary, Choice::Named("rocket_launcher".into()));
        let saved = written_into(FILE, &loadouts).unwrap();
        let changed: Vec<_> = FILE.lines().zip(saved.lines()).filter(|(was, now)| was != now).collect();
        assert_eq!(changed, [("secondary = \"pistol\"", "secondary = \"rocket_launcher\"")]);
        assert_eq!(read(&saved), loadouts);
    }

    #[test]
    fn a_default_loadout_writes_no_table() {
        assert_eq!(toml::to_string(&ClassLoadouts::default()).unwrap(), "");
        let mut loadouts = read(FILE);
        loadouts.cosmetics[2] = CosmeticLoadout::default();
        loadouts.use_cosmetics(0);
        let saved = written_into(FILE, &loadouts).unwrap();
        assert!(!saved.contains("cosmetics.3") && !saved.contains("cosmetics_in_use"), "{saved}");
        assert_eq!(read(&saved), loadouts);
    }

    #[test]
    fn a_new_file_is_written_from_nothing() {
        let mut loadouts = ClassLoadouts::default();
        loadouts.weapons[3].name = "Late".into();
        loadouts.weapons[3].set(Slot::Melee, Choice::Empty);
        loadouts.use_weapons(3);
        let saved = written_into("", &loadouts).unwrap();
        assert_eq!(read(&saved), loadouts, "{saved}");
    }

    /// Fails if a key added at the root lands under a table's header.
    #[test]
    fn the_number_in_use_is_added_to_a_file_that_has_tables() {
        let text = "[weapons.1]\nname = \"A\"\n\n[cosmetics.2]\nhat = \"\"\n";
        let mut loadouts = read(text);
        loadouts.use_weapons(1);
        loadouts.use_cosmetics(4);
        let saved = written_into(text, &loadouts).unwrap();
        assert_eq!(read(&saved), loadouts, "{saved}");
    }

    #[test]
    fn a_name_is_cut_when_written() {
        let mut loadouts = ClassLoadouts::default();
        loadouts.weapons[0].name = "abcdefghijklmnopqrstuvwxyz0123".into();
        let saved = written_into("", &loadouts).unwrap();
        assert_eq!(read(&saved).weapons[0].name.chars().count(), NAME_LIMIT);
    }

    /// Fails if a default slot and an empty one stop being told apart off the wire.
    #[test]
    fn a_chosen_loadout_survives_the_wire_encoding() {
        let mut chosen = ChosenLoadout::default();
        chosen.slots[1] = Choice::Empty;
        chosen.slots[2] = Choice::Named("stop_sign".into());
        chosen.hat = Choice::Empty;
        let bytes = postcard::to_allocvec(&chosen).unwrap();
        assert_eq!(postcard::from_bytes::<ChosenLoadout>(&bytes).unwrap(), chosen);
    }

    #[test]
    fn a_file_that_is_not_a_class_file_is_left_alone() {
        assert!(written_into("weapons = 2\n", &ClassLoadouts::default()).is_none());
    }

    #[test]
    fn a_default_choice_follows_the_class() {
        let resolved = mercenary().resolve(&ChosenLoadout::default(), |_| true);
        assert_eq!(resolved.weapons, [(Slot::Secondary, WeaponId::of("rocket_launcher")), (Slot::Special, WeaponId::of("rpg"))]);
        assert_eq!(resolved.hat.as_deref(), Some("top_hat"));
    }

    #[test]
    fn a_permitted_choice_is_carried() {
        let mut weapons = WeaponLoadout::default();
        weapons.set(Slot::Primary, Choice::Named("shotgun".into()));
        weapons.set(Slot::Secondary, Choice::Named("pistol".into()));
        let chosen = ChosenLoadout { slots: Slot::ALL.map(|slot| weapons.at(slot).clone()), hat: Choice::Named("cap".into()) };
        let resolved = mercenary().resolve(&chosen, |hat| hat == "cap");
        assert_eq!(resolved.weapons, [(Slot::Primary, WeaponId::of("shotgun")), (Slot::Secondary, WeaponId::of("pistol")), (Slot::Special, WeaponId::of("rpg"))]);
        assert_eq!(resolved.hat.as_deref(), Some("cap"));
    }

    #[test]
    fn a_choice_the_class_does_not_permit_is_skipped() {
        let mut weapons = WeaponLoadout::default();
        weapons.set(Slot::Secondary, Choice::Named("shotgun".into()));
        weapons.set(Slot::Melee, Choice::Named("stop_sign".into()));
        let chosen = ChosenLoadout { slots: Slot::ALL.map(|slot| weapons.at(slot).clone()), hat: Choice::Named("gone".into()) };
        let resolved = mercenary().resolve(&chosen, |_| false);
        assert_eq!(resolved.weapons, [(Slot::Special, WeaponId::of("rpg"))]);
        assert_eq!(resolved.hat, None);

        let mut loadouts = ClassLoadouts::default();
        loadouts.weapons[4] = weapons;
        assert_eq!(mercenary().skipped(&loadouts), [(Slot::Secondary, "shotgun".to_owned()), (Slot::Melee, "stop_sign".to_owned())]);
    }

    #[test]
    fn an_empty_slot_stays_empty() {
        let mut chosen = ChosenLoadout::default();
        chosen.slots[1] = Choice::Empty;
        chosen.hat = Choice::Empty;
        let resolved = mercenary().resolve(&chosen, |_| true);
        assert_eq!(resolved.weapons, [(Slot::Special, WeaponId::of("rpg"))]);
        assert_eq!(resolved.hat, None);
    }

    #[test]
    fn each_profile_has_its_own_folder() {
        assert!(folder(Profile(None)).ends_with("player_loadouts"));
        assert!(folder(Profile(Some(2))).ends_with("player_loadouts-2"));
    }

    /// Fails if one bad file costs the other classes their loadouts.
    #[test]
    fn a_folder_reads_each_class_file_and_passes_over_a_bad_one() {
        let folder = std::env::temp_dir().join(format!("grackle_player_loadouts_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mercenary.toml"), FILE).unwrap();
        std::fs::write(folder.join("scout.toml"), "weapons = 2\n").unwrap();
        std::fs::write(folder.join("notes.txt"), "").unwrap();
        let loadouts = load(&folder);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(loadouts.of(Class::Mercenary), read(FILE));
        assert_eq!(loadouts.classes.len(), 1);
    }

    #[test]
    fn a_class_with_no_file_has_the_defaults_and_editing_it_makes_an_entry() {
        let mut loadouts = PlayerLoadouts::default();
        assert_eq!(loadouts.in_use(Class::Scout), ChosenLoadout::default());
        loadouts.edit(Class::Scout).cosmetics[0].hat = Choice::Empty;
        assert_eq!(loadouts.in_use(Class::Scout).hat, Choice::Empty);
        assert_eq!(loadouts.in_use(Class::Mercenary), ChosenLoadout::default());
    }
}
