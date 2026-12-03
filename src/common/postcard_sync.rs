//! The map's chosen postcards, printed on the authority whenever [`CapturedPostcards`] or
//! [`MapMetadata::postcards`] changes. Their PNGs ([`PostcardFiles`]) reach clients as manifest
//! entries through [`resource::sync`](crate::common::resource::sync), as the lightmap does, so a
//! client prints nothing and fetches them with everything else it needs. [`PrintedPostcards`] is
//! replaced only once every card of a set is ready, so a set never arrives a card at a time.

use bevy::prelude::*;
use bevy::tasks::futures::check_ready;
use bevy::tasks::{AsyncComputeTaskPool, Task};

use crate::common::net::NetRole;
use crate::common::postcard_print;
use crate::common::resource::sync::{DownloadsRoot, Fetch};
use crate::common::resource::{ContentHash, LogicalPath, Manifest, ResourceKind};
use crate::editor::map_metadata::MapMetadata;
use crate::game::decal::with_mips;
use crate::tool::postcard_bake::CapturedPostcards;

/// A received card larger than this is refused.
pub const MOST_BYTES: usize = 4 * 1024 * 1024;

/// The PNG of each card the authority printed, in the map's order, for the manifest.
#[derive(Resource, Default)]
pub struct PostcardFiles {
    pub pngs: Vec<Vec<u8>>,
    /// Bumped whenever `pngs` is replaced, so a reader compares a number, not megabytes.
    pub generation: u64,
}

/// Where a card in slot `slot` is listed in a manifest.
pub fn manifest_path(slot: usize, hash: ContentHash) -> Option<LogicalPath> {
    LogicalPath::new(&format!("{}/{slot}_{}.png", ResourceKind::Postcard.folder(), hash.short())).ok()
}

/// The manifest's cards by slot, ignoring a name that has none.
fn listed(manifest: &Manifest) -> Vec<ContentHash> {
    let mut cards: Vec<(usize, ContentHash)> = manifest
        .entries
        .iter()
        .filter(|entry| entry.key.kind() == ResourceKind::Postcard)
        .filter_map(|entry| {
            let name = entry.key.path.as_str().rsplit('/').next()?;
            let slot = name.split_once('_')?.0.parse().ok()?;
            Some((slot, entry.key.hash))
        })
        .collect();
    cards.sort_by_key(|(slot, _)| *slot);
    cards.into_iter().map(|(_, hash)| hash).collect()
}

/// The cards on show, in the map's order.
#[derive(Resource, Default)]
pub struct PrintedPostcards {
    cards: Vec<Handle<Image>>,
}

impl PrintedPostcards {
    pub fn cards(&self) -> &[Handle<Image>] {
        &self.cards
    }

    fn replace(&mut self, cards: Vec<Image>, images: &mut Assets<Image>) {
        for handle in self.cards.drain(..) {
            images.remove(&handle);
        }
        self.cards = cards.into_iter().map(|card| images.add(card)).collect();
    }
}

/// Tasks on the compute pool, one per card, taken only once all are done.
struct Batch<T> {
    tasks: Vec<Task<T>>,
    done: Vec<Option<T>>,
}

impl<T: Send + 'static> Batch<T> {
    fn new(tasks: Vec<Task<T>>) -> Self {
        let done = tasks.iter().map(|_| None).collect();
        Batch { tasks, done }
    }

    fn poll(&mut self) -> Option<Vec<T>> {
        for (task, done) in self.tasks.iter_mut().zip(&mut self.done) {
            if done.is_none() {
                *done = check_ready(task);
            }
        }
        self.done.iter().all(Option::is_some).then(|| self.done.drain(..).flatten().collect())
    }
}

#[derive(Resource, Default)]
struct Press {
    /// The kept set's generation and the choice last printed from, on the authority.
    printed_from: Option<(u64, Vec<String>)>,
    printing: Option<Batch<(Vec<u8>, Image)>>,
    /// The server's cards, on a client; a card that will not read or decode is `None`.
    decoding: Option<Batch<Option<Image>>>,
    /// The cards a client last took from a mounted manifest, by hash in slot order.
    received: Option<Vec<ContentHash>>,
}

pub struct PostcardSyncPlugin;

