//! What the person at this machine has chosen about how they play: a name,
//! whether to reload unasked, how wide they see and how loud they hear. Edited in the Settings window, kept in
//! the user pack, and sent to the server, which is where it is acted on.
//! `--profile N` keeps a second set in a file of its own, so two copies on one
//! machine can be two players.
//!
//! The server keeps a client's as a [`ClientSettings`] on its link entity,
//! beside its `Identity`, and its own as the [`PlayerSettings`] resource.
//! [`settings_of`] is the one way to ask which applies to whom.

use std::path::Path;

use bevy::prelude::*;
use lightyear::prelude::server::ClientOf;
use lightyear::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::channels::ControlChannel;
use crate::common::assets::USER_PACK;

const SETTINGS_FILE: &str = "player.toml";

/// Characters; a longer name is cut, here and on the server.
pub const NAME_LIMIT: usize = 24;

/// Degrees, vertical.
pub const DEFAULT_FIELD_OF_VIEW: u32 = 80;
pub const FIELD_OF_VIEW_RANGE: std::ops::RangeInclusive<u32> = 45..=110;
/// The most of each kind of debris decal this machine keeps.
pub const DEBRIS_RANGE: std::ops::RangeInclusive<u32> = 0..=512;

/// Percent.
pub const VOLUME_RANGE: std::ops::RangeInclusive<u32> = 0..=100;

/// Percents, so the type keeps `Eq`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundSettings {
    pub master: u32,
    /// Nothing plays a sound effect yet.
    pub effects: u32,
    pub music: u32,
    /// So players at one table do not hear several tracks at once. See
    /// [`crate::game::soundtrack::on_a_local_network`].
    pub mute_music_on_lan: bool,
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self { master: 100, effects: 100, music: 60, mute_music_on_lan: true }
    }
}

impl SoundSettings {
    fn clamped(self) -> Self {
        let clamp = |n: u32| n.min(*VOLUME_RANGE.end());
        Self { master: clamp(self.master), effects: clamp(self.effects), music: clamp(self.music), ..self }
    }

    /// Linear gain, 0 to 1.
    pub fn music_gain(&self) -> f32 {
        (self.master as f32 / 100.0) * (self.music as f32 / 100.0)
    }
}

/// Drawing only: each machine places its own marks, so these change nobody else's view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DebrisDecals {
    pub bullet_holes: u32,
    pub blood: u32,
    pub scorch: u32,
}

impl Default for DebrisDecals {
    fn default() -> Self {
        Self { bullet_holes: 200, blood: 64, scorch: 32 }
    }
}

impl DebrisDecals {
    fn clamped(self) -> Self {
        let clamp = |n: u32| n.clamp(*DEBRIS_RANGE.start(), *DEBRIS_RANGE.end());
        Self { bullet_holes: clamp(self.bullet_holes), blood: clamp(self.blood), scorch: clamp(self.scorch) }
    }
}

/// Acted on by this machine, not the server: hold-to-sight travels in the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccessibilitySettings {
    /// Each press of crouch ducks or stands, rather than holding it to duck.
    pub crouch_toggle: bool,
    /// Each press of a scope's button raises or lowers the sights; off, they are up while it is
    /// held.
    pub sighting_toggle: bool,
    /// Leaves out the HUD's flames along the bottom and the flames on the body or corpse viewed.
    pub reduce_particles: bool,
}

impl Default for AccessibilitySettings {
    fn default() -> Self {
        Self { crouch_toggle: false, sighting_toggle: true, reduce_particles: false }
    }
}

#[derive(Resource, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerSettings {
    /// Anything, unchecked and not unique. Empty is shown as "Player {id}".
    pub name: String,
    /// Reload a short clip after a second without firing.
    pub auto_reload: bool,
    /// Degrees, vertical.
    pub field_of_view: u32,
    pub debris: DebrisDecals,
    pub sound: SoundSettings,
    pub accessibility: AccessibilitySettings,
}

