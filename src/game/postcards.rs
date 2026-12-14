//! The map's [`PrintedPostcards`] on the HUD in the pre-game, between rounds and while the team
//! picker, the class picker or the pause menu is up, and this machine's [`LiminalPostcards`] then
//! and while Settings is up; flown out off the bottom otherwise. They are laid out tilted in the
//! space left by every visible node marked [`KeptClear`] ([`lay_out`]).

use bevy::prelude::*;

use crate::common::app_mode::AppMode;
use crate::common::match_phase::{phase_of, MatchPhase};
use crate::common::postcard_sync::PrintedPostcards;
use crate::game::hud::WINDOW_MARGIN;
use crate::game::liminal_postcards::LiminalPostcards;
use crate::game::pause_menu::MouseHeld;

/// A UI node postcards are laid out around.
#[derive(Component, Default)]
pub struct KeptClear;

/// Under the team and class pickers and the pause menu, over the HUD.
const LAYER: i32 = 9;

/// Logical pixels between a card and anything it is kept clear of.
const GAP: f32 = 12.0;
/// Share of the narrower card's width two cards may overlap by: under a text card's top margin,
/// a twelfth of its width, so no card covers another's picture or words.
const OVERLAP: f32 = 0.05;
/// Shares of the window's height a card's height stays between.
const TALLEST: f32 = 0.34;
const SHORTEST: f32 = 0.12;
/// Candidate centers per window height; the same count at any resolution.
const STEPS: f32 = 48.0;
/// Halvings of the range of widths tried.
const SIZE_SEARCH: u32 = 10;

/// Real seconds the window must keep one size before the cards are laid out for it.
const SETTLE_SECONDS: f32 = 0.3;
const FLY_IN_SECONDS: f32 = 0.8;
const MOVE_SECONDS: f32 = 0.5;
const FLY_OUT_SECONDS: f32 = 0.5;
/// How much later each card sets off than the one before.
const STAGGER: f32 = 0.25;
/// The stagger while the cards come or go because the pause menu opened or closed, and whenever
/// every card leaves: the round going live or a first body, which should feel sudden.
const QUICK_STAGGER: f32 = 0.1;
/// The most seconds between the first card setting off and the last.
const MOST_SPREAD: f32 = 0.5;
/// Seconds after the pause menu opens or closes in which the cards still move at its stagger,
/// since a tip prints and the menu's panel is laid out a few frames after the press.
const PAUSE_WINDOW: f32 = 0.5;
/// The most seconds the cards' clock moves in one frame, so a hitch slows a flight rather than
/// skipping it.
const MOST_STEP: f32 = 1.0 / 20.0;

/// `anchor` is where a card would like to be, as shares of the window.
struct Zone {
    anchor: Vec2,
    /// Which way its cards tilt, and how much of [`tilt`]: 1 clockwise, -1 counterclockwise.
    turn: f32,
    /// Shares of the window's width.
    columns: (f32, f32),
    /// Shares of the window's height.
    rows: (f32, f32),
}

const ZONES: [Zone; 6] = [
    Zone { anchor: Vec2::new(0.17, 0.42), turn: 1.0, columns: (0.0, 0.5), rows: (0.0, 1.0) },
    Zone { anchor: Vec2::new(0.83, 0.66), turn: -1.0, columns: (0.5, 1.0), rows: (0.0, 1.0) },
    Zone { anchor: Vec2::new(0.17, 0.80), turn: -1.0, columns: (0.0, 0.5), rows: (0.0, 1.0) },
    // Tilted a little, since it is read. The bottom half comes first because the largest card
    // that fits wins, and round a menu the top often has more room.
    Zone { anchor: Vec2::new(0.5, 0.84), turn: 0.3, columns: (0.3, 0.7), rows: (0.5, 1.0) },
    Zone { anchor: Vec2::new(0.5, 0.84), turn: 0.3, columns: (0.3, 0.7), rows: (0.0, 1.0) },
    // Tilted a little, since it is read.
    Zone { anchor: Vec2::new(0.83, 0.28), turn: 0.5, columns: (0.5, 1.0), rows: (0.0, 1.0) },
];

/// Which zones a card would take, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    /// The left, the right, then the lower left, so one postcard goes top left and two are either
    /// side.
    Map,
    BottomMiddle,
    Stats,
}

impl Spot {
    /// Indices into [`ZONES`].
    fn zones(self) -> &'static [usize] {
        match self {
            Spot::Map => &[0, 1, 2],
            Spot::BottomMiddle => &[3, 4],
            Spot::Stats => &[5, 1],
        }
    }
}