impl Plugin for PostcardSyncPlugin {
    fn build(&self, app: &mut App) {
        crate::common::net::ensure_sets(app);
        app.init_resource::<Press>()
            .init_resource::<PrintedPostcards>()
            .init_resource::<PostcardFiles>()
            .init_resource::<DownloadsRoot>()
            .init_resource::<Fetch>()
            .add_systems(
                Update,
                (
                    forget_the_postcards.run_if(resource_changed::<NetRole>),
                    print_the_postcards.in_set(crate::common::net::NetSystems::Authority),
                    read_the_servers_postcards.in_set(crate::common::net::NetSystems::Client),
                    take_the_finished_cards,
                )
                    .chain(),
            );
    }
}

/// Each chosen postcard `captured` holds a picture of, once, in the map's order.
fn chosen_pictures(metadata: &MapMetadata, captured: &CapturedPostcards) -> Vec<(String, image::RgbaImage)> {
    let mut pictures: Vec<(String, image::RgbaImage)> = Vec::new();
    for choice in metadata.postcards.iter().flatten() {
        let stem = choice.key();
        if pictures.iter().any(|(taken, _)| *taken == stem) {
            continue;
        }
        let Some(picture) = captured.picture(&stem) else { continue };
        pictures.push((stem, picture.clone()));
    }
    pictures
}

fn print_one(stem: String, picture: image::RgbaImage) -> (Vec<u8>, Image) {
    let card = postcard_print::postcard(&picture);
    let mut png = Vec::new();
    if let Err(e) = card.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png) {
        error!("postcard {stem} will not encode: {e}");
    }
    (png, with_mips(postcard_print::WIDTH, postcard_print::HEIGHT, card.into_raw()))
}

/// Cards the authority printed stay while it stays the authority, as from solo to hosting.
fn forget_the_postcards(
    role: Res<NetRole>,
    mut press: ResMut<Press>,
    mut files: ResMut<PostcardFiles>,
    mut printed: ResMut<PrintedPostcards>,
    mut images: ResMut<Assets<Image>>,
) {
    if role.is_authority() && press.printed_from.is_some() {
        return;
    }
    *press = Press::default();
    if !files.pngs.is_empty() {
        files.pngs.clear();
        files.generation += 1;
    }
    printed.replace(Vec::new(), &mut images);
}

/// A new set or choice drops whatever was being printed from the old one.
fn print_the_postcards(
    metadata: Option<Res<MapMetadata>>,
    captured: Option<Res<CapturedPostcards>>,
    mut press: ResMut<Press>,
) {
    let (Some(metadata), Some(captured)) = (metadata, captured) else { return };
    let chosen: Vec<String> = metadata.postcards.iter().flatten().map(|choice| choice.key()).collect();
    let printed_from = Some((captured.generation(), chosen));
    if press.printed_from == printed_from {
        return;
    }
    press.printed_from = printed_from;
    let tasks = chosen_pictures(&metadata, &captured)
        .into_iter()
        .map(|(stem, picture)| AsyncComputeTaskPool::get().spawn(async move { print_one(stem, picture) }))
        .collect();
    press.printing = Some(Batch::new(tasks));
}

fn decode(png: &[u8]) -> Option<Image> {
    if png.len() > MOST_BYTES {
        warn!("Refused a postcard of {} bytes from the server", png.len());
        return None;
    }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(postcard_print::WIDTH);
    limits.max_image_height = Some(postcard_print::HEIGHT);
    reader.limits(limits);
    let card = match reader.decode() {
        Ok(card) => card.to_rgba8(),
        Err(e) => {
            warn!("A postcard from the server will not decode: {e}");
            return None;
        }
    };
    if card.dimensions() != (postcard_print::WIDTH, postcard_print::HEIGHT) {
        warn!("Refused a postcard of {}x{} from the server", card.width(), card.height());
        return None;
    }
    Some(with_mips(postcard_print::WIDTH, postcard_print::HEIGHT, card.into_raw()))
}