impl Default for PlayerSettings {
    fn default() -> Self {
        Self { name: String::new(), auto_reload: true, field_of_view: DEFAULT_FIELD_OF_VIEW, debris: DebrisDecals::default(), sound: SoundSettings::default(), accessibility: AccessibilitySettings::default() }
    }
}

impl PlayerSettings {
    /// As the server holds it: no control characters, which would break a
    /// scoreboard row over several lines, trimmed and cut to [`NAME_LIMIT`].
    pub fn cleaned(mut self) -> Self {
        let printable: String = self.name.chars().filter(|c| !c.is_control()).collect();
        self.name = printable.trim().chars().take(NAME_LIMIT).collect();
        self.field_of_view = self.field_of_view.clamp(*FIELD_OF_VIEW_RANGE.start(), *FIELD_OF_VIEW_RANGE.end());
        self.debris = self.debris.clamped();
        self.sound = self.sound.clamped();
        self
    }
}

/// A client's settings, on the server, on that client's link entity. Gone with
/// the connection, like its `Identity`.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct ClientSettings(pub PlayerSettings);

/// Whose settings apply to a player: ours for the body this machine plays,
/// else the client's on `link`, else the defaults.
pub fn settings_of<'a>(
    ours: bool,
    link: Option<&'a ClientSettings>,
    local: Option<&'a PlayerSettings>,
    fallback: &'a PlayerSettings,
) -> &'a PlayerSettings {
    match ours {
        true => local.unwrap_or(fallback),
        false => link.map_or(fallback, |link| &link.0),
    }
}

/// Which settings file this process reads and writes: `None` is the usual
/// player, `Some(1..=9)` a profile.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Profile(pub Option<u8>);

#[derive(Default)]
pub struct PlayerSettingsPlugin {
    pub profile: Option<u8>,
}

impl Plugin for PlayerSettingsPlugin {
    fn build(&self, app: &mut App) {
        let profile = Profile(self.profile);
        app.insert_resource(profile)
            .insert_resource(load(profile))
            .insert_resource(crate::common::player_loadouts::load(&crate::common::player_loadouts::folder(profile)))
            .add_systems(Update, (save_on_change.run_if(resource_changed::<PlayerSettings>), crate::common::player_loadouts::warn_about_skipped_choices.run_if(resource_exists_and_changed::<crate::common::weapon::WeaponCatalog>)));
    }
}

/// The wire half, beside the transport's other plugins.
pub struct PlayerSettingsSyncPlugin;

impl Plugin for PlayerSettingsSyncPlugin {
    fn build(&self, app: &mut App) {
        crate::common::channels::ensure(app);
        app.register_message::<PlayerSettings>().add_direction(NetworkDirection::ClientToServer);
        app.add_systems(Update, (send_our_settings, take_client_settings));
    }
}

fn path(profile: Profile) -> std::path::PathBuf {
    let file = match profile.0 {
        None => SETTINGS_FILE.to_owned(),
        Some(n) => format!("player-{n}.toml"),
    };
    Path::new(USER_PACK).join(file)
}

/// Defaults if there is no file or it will not read, which is a first run
/// rather than an error worth stopping for.
fn load(profile: Profile) -> PlayerSettings {
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(text) = std::fs::read_to_string(path(profile)) {
        match toml::from_str::<PlayerSettings>(&text) {
            Ok(settings) => {
                let mut settings = settings.cleaned();
                crate::common::kick::strip_reserved_start(&mut settings.name);
                return settings;
            }
            Err(e) => warn!("{} will not read, so the defaults stand: {e}", path(profile).display()),
        }
    }
    PlayerSettings::default()
}

/// On every change: a name is typed a letter at a time, and the file is a few
/// bytes.
fn save_on_change(settings: Res<PlayerSettings>, profile: Res<Profile>) {
    if settings.is_added() {
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let text = match toml::to_string(&*settings) {
            Ok(text) => text,
            Err(e) => return error!("Could not write the player settings for {}: {e}", path(*profile).display()),
        };
        if let Err(e) = std::fs::write(path(*profile), text) {
            error!("Could not save {}: {e}", path(*profile).display());
        }
    }
}