/// Degrees a card tilts at [`TALLEST`] and at [`SHORTEST`], and the most further it leans at the
/// bottom of the window (and the least at the top).
const LEAST_TILT: f32 = 4.0;
const MOST_TILT: f32 = 20.0;
const LEAN: f32 = 8.0;
const STEEPEST: f32 = 30.0;

fn tilt(turn: f32, center: Vec2, width: f32, window: Vec2) -> f32 {
    let height_share = width / 1.5 / window.y;
    let smallness = 1.0 - ((height_share - SHORTEST) / (TALLEST - SHORTEST)).clamp(0.0, 1.0);
    let lowness = (center.y / window.y).clamp(0.0, 1.0) * 2.0 - 1.0;
    let degrees = LEAST_TILT + (MOST_TILT - LEAST_TILT) * smallness + LEAN * lowness;
    (turn * degrees).clamp(-STEEPEST, STEEPEST).to_radians()
}

/// A card laid out, in logical pixels from the window's top left; its height is two thirds of its
/// width. `angle` is radians, positive clockwise on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Card {
    pub center: Vec2,
    pub width: f32,
    pub angle: f32,
}

impl Card {
    fn half(&self) -> Vec2 {
        Vec2::new(self.width / 2.0, self.width / 3.0)
    }

    fn axes(&self) -> [Vec2; 2] {
        let (sin, cos) = self.angle.sin_cos();
        [Vec2::new(cos, sin), Vec2::new(-sin, cos)]
    }

    /// Grown by `grow` on every side.
    fn corners(&self, grow: f32) -> [Vec2; 4] {
        let [x, y] = self.axes();
        let half = self.half() + grow;
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .map(|(sx, sy)| self.center + x * half.x * sx + y * half.y * sy)
    }

    /// Whether the card, grown by `gap` on every side, touches `rect`. Separating axes, so a
    /// tilted card's empty corners are not counted.
    fn touches(&self, rect: Rect, gap: f32) -> bool {
        let corners = self.corners(gap);
        let rect_corners = [rect.min, Vec2::new(rect.max.x, rect.min.y), rect.max, Vec2::new(rect.min.x, rect.max.y)];
        let [x, y] = self.axes();
        [Vec2::X, Vec2::Y, x, y].into_iter().all(|axis| {
            let (a_min, a_max) = extent(&corners, axis);
            let (b_min, b_max) = extent(&rect_corners, axis);
            a_max > b_min && b_max > a_min
        })
    }

    /// Whether the card touches `other`, each grown by half of `gap`.
    fn touches_card(&self, other: &Card, gap: f32) -> bool {
        let (a_corners, b_corners) = (self.corners(gap / 2.0), other.corners(gap / 2.0));
        self.axes().into_iter().chain(other.axes()).all(|axis| {
            let (a_min, a_max) = extent(&a_corners, axis);
            let (b_min, b_max) = extent(&b_corners, axis);
            a_max > b_min && b_max > a_min
        })
    }

    fn inside(&self, bounds: Rect) -> bool {
        self.corners(0.0).iter().all(|corner| bounds.contains(*corner))
    }
}

impl Card {
    fn between(from: &Card, to: &Card, ease: f32) -> Card {
        Card {
            center: from.center.lerp(to.center, ease),
            width: from.width + (to.width - from.width) * ease,
            angle: from.angle + (to.angle - from.angle) * ease,
        }
    }

    /// The same card, straight below the bottom of `window` with room to spare for any tilt.
    fn below(&self, window: Vec2) -> Card {
        Card { center: Vec2::new(self.center.x, window.y + self.width * 0.65), ..*self }
    }
}

/// Seconds between one card setting off and the next, for `count` cards.
fn stagger(base: f32, count: usize) -> f32 {
    match count {
        0 | 1 => base,
        _ => base.min(MOST_SPREAD / (count - 1) as f32),
    }
}

pub fn ease_out_quart(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(4)
}

pub fn ease_in_quart(t: f32) -> f32 {
    t.clamp(0.0, 1.0).powi(4)
}

pub fn ease_in_out_quart(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match t < 0.5 {
        true => 8.0 * t.powi(4),
        false => 1.0 - (2.0 - 2.0 * t).powi(4) / 2.0,
    }
}

