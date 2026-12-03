//! Postcards this machine prints for itself: a tip from `liminal.tips`, picked at random each time
//! it comes to be wanted up and as the pre-game or the time between rounds starts, and this
//! player's totals on the map from `stats.toml` ([`career`](crate::game::career)), typed, read
//! again at the same moments. Each machine prints its own, in its own language, so nothing is
//! sent. A language change prints both again.

use ab_glyph::FontVec;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::tasks::futures::check_ready;
use bevy::tasks::{AsyncComputeTaskPool, IoTaskPool, Task};

use crate::common::app_mode::AppMode;
use crate::common::match_phase::{phase_of, MatchPhase};
use crate::common::map_sync::ServerMapFile;
use crate::common::player_settings::{PlayerSettings, Profile};
use crate::common::postcard_print::{self, TextCard, TypedCard};
use crate::editor::map_metadata::MapMetadata;
use crate::editor::panels::CurrentFilePath;
use crate::game::career::{StatsPath, Totals};
use crate::game::decal::with_mips;
use crate::game::pause_menu::MouseHeld;
use crate::game::postcards;
use crate::{get, get_random};

/// This machine's own cards.
#[derive(Resource, Default)]
pub struct LiminalPostcards {
    tip: Option<Handle<Image>>,
    stats: Option<Handle<Image>>,
    printing: bool,
}

impl LiminalPostcards {
    pub fn tip(&self) -> Option<&Handle<Image>> {
        self.tip.as_ref()
    }

    /// `None` while the player has never played the map.
    pub fn stats(&self) -> Option<&Handle<Image>> {
        self.stats.as_ref()
    }

    /// A card is being printed, so what is shown is about to change.
    pub fn printing(&self) -> bool {
        self.printing
    }

    #[cfg(test)]
    pub fn set_tip_for_test(&mut self, tip: Handle<Image>) {
        self.tip = Some(tip);
    }

    #[cfg(test)]
    pub fn set_stats_for_test(&mut self, stats: Handle<Image>) {
        self.stats = Some(stats);
    }
}

/// Read once. A face no pack has is `None`, and its cards are not printed.
#[derive(Resource, Default)]
struct CardFonts {
    text: Option<Vec<u8>>,
    typewriter: Option<Vec<u8>>,
}

#[derive(Resource, Default)]
struct PrintingTip {
    task: Option<Task<Option<Image>>>,
    stats: Option<Task<Option<Image>>>,
    /// The tip picked last, and the language generation it was printed in.
    seed: Option<u8>,
    language: u64,
    /// Whether the tip was wanted last frame; set false to pick a new one.
    wanted: bool,
}

pub struct LiminalPostcardsPlugin;

impl Plugin for LiminalPostcardsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LiminalPostcards>()
            .init_resource::<CardFonts>()
            .init_resource::<PrintingTip>()
            .add_systems(Startup, load_the_font)
            .add_systems(OnEnter(MatchPhase::PreGame), pick_again)
            .add_systems(OnEnter(MatchPhase::BetweenRounds), pick_again)
            .add_systems(OnExit(AppMode::Play), pick_again)
            .add_systems(
                Update,
                (pick_when_wanted.run_if(in_state(AppMode::Play)), print_again_in_a_new_language, take_the_printed_tip).chain(),
            );
    }
}

fn load_the_font(assets: Res<crate::common::assets::Assets>, mut fonts: ResMut<CardFonts>) {
    fonts.text = assets.read_from_packs(postcard_print::TEXT_FONT);
    if fonts.text.is_none() {
        warn!("{} is in no pack; no tips will be printed", postcard_print::TEXT_FONT);
    }
    fonts.typewriter = assets.read_from_packs(postcard_print::TYPEWRITER_FONT);
    if fonts.typewriter.is_none() {
        warn!("{} is in no pack; no stats will be printed", postcard_print::TYPEWRITER_FONT);
    }
}

pub fn tip_card(seed: u8) -> TextCard {
    TextCard { heading: Some(get!("liminal.tip_heading")), body: get_random!("liminal.tips", seed) }
}

/// `HH:MM:SS`; hours are not capped at 99.
pub fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

pub fn stats_card(player: &str, map: &str, totals: &Totals) -> TypedCard {
    let row = |key: &str, value: String| (get!(key), value);
    TypedCard {
        heading: get!("liminal.stats.heading", "player", player, "map", map),
        rows: vec![
            row("liminal.stats.time", clock(totals.seconds_played)),
            row("liminal.stats.frags", totals.frags.to_string()),
            row("liminal.stats.deaths", totals.deaths.to_string()),
            row("liminal.stats.assists", totals.assists.to_string()),
            row("liminal.stats.healing", totals.healing.to_string()),
        ],
    }
}

#[derive(SystemParam)]
struct WhoAndWhere<'w> {
    settings: Option<Res<'w, PlayerSettings>>,
    profile: Option<Res<'w, Profile>>,
    metadata: Option<Res<'w, MapMetadata>>,
    server_file: Option<Res<'w, ServerMapFile>>,
    file: Option<Res<'w, CurrentFilePath>>,
    path: Option<Res<'w, StatsPath>>,
}

/// The map is named as `career` files it.
struct StatsRequest {
    path: std::path::PathBuf,
    profile: String,
    map: String,
    player: String,
}