/// On connecting, and again on every change while connected.
fn send_our_settings(
    settings: Option<Res<PlayerSettings>>,
    mut clients: Query<(&mut MessageSender<PlayerSettings>, Ref<Connected>), With<Client>>,
) {
    let Some(settings) = settings else { return };
    for (mut sender, connected) in &mut clients {
        if connected.is_added() || settings.is_changed() {
            sender.send::<ControlChannel>(settings.clone().cleaned());
        }
    }
}

/// Cleaned again here: a client is not trusted to have done it.
fn take_client_settings(
    mut commands: Commands,
    mut links: Query<(Entity, &mut MessageReceiver<PlayerSettings>, Option<&crate::common::auth::join::Verified>), With<ClientOf>>,
) {
    for (link, mut receiver, verified) in &mut links {
        if let Some(latest) = receiver.receive().last() {
            let mut settings = latest.cleaned();
            // An account's name, not the one the client sends, from the first frame anything reads it.
            if let Some(verified) = verified {
                settings.name = verified.name.clone();
            }
            commands.entity(link).insert(ClientSettings(settings));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_profile_has_its_own_file() {
        assert!(path(Profile(None)).ends_with("player.toml"));
        assert!(path(Profile(Some(2))).ends_with("player-2.toml"));
        assert_ne!(path(Profile(Some(2))), path(Profile(Some(3))));
    }

    #[test]
    fn debris_limits_are_kept_in_range_and_default_when_missing() {
        let wild = PlayerSettings { debris: DebrisDecals { bullet_holes: 9000, blood: 3, scorch: 0 }, ..Default::default() }.cleaned();
        assert_eq!(wild.debris, DebrisDecals { bullet_holes: 512, blood: 3, scorch: 0 });
        let old: PlayerSettings = toml::from_str("name = \"Ada\"").unwrap();
        assert_eq!(old.debris, DebrisDecals::default());
    }

    #[test]
    fn volumes_stay_percents_and_default_when_missing() {
        let loud = PlayerSettings { sound: SoundSettings { master: 300, music: 50, ..Default::default() }, ..Default::default() }.cleaned();
        assert_eq!((loud.sound.master, loud.sound.music), (100, 50));
        assert!((loud.sound.music_gain() - 0.5).abs() < 1e-6);
        let old: PlayerSettings = toml::from_str("name = \"Ada\"").unwrap();
        assert_eq!(old.sound, SoundSettings::default());
    }

    #[test]
    fn a_name_loses_its_control_characters() {
        let broken = PlayerSettings { name: "a\n\n\tb\u{7}".into(), auto_reload: true, ..Default::default() }.cleaned();
        assert_eq!(broken.name, "ab");
    }

    #[test]
    fn a_name_is_trimmed_and_cut() {
        let long = PlayerSettings { name: format!("  {}  ", "x".repeat(40)), auto_reload: true, ..Default::default() }.cleaned();
        assert_eq!(long.name, "x".repeat(NAME_LIMIT));
    }

    #[test]
    fn settings_come_from_wherever_the_player_is() {
        let fallback = PlayerSettings::default();
        let local = PlayerSettings { name: "host".into(), auto_reload: false, ..Default::default() };
        let client = ClientSettings(PlayerSettings { name: "guest".into(), auto_reload: true, ..Default::default() });
        assert_eq!(settings_of(true, Some(&client), Some(&local), &fallback).name, "host");
        assert_eq!(settings_of(false, Some(&client), Some(&local), &fallback).name, "guest");
        assert_eq!(*settings_of(false, None, Some(&local), &fallback), fallback);
    }

    /// The file is what a person edits by hand, so a field left out is a
    /// default, not a reason to throw the rest away.
    #[test]
    fn a_settings_file_missing_a_field_keeps_the_rest() {
        let read: PlayerSettings = toml::from_str("name = \"zandy\"\n").unwrap();
        assert_eq!(read, PlayerSettings { name: "zandy".into(), auto_reload: true, ..Default::default() });
    }
}