#[derive(Clone, Copy, Debug)]
struct Flight {
    from: Card,
    to: Card,
    /// May be in the future, for a card waiting its turn to fly in.
    started: f32,
    seconds: f32,
    ease: fn(f32) -> f32,
}

impl Flight {
    fn landed(&self, now: f32) -> bool {
        now >= self.started + self.seconds
    }

    fn at(&self, now: f32) -> Card {
        Card::between(&self.from, &self.to, (self.ease)((now - self.started) / self.seconds))
    }
}

/// A new window size is always laid out again once settled, so cards a small window had no room
/// for come back.
fn lays_out_again(laid_out_for: Vec2, window: Vec2, settled: bool, fits: bool, waiting: bool, taken_changed: bool) -> bool {
    settled && (laid_out_for != window || !fits || (waiting && taken_changed))
}

fn extent(points: &[Vec2; 4], axis: Vec2) -> (f32, f32) {
    points.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), point| {
        let along = point.dot(axis);
        (lo.min(along), hi.max(along))
    })
}

fn fits<'a>(card: &Card, bounds: Rect, taken: &[Rect], placed: impl IntoIterator<Item = &'a Card>) -> bool {
    card.inside(bounds)
        && !taken.iter().any(|rect| card.touches(*rect, GAP))
        && !placed.into_iter().any(|other| card.touches_card(other, -OVERLAP * card.width.min(other.width)))
}

/// In order of priority, each card takes the first of its zones that no earlier card took and that
/// has room for a card [`SHORTEST`] high. It is as large as fits up to [`TALLEST`], clear of `taken`
/// and the cards before it, and nearest the zone's anchor. A card with no zone is `None`.
pub fn lay_out(window: Vec2, taken: &[Rect], spots: &[Spot]) -> Vec<Option<Card>> {
    let bounds = Rect::from_corners(Vec2::splat(WINDOW_MARGIN), window - WINDOW_MARGIN);
    let mut laid: Vec<Option<Card>> = vec![None; spots.len()];
    if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return laid;
    }
    let mut used = [false; ZONES.len()];
    for (index, spot) in spots.iter().enumerate() {
        let found = spot.zones().iter().filter(|&&zone| !used[zone]).find_map(|&zone| Some((zone, place(&ZONES[zone], window, bounds, taken, &laid)?)));
        if let Some((zone, card)) = found {
            used[zone] = true;
            laid[index] = Some(card);
        }
    }
    laid
}

fn place(zone: &Zone, window: Vec2, bounds: Rect, taken: &[Rect], laid: &[Option<Card>]) -> Option<Card> {
    let step = (window.y / STEPS).max(1.0);
    let placed: Vec<Card> = laid.iter().flatten().copied().collect();
    let low = (zone.columns.0 * window.x).max(bounds.min.x);
    let high = (zone.columns.1 * window.x).min(bounds.max.x);
    let anchor = zone.anchor * window;
    {
        let spot = |width: f32| -> Option<Card> {
            let mut best: Option<(f32, Card)> = None;
            let mut y = (zone.rows.0 * window.y).max(bounds.min.y);
            let bottom = (zone.rows.1 * window.y).min(bounds.max.y);
            while y <= bottom {
                let mut x = low;
                while x <= high {
                    let center = Vec2::new(x, y);
                    let card = Card { center, width, angle: tilt(zone.turn, center, width, window) };
                    let distance = card.center.distance_squared(anchor);
                    if best.is_none_or(|(nearest, _)| distance < nearest) && fits(&card, bounds, taken, &placed) {
                        best = Some((distance, card));
                    }
                    x += step;
                }
                y += step;
            }
            best.map(|(_, card)| card)
        };
        let (mut small, mut large) = (SHORTEST * window.y * 1.5, TALLEST * window.y * 1.5);
        let mut found = spot(small)?;
        if let Some(card) = spot(large) {
            found = card;
        } else {
            for _ in 0..SIZE_SEARCH {
                let middle = (small + large) / 2.0;
                match spot(middle) {
                    Some(card) => {
                        found = card;
                        small = middle;
                    }
                    None => large = middle,
                }
            }
        }
        Some(found)
    }
}

/// A layout is kept while it fits, so it does not jump as a kill feed line comes and goes.
fn still_fits(window: Vec2, cards: &[Option<Card>], taken: &[Rect]) -> bool {
    let bounds = Rect::from_corners(Vec2::splat(WINDOW_MARGIN), window - WINDOW_MARGIN);
    cards
        .iter()
        .enumerate()
        .all(|(index, card)| card.is_none_or(|card| fits(&card, bounds, taken, cards[..index].iter().flatten())))
}