/// Once the server's files are mounted, the cards its manifest lists, read from the store.
fn read_the_servers_postcards(fetch: Res<Fetch>, root: Res<DownloadsRoot>, mut press: ResMut<Press>, mut mounted: Local<Option<u64>>) {
    if fetch.mounted_generation() == *mounted {
        return;
    }
    *mounted = fetch.mounted_generation();
    let Some(manifest) = fetch.manifest().filter(|_| mounted.is_some()) else { return };
    let cards = listed(manifest);
    if press.received.as_ref() == Some(&cards) {
        return;
    }
    press.received = Some(cards.clone());
    let tasks = cards
        .into_iter()
        .map(|hash| {
            let root = root.clone();
            AsyncComputeTaskPool::get().spawn(async move {
                let bytes = root.store()?.get(hash, "png").inspect_err(|e| warn!("A postcard from the server will not read: {e}")).ok()?;
                decode(&bytes)
            })
        })
        .collect();
    press.decoding = Some(Batch::new(tasks));
}

fn take_the_finished_cards(
    mut press: ResMut<Press>,
    mut files: ResMut<PostcardFiles>,
    mut printed: ResMut<PrintedPostcards>,
    mut images: ResMut<Assets<Image>>,
) {
    if let Some(cards) = press.printing.as_mut().and_then(Batch::poll) {
        press.printing = None;
        let (pngs, cards): (Vec<_>, Vec<_>) = cards.into_iter().unzip();
        if files.pngs != pngs {
            files.pngs = pngs;
            files.generation += 1;
            printed.replace(cards, &mut images);
        }
    }
    if let Some(cards) = press.decoding.as_mut().and_then(Batch::poll) {
        press.decoding = None;
        printed.replace(cards.into_iter().flatten().collect(), &mut images);
        info!("Took {} postcards from the server", printed.cards.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(width, height))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn cards_are_listed_in_slot_order() {
        use crate::common::resource::{ManifestEntry, ResourceKey};
        let card = |slot: usize, bytes: &[u8]| {
            let hash = ContentHash::of(bytes);
            ManifestEntry { key: ResourceKey { path: manifest_path(slot, hash).unwrap(), hash }, size: bytes.len() as u64, pack: "cache".into(), authors: vec![] }
        };
        let entries: Vec<ManifestEntry> = (0..12).rev().map(|slot| card(slot, format!("card {slot}").as_bytes())).collect();
        let manifest = Manifest::checked(entries).unwrap();
        let expected: Vec<ContentHash> = (0..12).map(|slot| ContentHash::of(format!("card {slot}").as_bytes())).collect();
        assert_eq!(listed(&manifest), expected);
    }

    #[test]
    fn only_a_card_of_a_card_s_size_is_taken() {
        assert!(decode(&png(postcard_print::WIDTH, postcard_print::HEIGHT)).is_some());
        assert!(decode(&png(30, 20)).is_none());
        assert!(decode(b"not a png").is_none());
    }

    #[test]
    fn a_printed_card_reads_back_as_a_card() {
        let picture = image::RgbaImage::from_pixel(postcard_print::PICTURE_WIDTH, postcard_print::PICTURE_HEIGHT, image::Rgba([40, 90, 160, 255]));
        let (png, _) = print_one("top".into(), picture);
        assert!(decode(&png).is_some());
    }

    #[test]
    fn only_chosen_postcards_with_pictures_are_printed_in_the_maps_order() {
        use crate::editor::editable::FeatureId;
        use crate::editor::map_metadata::{BuiltInPostcard, PostcardChoice};
        let mut captured = CapturedPostcards::default();
        captured.keep_for_test("top", image::RgbaImage::new(30, 20));
        captured.keep_for_test("camera_4", image::RgbaImage::new(30, 20));
        let mut metadata = MapMetadata::default();
        metadata.postcards = [
            Some(PostcardChoice::SpectatorCamera { feature: FeatureId::from_raw(4), copy: None }),
            Some(PostcardChoice::SpectatorCamera { feature: FeatureId::from_raw(9), copy: None }),
            Some(PostcardChoice::BuiltIn(BuiltInPostcard::Top)),
        ];
        let chosen = chosen_pictures(&metadata, &captured);
        let stems: Vec<&str> = chosen.iter().map(|(stem, _)| stem.as_str()).collect();
        assert_eq!(stems, ["camera_4", "top"]);
    }
}
