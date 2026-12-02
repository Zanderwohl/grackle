//! Postcards this machine prints for itself, shown beside the map's between fights: a tip, picked
//! at random from `liminal.tips` each time the pre-game or the time between rounds starts. Each
//! machine picks its own, in its own language, so nothing is sent.

use ab_glyph::FontVec;
use bevy::prelude::*;
use bevy::tasks::futures::check_ready;
use bevy::tasks::{AsyncComputeTaskPool, Task};

use crate::common::match_phase::MatchPhase;
use crate::common::postcard_print::{self, TextCard};
use crate::game::decal::with_mips;
use crate::{get, get_random};

/// This machine's own cards.
#[derive(Resource, Default)]
pub struct LiminalPostcards {
    tip: Option<Handle<Image>>,
}

impl LiminalPostcards {
    pub fn tip(&self) -> Option<&Handle<Image>> {
        self.tip.as_ref()
    }

    #[cfg(test)]
    pub fn set_tip_for_test(&mut self, tip: Handle<Image>) {
        self.tip = Some(tip);
    }
}

/// The text cards' face, read once; `None` when no pack has it, and then no tip is printed.
#[derive(Resource, Default)]
struct TextFont(Option<Vec<u8>>);

#[derive(Resource, Default)]
struct PrintingTip(Option<Task<Option<Image>>>);

pub struct LiminalPostcardsPlugin;

impl Plugin for LiminalPostcardsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LiminalPostcards>()
            .init_resource::<TextFont>()
            .init_resource::<PrintingTip>()
            .add_systems(Startup, load_the_font)
            .add_systems(OnEnter(MatchPhase::PreGame), pick_a_tip)
            .add_systems(OnEnter(MatchPhase::BetweenRounds), pick_a_tip)
            .add_systems(Update, take_the_printed_tip);
    }
}

fn load_the_font(assets: Res<crate::common::assets::Assets>, mut font: ResMut<TextFont>) {
    font.0 = assets.read_from_packs(postcard_print::TEXT_FONT);
    if font.0.is_none() {
        warn!("{} is in no pack; no tips will be printed", postcard_print::TEXT_FONT);
    }
}

/// The tip card for `seed`, which picks from `liminal.tips` as `get_random!` does.
pub fn tip_card(seed: u8) -> TextCard {
    TextCard { heading: Some(get!("liminal.tip_heading")), body: get_random!("liminal.tips", seed) }
}

fn print(font: &[u8], card: &TextCard) -> Option<Image> {
    let font = match FontVec::try_from_vec(font.to_vec()) {
        Ok(font) => font,
        Err(e) => {
            warn!("{} will not read: {e}", postcard_print::TEXT_FONT);
            return None;
        }
    };
    let printed = postcard_print::text_postcard(&font, card);
    Some(with_mips(postcard_print::WIDTH, postcard_print::HEIGHT, printed.into_raw()))
}

/// A tip still printing from the last pick is dropped.
fn pick_a_tip(font: Res<TextFont>, mut printing: ResMut<PrintingTip>) {
    let Some(font) = font.0.clone() else { return };
    let card = tip_card(rand::random::<u8>());
    printing.0 = Some(AsyncComputeTaskPool::get().spawn(async move { print(&font, &card) }));
}

fn take_the_printed_tip(mut printing: ResMut<PrintingTip>, mut cards: ResMut<LiminalPostcards>, mut images: ResMut<Assets<Image>>) {
    let Some(task) = printing.0.as_mut() else { return };
    let Some(printed) = check_ready(task) else { return };
    printing.0 = None;
    if let Some(old) = cards.tip.take() {
        images.remove(&old);
    }
    cards.tip = printed.map(|image| images.add(image));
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
                let (_, size) = postcard_print::text_layer(&font, &card.body, width, height, (52.0, 18.0), [0, 0, 0]);
                assert!(size >= 32.0, "\"{}\" fits only at {size} px", card.body);
            }
        }
        assert!(seen.len() > 1, "only one tip was ever picked");
    }
}