/// `leaving_until` is set once its cards are flying out, to when the last is off the screen.
#[derive(Component, Default)]
struct PostcardRoot {
    leaving_until: Option<f32>,
}

#[derive(Component)]
struct PostcardCard {
    index: usize,
    flight: Flight,
    leaving: bool,
}

/// What the cards were last laid out for.
#[derive(Default)]
struct Layout {
    pictures: Vec<(Handle<Image>, Spot)>,
    window: Vec2,
    /// The cards placed, in picture order; `None` has no room.
    cards: Vec<Option<Card>>,
    taken: Vec<Rect>,
    /// The window's size last frame, and since when it has been that.
    seen_window: Vec2,
    window_since: f32,
    /// Seconds the cards' flights are timed by: real time, but never more than [`MOST_STEP`] a frame.
    clock: f32,
    /// This frame's cards and kept-clear boxes, kept so a frame allocates nothing.
    shown: Vec<(Handle<Image>, Spot)>,
    seen_taken: Vec<Rect>,
    /// Whether the pause menu was up last frame, and the clock when it last opened or closed.
    paused: bool,
    pause_toggled_at: Option<f32>,
}

pub struct PostcardHudPlugin;

impl Plugin for PostcardHudPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MouseHeld>()
            .add_plugins(crate::game::liminal_postcards::LiminalPostcardsPlugin)
            .add_systems(Update, show_the_postcards.run_if(in_state(AppMode::Play)))
            .add_systems(OnExit(AppMode::Play), put_the_postcards_away);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub map: bool,
    pub tip: bool,
}

/// In order of priority: the map's first two, the tip, the rest of the map's, then the stats,
/// which are up when the map's cards are.
fn shown_cards(shown: &mut Vec<(Handle<Image>, Spot)>, map: &[Handle<Image>], liminal: &LiminalPostcards, wanted: Wanted) {
    shown.clear();
    if wanted.map {
        shown.extend(map.iter().map(|card| (card.clone(), Spot::Map)));
    }
    if let Some(tip) = liminal.tip().filter(|_| wanted.tip) {
        shown.insert(shown.len().min(2), (tip.clone(), Spot::BottomMiddle));
    }
    if let Some(stats) = liminal.stats().filter(|_| wanted.map) {
        shown.push((stats.clone(), Spot::Stats));
    }
}

pub(crate) fn wanted(phase: Option<MatchPhase>, held: &MouseHeld) -> Wanted {
    let between_matches = matches!(phase, Some(MatchPhase::PreGame | MatchPhase::BetweenRounds));
    Wanted {
        map: held.team_picker || held.class_picker || held.pause || between_matches,
        tip: held.team_picker || held.class_picker || held.pause || held.settings || between_matches,
    }
}

/// A node's on-screen box in logical pixels, its `UiTransform` included.
fn screen_rect(computed: &ComputedNode, transform: &UiGlobalTransform) -> Option<Rect> {
    let size = computed.size();
    if size.x <= 0.0 || size.y <= 0.0 {
        return None;
    }
    let half = size / 2.0;
    let corners = [Vec2::new(-half.x, -half.y), Vec2::new(half.x, -half.y), half, Vec2::new(-half.x, half.y)]
        .map(|corner| transform.transform_point2(corner) * computed.inverse_scale_factor());
    let min = corners.iter().copied().fold(Vec2::INFINITY, Vec2::min);
    let max = corners.iter().copied().fold(Vec2::NEG_INFINITY, Vec2::max);
    Some(Rect::from_corners(min, max))
}