impl WhoAndWhere<'_> {
    /// `None` where nothing keeps stats.
    fn request(&self) -> Option<StatsRequest> {
        let path = self.path.as_ref()?.0.clone();
        let map = crate::game::match_banner::map_name(self.metadata.as_deref(), self.server_file.as_deref(), self.file.as_deref());
        let map = if map.is_empty() { "untitled".to_owned() } else { map };
        let player = self.settings.as_ref().map(|settings| settings.name.trim().to_owned()).unwrap_or_default();
        let player = if player.is_empty() { get!("liminal.stats.nameless") } else { player };
        let profile = self.profile.as_ref().and_then(|profile| profile.0).unwrap_or(0).to_string();
        Some(StatsRequest { path, profile, map, player })
    }
}

fn font_from(bytes: &[u8], name: &str) -> Option<FontVec> {
    FontVec::try_from_vec(bytes.to_vec()).map_err(|e| warn!("{name} will not read: {e}")).ok()
}

fn print(font: &[u8], card: &TextCard) -> Option<Image> {
    let font = font_from(font, postcard_print::TEXT_FONT)?;
    let printed = postcard_print::text_postcard(&font, card);
    Some(with_mips(postcard_print::WIDTH, postcard_print::HEIGHT, printed.into_raw()))
}

#[cfg(not(target_arch = "wasm32"))]
fn read_totals(request: &StatsRequest) -> Option<Totals> {
    let text = match std::fs::read_to_string(&request.path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            warn!("Could not read {} for the stats postcard: {e}", request.path.display());
            return None;
        }
    };
    crate::game::career::map_totals(&text, &request.profile, &request.map)
        .map_err(|e| warn!("{} will not read, so no stats postcard: {e}", request.path.display()))
        .ok()
        .flatten()
}

#[cfg(target_arch = "wasm32")]
fn read_totals(_request: &StatsRequest) -> Option<Totals> {
    None
}

/// `None` when the player has never played the map.
fn print_stats(font: &[u8], request: &StatsRequest) -> Option<Image> {
    let totals = read_totals(request)?;
    let font = font_from(font, postcard_print::TYPEWRITER_FONT)?;
    let printed = postcard_print::typed_postcard(&font, &stats_card(&request.player, &request.map, &totals));
    Some(with_mips(postcard_print::WIDTH, postcard_print::HEIGHT, printed.into_raw()))
}

/// Cards still printing are dropped.
fn start_printing(seed: u8, fonts: &CardFonts, who: &WhoAndWhere, printing: &mut PrintingTip, cards: &mut LiminalPostcards) {
    printing.seed = Some(seed);
    printing.language = crate::common::lang::generation();
    printing.task = fonts.text.clone().map(|font| {
        let card = tip_card(seed);
        AsyncComputeTaskPool::get().spawn(async move { print(&font, &card) })
    });
    printing.stats = fonts.typewriter.clone().zip(who.request()).map(|(font, request)| IoTaskPool::get().spawn(async move { print_stats(&font, &request) }));
    cards.printing = printing.task.is_some() || printing.stats.is_some();
}

fn pick_again(mut printing: ResMut<PrintingTip>) {
    printing.wanted = false;
}

fn pick_when_wanted(
    phase: Option<Res<State<MatchPhase>>>,
    held: Res<MouseHeld>,
    fonts: Res<CardFonts>,
    who: WhoAndWhere,
    mut printing: ResMut<PrintingTip>,
    mut cards: ResMut<LiminalPostcards>,
) {
    let wanted = postcards::wanted(phase_of(&phase), &held).tip;
    if wanted && !printing.wanted {
        start_printing(rand::random::<u8>(), &fonts, &who, &mut printing, &mut cards);
    }
    printing.wanted = wanted;
}

fn print_again_in_a_new_language(fonts: Res<CardFonts>, who: WhoAndWhere, mut printing: ResMut<PrintingTip>, mut cards: ResMut<LiminalPostcards>) {
    if let Some(seed) = printing.seed.filter(|_| printing.language != crate::common::lang::generation()) {
        start_printing(seed, &fonts, &who, &mut printing, &mut cards);
    }
}

/// An old card's handle is dropped rather than its image removed, so a card still showing it
/// keeps it until that card is gone. Both are taken together, so the cards are laid out once.
fn take_the_printed_tip(mut printing: ResMut<PrintingTip>, mut cards: ResMut<LiminalPostcards>, mut images: ResMut<Assets<Image>>) {
    if !cards.printing {
        return;
    }
    let done = |task: &Option<Task<Option<Image>>>| task.as_ref().is_none_or(Task::is_finished);
    if !done(&printing.task) || !done(&printing.stats) {
        return;
    }
    let mut take = |task: Option<Task<Option<Image>>>| task.and_then(|mut task| check_ready(&mut task)).flatten().map(|image| images.add(image));
    let tip = printing.task.take();
    let stats = printing.stats.take();
    cards.tip = take(tip);
    cards.stats = take(stats);
    cards.printing = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tip_fits_its_card_at_a_readable_size() {
        let bytes = crate::common::assets::Assets::default().read_from_packs(postcard_print::TEXT_FONT).unwrap();
        let font = FontVec::try_from_vec(bytes).unwrap();
        let (width, height) = postcard_print::BODY.size();
        let mut seen = std::collections::BTreeSet::new();
        for seed in 0..=u8::MAX {
            let card = tip_card(seed);
            assert!(!card.body.starts_with('<'), "liminal.tips is missing: {}", card.body);
            if seen.insert(card.body.clone()) {
                let (_, size) = postcard_print::text_layer(&font, &card.body, width, height, postcard_print::BODY_PX, [0, 0, 0]);
                assert!(size >= 32.0, "\"{}\" fits only at {size} px", card.body);
            }
        }
        assert!(seen.len() > 1, "only one tip was ever picked");
    }
}