#[allow(clippy::too_many_arguments)]
fn show_the_postcards(
    mut commands: Commands,
    phase: Option<Res<State<MatchPhase>>>,
    held: Res<MouseHeld>,
    printed: Option<Res<PrintedPostcards>>,
    liminal: Res<LiminalPostcards>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    kept_clear: Query<(&ComputedNode, &UiGlobalTransform, &InheritedVisibility), With<KeptClear>>,
    mut roots: Query<(Entity, &mut PostcardRoot)>,
    mut cards: Query<(&mut PostcardCard, &mut Node, &mut UiTransform, &mut ImageNode)>,
    time: Res<Time<Real>>,
    mut layout: Local<Layout>,
) {
    // While a tip prints, what is up stays up, so a tip landing a moment after the cards does not
    // fly them all out and in again.
    let wanted = wanted(phase_of(&phase), &held);
    let mut shown = std::mem::take(&mut layout.shown);
    match wanted {
        Wanted { map: false, tip: false } => shown.clear(),
        _ if liminal.printing() => shown.clone_from(&layout.pictures),
        _ => shown_cards(&mut shown, printed.as_ref().map_or(&[][..], |printed| printed.cards()), &liminal, wanted),
    }
    let Ok(window) = windows.single() else {
        layout.shown = shown;
        return;
    };
    let window = window.size();

    let real = time.elapsed_secs();
    if layout.seen_window != window {
        layout.seen_window = window;
        layout.window_since = real;
    }
    let settled = real - layout.window_since >= SETTLE_SECONDS;
    layout.clock += time.delta_secs().min(MOST_STEP);
    let now = layout.clock;
    if layout.paused != held.pause {
        layout.paused = held.pause;
        layout.pause_toggled_at = Some(now);
    }
    if layout.pause_toggled_at.is_some_and(|at| now - at > PAUSE_WINDOW) && !liminal.printing() {
        layout.pause_toggled_at = None;
    }
    let base = if layout.pause_toggled_at.is_some() { QUICK_STAGGER } else { STAGGER };

    // No card is up or leaving, so there is nothing to lay out.
    if shown.is_empty() && layout.pictures.is_empty() && roots.is_empty() {
        layout.shown = shown;
        return;
    }
    let mut taken = std::mem::take(&mut layout.seen_taken);
    taken.clear();
    taken.extend(
        kept_clear
            .iter()
            .filter(|(_, _, visible)| visible.get())
            .filter_map(|(computed, transform, _)| screen_rect(computed, transform)),
    );

    for (entity, root) in &roots {
        if root.leaving_until.is_some_and(|until| now >= until) {
            commands.entity(entity).despawn();
        }
    }
    let staying = roots.iter().filter(|(_, root)| root.leaving_until.is_none()).count();
    if staying > 0 && layout.pictures != shown && only_pictures_changed(&layout.pictures, &shown) {
        for (card, _, _, mut image) in cards.iter_mut().filter(|(card, ..)| !card.leaving) {
            if let Some((picture, _)) = shown.get(card.index) {
                image.image = picture.clone();
            }
        }
        layout.pictures.clone_from(&shown);
    }
    if layout.pictures != shown || (staying == 0) == !shown.is_empty() {
        let out_base = if shown.is_empty() { QUICK_STAGGER } else { base };
        for (_, mut root) in &mut roots {
            if root.leaving_until.is_none() {
                let count = layout.pictures.len();
                let last = count.saturating_sub(1) as f32;
                root.leaving_until = Some(now + last * stagger(out_base, count) + FLY_OUT_SECONDS);
            }
        }
        let out = stagger(out_base, layout.pictures.len());
        for (mut card, ..) in &mut cards {
            if !card.leaving {
                card.leaving = true;
                let from = card.flight.at(now);
                let started = now + card.index as f32 * out;
                card.flight = Flight { from, to: from.below(window), started, seconds: FLY_OUT_SECONDS, ease: ease_in_quart };
            }
        }
        layout.pictures.clone_from(&shown);
        layout.window = window;
        layout.cards = lay_out(window, &taken, &spots(&shown));
        layout.taken.clone_from(&taken);
        if !shown.is_empty() {
            fly_in(&mut commands, &layout, &shown, window, now, stagger(base, shown.len()));
        }
    } else if !shown.is_empty()
        && lays_out_again(
            layout.window,
            window,
            settled,
            layout.window != window || still_fits(window, &layout.cards, &taken),
            layout.cards.iter().any(Option::is_none),
            layout.taken != taken,
        )
    {
        layout.window = window;
        layout.cards = lay_out(window, &taken, &spots(&shown));
        layout.taken.clone_from(&taken);
        let moving = stagger(base, layout.cards.len());
        for (mut card, ..) in cards.iter_mut().filter(|(card, ..)| !card.leaving) {
            let from = card.flight.at(now);
            let to = layout.cards.get(card.index).copied().flatten().unwrap_or_else(|| from.below(window));
            // Only a card at rest waits its turn; one already moving turns toward its new place.
            let started = match card.flight.landed(now) {
                true => now + card.index as f32 * moving,
                false => card.flight.started.max(now),
            };
            card.flight = Flight { from, to, started, seconds: MOVE_SECONDS, ease: ease_in_out_quart };
        }
    }

    for (card, mut node, mut transform, _) in &mut cards {
        let at = card.flight.at(now);
        let placed = card_node(&at);
        if node.left != placed.left || node.top != placed.top || node.width != placed.width {
            *node = placed;
        }
        let rotation = Rot2::radians(at.angle);
        if transform.rotation != rotation {
            transform.rotation = rotation;
        }
    }
    layout.shown = shown;
    layout.seen_taken = taken;
}

/// The same cards in the same spots, some showing a new picture, as a tip printed again.
fn only_pictures_changed(before: &[(Handle<Image>, Spot)], after: &[(Handle<Image>, Spot)]) -> bool {
    before.len() == after.len() && before.iter().zip(after).all(|((_, a), (_, b))| a == b)
}

fn spots(shown: &[(Handle<Image>, Spot)]) -> Vec<Spot> {
    shown.iter().map(|(_, spot)| *spot).collect()
}

fn card_node(card: &Card) -> Node {
    let size = card.half() * 2.0;
    let corner = card.center - size / 2.0;
    Node {
        position_type: PositionType::Absolute,
        left: Val::Px(corner.x),
        top: Val::Px(corner.y),
        width: Val::Px(size.x),
        height: Val::Px(size.y),
        ..default()
    }
}

/// A card with no place waits below the screen.
fn fly_in(commands: &mut Commands, layout: &Layout, shown: &[(Handle<Image>, Spot)], window: Vec2, now: f32, stagger: f32) {
    let waiting_place = Card { center: Vec2::new(window.x / 2.0, window.y), width: SHORTEST * window.y * 1.5, angle: 0.0 };
    commands
        .spawn((
            PostcardRoot::default(),
            GlobalZIndex(LAYER),
            Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
            Pickable::IGNORE,
            Name::new("Postcards"),
        ))
        .with_children(|root| {
            for (index, (image, _)) in shown.iter().enumerate() {
                let to = layout.cards.get(index).copied().flatten().unwrap_or_else(|| waiting_place.below(window));
                let flight = Flight {
                    from: to.below(window),
                    to,
                    started: now + index as f32 * stagger,
                    seconds: FLY_IN_SECONDS,
                    ease: ease_out_quart,
                };
                root.spawn((
                    PostcardCard { index, flight, leaving: false },
                    card_node(&flight.from),
                    UiTransform { rotation: Rot2::radians(flight.from.angle), ..default() },
                    ImageNode::new(image.clone()),
                    Pickable::IGNORE,
                ));
            }
        });
}

fn put_the_postcards_away(mut commands: Commands, roots: Query<Entity, With<PostcardRoot>>) {
    for root in &roots {
        commands.entity(root).despawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown_cards(map: &[Handle<Image>], liminal: &LiminalPostcards, wanted: Wanted) -> Vec<(Handle<Image>, Spot)> {
        let mut shown = Vec::new();
        super::shown_cards(&mut shown, map, liminal, wanted);
        shown
    }

    const WINDOW: Vec2 = Vec2::new(1280.0, 720.0);

    /// The team picker in the middle and the standings in the top left, as in a pre-game.
    fn pre_game() -> Vec<Rect> {
        vec![
            Rect::from_corners(Vec2::new(430.0, 230.0), Vec2::new(850.0, 490.0)),
            Rect::from_corners(Vec2::new(20.0, 20.0), Vec2::new(350.0, 210.0)),
            Rect::from_corners(Vec2::new(370.0, 20.0), Vec2::new(1090.0, 270.0)),
        ]
    }

    #[test]
    fn three_cards_fit_round_a_picker_without_touching_anything() {
        let taken = pre_game();
        let cards = lay_out(WINDOW, &taken, &[Spot::Map; 3]);
        assert!(cards.iter().all(Option::is_some));
        assert!(still_fits(WINDOW, &cards, &taken));
        for card in cards.iter().flatten() {
            assert!(card.width / 1.5 >= SHORTEST * WINDOW.y, "a card was laid out smaller than the shortest");
            assert!(card.angle.abs() <= 30f32.to_radians());
        }
    }

    #[test]
    fn the_stats_go_on_the_right_after_every_other_card() {
        let spots = [Spot::Map, Spot::Map, Spot::BottomMiddle, Spot::Map, Spot::Stats];
        let taken = pre_game();
        let cards = lay_out(WINDOW, &taken, &spots);
        let stats = cards[4].expect("the stats found no room");
        assert!(stats.center.x > WINDOW.x / 2.0, "the stats are not on the right: {stats:?}");
        assert!(still_fits(WINDOW, &cards, &taken));
    }

    #[test]
    fn two_cards_go_either_side() {
        let cards: Vec<Card> = lay_out(WINDOW, &pre_game(), &[Spot::Map; 2]).into_iter().flatten().collect();
        assert!(cards[0].center.x < WINDOW.x / 2.0);
        assert!(cards[1].center.x > WINDOW.x / 2.0);
    }

    #[test]
    fn the_tip_goes_bottom_middle_clear_of_every_card_but_their_margins() {
        let spots = [Spot::Map, Spot::Map, Spot::BottomMiddle, Spot::Map];
        let taken = pre_game();
        let cards = lay_out(WINDOW, &taken, &spots);
        let tip = cards[2].expect("the tip found no room");
        assert!((tip.center.x - WINDOW.x / 2.0).abs() < WINDOW.x * 0.2, "the tip is not in the middle: {tip:?}");
        assert!(tip.center.y > WINDOW.y / 2.0, "the tip is not in the bottom half: {tip:?}");
        assert!(tip.angle.abs() < 10f32.to_radians());
        assert!(still_fits(WINDOW, &cards, &taken));
        for other in cards.iter().flatten().filter(|card| **card != tip) {
            // Each card's margin is an eighth of its width across and a twelfth down.
            let margin = tip.width.min(other.width) / 12.0;
            assert!(!tip.touches_card(other, -2.0 * margin), "a card covers the tip's words");
        }
    }

    #[test]
    fn the_tip_comes_after_the_maps_first_two_cards() {
        let map = [Handle::<Image>::default(), Handle::default(), Handle::default()];
        let mut liminal = LiminalPostcards::default();
        let both = Wanted { map: true, tip: true };
        assert!(shown_cards(&map, &liminal, both).iter().all(|(_, spot)| *spot == Spot::Map));
        liminal.set_tip_for_test(Handle::default());
        assert_eq!(spots(&shown_cards(&map, &liminal, both)), [Spot::Map, Spot::Map, Spot::BottomMiddle, Spot::Map]);
        assert_eq!(spots(&shown_cards(&map[..1], &liminal, both)), [Spot::Map, Spot::BottomMiddle]);
        assert_eq!(spots(&shown_cards(&[], &liminal, both)), [Spot::BottomMiddle]);
        assert_eq!(spots(&shown_cards(&map, &liminal, Wanted { map: false, tip: true })), [Spot::BottomMiddle]);
        liminal.set_stats_for_test(Handle::default());
        assert_eq!(spots(&shown_cards(&map, &liminal, both)), [Spot::Map, Spot::Map, Spot::BottomMiddle, Spot::Map, Spot::Stats]);
        assert_eq!(spots(&shown_cards(&map, &liminal, Wanted { map: false, tip: true })), [Spot::BottomMiddle]);
    }

    #[test]
    fn the_tip_shows_over_every_menu_and_the_maps_cards_over_all_but_settings() {
        let held = |f: fn(&mut MouseHeld)| {
            let mut held = MouseHeld::default();
            f(&mut held);
            held
        };
        let live = Some(MatchPhase::Live);
        assert_eq!(wanted(live, &held(|h| h.settings = true)), Wanted { map: false, tip: true });
        for menu in [held(|h| h.pause = true), held(|h| h.class_picker = true), held(|h| h.team_picker = true)] {
            assert_eq!(wanted(live, &menu), Wanted { map: true, tip: true }, "{menu:?}");
        }
        for phase in [MatchPhase::PreGame, MatchPhase::BetweenRounds] {
            assert_eq!(wanted(Some(phase), &MouseHeld::default()), Wanted { map: true, tip: true });
        }
        assert_eq!(wanted(live, &MouseHeld::default()), Wanted::default());
        assert_eq!(wanted(Some(MatchPhase::PostGame), &MouseHeld::default()), Wanted::default());
    }

    #[test]
    fn the_tip_stays_at_the_bottom_round_a_menu_with_more_room_above() {
        let window = Vec2::new(1280.0, 720.0);
        let taken = [Rect::from_corners(Vec2::new(381.0, 160.0), Vec2::new(899.5, 575.0))];
        let tip = lay_out(window, &taken, &[Spot::BottomMiddle])[0].expect("the tip found no room");
        assert!(tip.center.y > window.y / 2.0, "the tip went to the top: {tip:?}");
    }

    #[test]
    fn the_tip_falls_back_to_the_top_with_no_room_below() {
        let taken = [Rect::from_corners(Vec2::new(0.0, 300.0), WINDOW)];
        let tip = lay_out(WINDOW, &taken, &[Spot::BottomMiddle])[0].expect("the tip found no room");
        assert!(tip.center.y < 300.0);
    }

    #[test]
    fn a_window_that_grows_back_is_laid_out_again_once_settled() {
        let small = Vec2::new(200.0, 150.0);
        // Laid out for a small window with no room, so no card fits there and none is placed.
        assert!(lay_out(small, &pre_game(), &[Spot::Map; 3]).iter().all(Option::is_none));
        assert!(!lays_out_again(small, WINDOW, false, true, true, false), "laid out again mid-drag");
        assert!(lays_out_again(small, WINDOW, true, true, true, false), "the cards never came back");
        assert!(!lays_out_again(WINDOW, WINDOW, true, true, false, true));
        assert!(lays_out_again(WINDOW, WINDOW, true, false, false, false));
        assert!(lays_out_again(WINDOW, WINDOW, true, true, true, true));
    }

    #[test]
    fn a_smaller_or_lower_card_tilts_more_and_none_past_the_steepest() {
        let center = Vec2::new(200.0, 300.0);
        let big = tilt(1.0, center, TALLEST * WINDOW.y * 1.5, WINDOW);
        let small = tilt(1.0, center, SHORTEST * WINDOW.y * 1.5, WINDOW);
        assert!(small > big && big > 0.0);
        let lower = tilt(1.0, center + Vec2::Y * 300.0, TALLEST * WINDOW.y * 1.5, WINDOW);
        assert!(lower > big);
        assert!(tilt(-1.0, center, SHORTEST * WINDOW.y * 1.5, WINDOW) < 0.0, "a zone's turn was ignored");
        for y in [0.0, WINDOW.y] {
            for width in [0.0, 2000.0] {
                assert!(tilt(1.0, Vec2::new(0.0, y), width, WINDOW).abs() <= STEEPEST.to_radians() + 1e-6);
            }
        }
    }

    #[test]
    fn no_set_of_cards_spreads_past_the_most() {
        assert_eq!(stagger(STAGGER, 2), STAGGER);
        assert_eq!(stagger(QUICK_STAGGER, 5), QUICK_STAGGER);
        for count in 2..=8 {
            assert!(stagger(STAGGER, count) * (count - 1) as f32 <= MOST_SPREAD + 1e-6);
        }
    }

    #[test]
    fn the_eases_start_at_zero_and_end_at_one() {
        for ease in [ease_out_quart, ease_in_quart, ease_in_out_quart] {
            assert_eq!(ease(0.0), 0.0);
            assert_eq!(ease(1.0), 1.0);
            assert_eq!(ease(-1.0), 0.0, "a card waiting its turn moved");
        }
        assert!((ease_in_out_quart(0.5) - 0.5).abs() < 1e-6);
        assert!(ease_out_quart(0.25) > 0.5, "ease out does not start fast");
    }

    #[test]
    fn a_card_flies_in_from_below_the_window_to_its_place() {
        let to = Card { center: Vec2::new(300.0, 400.0), width: 300.0, angle: 0.2 };
        let flight = Flight { from: to.below(WINDOW), to, started: 1.0, seconds: FLY_IN_SECONDS, ease: ease_out_quart };
        let start = flight.at(0.5);
        let corners = start.corners(0.0);
        assert!(corners.iter().all(|corner| corner.y > WINDOW.y), "a card showed before it flew in");
        assert_eq!(flight.at(1.0 + FLY_IN_SECONDS), to);
    }

    #[test]
    fn a_window_with_no_room_lays_out_nothing() {
        let everything = vec![Rect::from_corners(Vec2::ZERO, WINDOW)];
        assert!(lay_out(WINDOW, &everything, &[Spot::Map, Spot::BottomMiddle]).iter().all(Option::is_none));
    }

    #[test]
    fn a_tilted_card_is_tested_by_its_corners_not_its_box() {
        let card = Card { center: Vec2::ZERO, width: 300.0, angle: 30f32.to_radians() };
        // Inside the card's bounding box, beyond its rotated corner.
        let near_the_corner = Rect::from_corners(Vec2::new(-170.0, 120.0), Vec2::new(-160.0, 130.0));
        assert!(!card.touches(near_the_corner, 0.0));
        assert!(card.touches(Rect::from_corners(Vec2::splat(-5.0), Vec2::splat(5.0)), 0.0));
    }
}
