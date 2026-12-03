//! Printing pictures onto a 3:2 card of off-white grained paper. Each layer is pressed into an
//! [`Area`] of the card, desaturated a little, speckled and unevenly inked, and multiplied onto
//! what is already there, so the paper's tint and grain show through every layer. [`postcard`] is the usual card: an inked
//! outline, then a 3:2 picture an eighth of the card in from every side.
//!
//! [`text_postcard`] prints words instead of a picture: a heading and a body, each wrapped and
//! shrunk to fit its part of the card. [`typed_postcard`] types a table on a fixed pitch, as a
//! typewriter would, its values at a tab stop and its heading overstruck with underscores.
//!
//! The noise is a hash of each pixel's place and the layer's number, so every machine prints the
//! same card.

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use bevy::math::Vec2;

/// Pixels of a card: exactly 3:2 with an eighth of each side whole.
pub const WIDTH: u32 = 768;
pub const HEIGHT: u32 = WIDTH * 2 / 3;
/// Pixels of [`Area::PICTURE`]: the size the bake stores its pictures at, so the usual card's
/// picture is pressed in at its own size, never resampled.
pub const PICTURE_WIDTH: u32 = WIDTH * 3 / 4;
pub const PICTURE_HEIGHT: u32 = HEIGHT * 3 / 4;
/// Pixels of transparency round the paper, so a card drawn tilted is filtered at its edge rather
/// than cut.
pub const RIM: u32 = 3;
/// Pixels of the outline's width, inside the rim.
pub const OUTLINE: u32 = 8;

/// Paper's color before grain: a warm off-white.
const PAPER: [f32; 3] = [242.0, 236.0, 222.0];
/// Levels of 255 the paper's fibers vary by, pixel to pixel, and its blotches across [`BLOTCH`].
const FIBER: f32 = 4.0;
const BLOTCH_DEPTH: f32 = 4.0;
/// Pixels across a blotch.
const BLOTCH: f32 = 40.0;

/// Share of the way each layer's colors are moved toward their gray.
const DESATURATION: f32 = 0.15;
/// The darkest a layer's ink reaches, as a level of 255, before it is multiplied onto the paper:
/// ink is never black.
const DARKEST_INK: f32 = 45.0;
/// Share of coverage the ink loses where it took to the paper worst, and the pixels across a patch
/// of it.
const INK_SKIP: f32 = 0.07;
const SKIP_PATCH: f32 = 6.0;
/// Levels of 255 a printed pixel's color is speckled by.
const SPECKLE: f32 = 5.0;

/// A part of the card, as shares of its width and height from its top left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub min: Vec2,
    pub max: Vec2,
}

impl Area {
    pub const WHOLE: Area = Area { min: Vec2::ZERO, max: Vec2::ONE };
    /// The middle three quarters, an eighth of the card in from every side: 3:2 like the card.
    pub const PICTURE: Area = Area { min: Vec2::splat(0.125), max: Vec2::splat(0.875) };

    /// In whole pixels: width and height. A layer of this size is printed without resampling.
    pub fn size(&self) -> (u32, u32) {
        let (_, _, width, height) = self.pixels();
        (width, height)
    }

    /// In whole pixels: left, top, width, height.
    fn pixels(&self) -> (u32, u32, u32, u32) {
        let size = Vec2::new(WIDTH as f32, HEIGHT as f32);
        let min = (self.min * size).round();
        let max = (self.max * size).round();
        (min.x as u32, min.y as u32, (max.x - min.x).max(1.0) as u32, (max.y - min.y).max(1.0) as u32)
    }
}

pub struct Postcard {
    card: image::RgbaImage,
    layers: u32,
}

impl Postcard {
    pub fn blank() -> Self {
        let mut card = image::RgbaImage::new(WIDTH, HEIGHT);
        for y in RIM..HEIGHT - RIM {
            for x in RIM..WIDTH - RIM {
                card.put_pixel(x, y, to_pixel(paper_at(x, y)));
            }
        }
        Self { card, layers: 0 }
    }

    /// Prints `layer`, stretched to `area`, onto the card. Where it is transparent nothing is
    /// printed; the rim takes no ink.
    pub fn print(&mut self, layer: &image::RgbaImage, area: Area) {
        self.layers += 1;
        let salt = self.layers * 16;
        let (left, top, width, height) = area.pixels();
        let resized;
        let layer = if layer.dimensions() == (width, height) {
            layer
        } else {
            resized = image::imageops::resize(layer, width, height, image::imageops::FilterType::Triangle);
            &resized
        };
        for (lx, ly, ink) in layer.enumerate_pixels() {
            let (x, y) = (left + lx, top + ly);
            if x >= WIDTH || y >= HEIGHT || ink.0[3] == 0 || self.card.get_pixel(x, y).0[3] == 0 {
                continue;
            }
            let under = self.card.get_pixel(x, y).0;
            let color = printed_ink([ink.0[0], ink.0[1], ink.0[2]], x, y, salt);
            let coverage = ink.0[3] as f32 / 255.0 * (1.0 - INK_SKIP * smooth_noise(x, y, SKIP_PATCH, salt + 1).powi(3));
            let mixed: [f32; 3] = std::array::from_fn(|channel| {
                let paper = under[channel] as f32;
                paper + (paper * color[channel] / 255.0 - paper) * coverage
            });
            self.card.put_pixel(x, y, to_pixel(mixed));
        }
    }

    pub fn into_image(self) -> image::RgbaImage {
        self.card
    }
}

/// `ink` desaturated, lifted off black and speckled, ready to multiply onto paper.
fn printed_ink(ink: [u8; 3], x: u32, y: u32, salt: u32) -> [f32; 3] {
    let [r, g, b] = ink.map(f32::from);
    let gray = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let speckle = (noise(x, y, salt + 2) - 0.5) * SPECKLE;
    [r, g, b].map(|channel| {
        let toward_gray = channel + (gray - channel) * DESATURATION;
        (DARKEST_INK + toward_gray * (1.0 - DARKEST_INK / 255.0) + speckle).clamp(0.0, 255.0)
    })
}

/// A full-card layer: black where the outline goes, clear elsewhere.
pub fn outline() -> image::RgbaImage {
    image::RgbaImage::from_fn(WIDTH, HEIGHT, |x, y| {
        let edge = x.min(y).min(WIDTH - 1 - x).min(HEIGHT - 1 - y);
        match edge < RIM + OUTLINE {
            true => image::Rgba([0, 0, 0, 255]),
            false => image::Rgba([0, 0, 0, 0]),
        }
    })
}

impl Postcard {
    /// Blank paper with the outline printed, the same for every card, so made once: it is a third
    /// of a card's printing.
    pub fn outlined() -> Self {
        static OUTLINED: std::sync::OnceLock<image::RgbaImage> = std::sync::OnceLock::new();
        let card = OUTLINED.get_or_init(|| {
            let mut card = Postcard::blank();
            card.print(&outline(), Area::WHOLE);
            card.card
        });
        Self { card: card.clone(), layers: 1 }
    }
}

/// The usual card: blank paper, the outline, then `picture` in [`Area::PICTURE`]. A picture that is
/// not 3:2 is stretched to it.
pub fn postcard(picture: &image::RgbaImage) -> image::RgbaImage {
    let mut card = Postcard::outlined();
    card.print(picture, Area::PICTURE);
    card.into_image()
}

/// Where a text card's heading and body go: inside [`Area::PICTURE`]'s margins, so cards that
/// overlap a little never cover each other's words.
pub const HEADING: Area = Area { min: Vec2::new(0.125, 0.125), max: Vec2::new(0.875, 0.25) };
pub const BODY: Area = Area { min: Vec2::new(0.125, 0.29), max: Vec2::new(0.875, 0.875) };

/// The face text cards are printed in, relative to a pack.
pub const TEXT_FONT: &str = "fonts/Nova_Round/NovaRound-Regular.ttf";

/// Ink a heading and a body are printed in, before [`printed_ink`] softens them.
const HEADING_INK: [u8; 3] = [170, 40, 30];
const BODY_INK: [u8; 3] = [20, 20, 30];
/// Pixels of a text card's largest and smallest heading and body text.
const HEADING_PX: (f32, f32) = (56.0, 24.0);
pub const BODY_PX: (f32, f32) = (52.0, 18.0);
/// Lines are this many times the font's own line height apart.
const LINE_SPACING: f32 = 1.1;

/// Words for a card: an optional heading over a body.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextCard {
    pub heading: Option<String>,
    pub body: String,
}

/// The usual text card: blank paper, the outline, then `card`'s heading in [`HEADING`] and body
/// in [`BODY`]. With no heading the body takes both.
pub fn text_postcard(font: &FontVec, card: &TextCard) -> image::RgbaImage {
    let mut printed = Postcard::outlined();
    let body_area = match &card.heading {
        Some(heading) => {
            let (width, height) = HEADING.size();
            printed.print(&text_layer(font, heading, width, height, HEADING_PX, HEADING_INK).0, HEADING);
            BODY
        }
        None => Area { min: HEADING.min, max: BODY.max },
    };
    let (width, height) = body_area.size();
    printed.print(&text_layer(font, &card.body, width, height, BODY_PX, BODY_INK).0, body_area);
    printed.into_image()
}

/// `text` in `ink`, word-wrapped and centered in a `width` by `height` layer, at the largest
/// size in `px` (largest, smallest) at which every line fits; at the smallest, lines past the
/// bottom are cut. Coverage is alpha. Also returns the size used.
pub fn text_layer(font: &FontVec, text: &str, width: u32, height: u32, px: (f32, f32), ink: [u8; 3]) -> (image::RgbaImage, f32) {
    let (largest, smallest) = px;
    let fits = |px: f32| {
        let lines = wrap(font, text, px, width as f32);
        lines.len() as f32 * line_height(font, px) <= height as f32 && lines.iter().all(|line| line_width(font, line, px) <= width as f32)
    };
    let size = if fits(largest) {
        largest
    } else {
        let (mut low, mut high) = (smallest, largest);
        for _ in 0..12 {
            let middle = (low + high) / 2.0;
            match fits(middle) {
                true => low = middle,
                false => high = middle,
            }
        }
        low
    };
    let mut layer = image::RgbaImage::from_pixel(width, height, image::Rgba([ink[0], ink[1], ink[2], 0]));
    let lines = wrap(font, text, size, width as f32);
    let scaled = font.as_scaled(PxScale::from(size));
    let step = line_height(font, size);
    let mut top = ((height as f32 - lines.len() as f32 * step) / 2.0).max(0.0);
    for line in &lines {
        let baseline = top + (step - (scaled.ascent() - scaled.descent())) / 2.0 + scaled.ascent();
        draw_line(font, line, size, (width as f32 - line_width(font, line, size)) / 2.0, baseline, &mut layer);
        top += step;
    }
    (layer, size)
}

fn line_height(font: &FontVec, px: f32) -> f32 {
    let scaled = font.as_scaled(PxScale::from(px));
    (scaled.ascent() - scaled.descent() + scaled.line_gap()) * LINE_SPACING
}

fn line_width(font: &FontVec, line: &str, px: f32) -> f32 {
    let scaled = font.as_scaled(PxScale::from(px));
    let mut previous = None;
    line.chars().fold(0.0, |x, c| {
        let id = scaled.glyph_id(c);
        let kern = previous.map_or(0.0, |p| scaled.kern(p, id));
        previous = Some(id);
        x + kern + scaled.h_advance(id)
    })
}

/// `text` broken at spaces into lines no wider than `width`; a word wider than that is a line of
/// its own. A newline in `text` always breaks.
fn wrap(font: &FontVec, text: &str, px: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let longer = match line.is_empty() {
                true => word.to_owned(),
                false => format!("{line} {word}"),
            };
            if line.is_empty() || line_width(font, &longer, px) <= width {
                line = longer;
            } else {
                lines.push(std::mem::replace(&mut line, word.to_owned()));
            }
        }
        lines.push(line);
    }
    lines
}

fn draw_line(font: &FontVec, line: &str, px: f32, mut x: f32, baseline: f32, layer: &mut image::RgbaImage) {
    let scaled = font.as_scaled(PxScale::from(px));
    let mut previous = None;
    for c in line.chars() {
        let id = scaled.glyph_id(c);
        x += previous.map_or(0.0, |p| scaled.kern(p, id));
        previous = Some(id);
        draw_glyph(font, id, px, x, baseline, 1.0, layer);
        x += scaled.h_advance(id);
    }
}

/// Each pixel keeps the larger of its alpha and the glyph's coverage times `strength`.
fn draw_glyph(font: &FontVec, id: ab_glyph::GlyphId, px: f32, x: f32, baseline: f32, strength: f32, layer: &mut image::RgbaImage) {
    let (width, height) = (layer.width() as i32, layer.height() as i32);
    let glyph = id.with_scale_and_position(px, ab_glyph::point(x, baseline));
    let Some(outline) = font.outline_glyph(glyph) else { return };
    let corner = outline.px_bounds().min;
    outline.draw(|gx, gy, coverage| {
        let (px, py) = (corner.x as i32 + gx as i32, corner.y as i32 + gy as i32);
        if px < 0 || py < 0 || px >= width || py >= height {
            return;
        }
        let pixel = layer.get_pixel_mut(px as u32, py as u32);
        let alpha = (coverage.clamp(0.0, 1.0) * strength * 255.0).round() as u8;
        pixel.0[3] = pixel.0[3].max(alpha);
    });
}

/// Relative to a pack.
pub const TYPEWRITER_FONT: &str = "fonts/Special_Elite/SpecialElite-Regular.ttf";

/// Pixels of a typed card's largest and smallest type.
pub const TYPED_PX: (f32, f32) = (40.0, 14.0);
const TYPED_INK: [u8; 3] = [25, 25, 35];
/// Times the font's own line height.
const TYPED_LINE_SPACING: f32 = 1.15;
/// Cells between tab stops.
const TAB_EVERY: usize = 4;
/// Pixels, as shares of the type's size, a struck character may sit off its line.
const STRIKE_JITTER: f32 = 0.04;
/// The least share of a full strike's ink a character takes.
const FAINTEST_STRIKE: f32 = 0.7;

/// A typed table: a heading, underlined, then rows of a label and a value, each value at the tab
/// stop past the longest label.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TypedCard {
    pub heading: String,
    pub rows: Vec<(String, String)>,
}

impl TypedCard {
    /// The cell the values start in.
    fn tab_stop(&self) -> usize {
        let longest = self.rows.iter().map(|(label, _)| label.chars().count()).max().unwrap_or(0);
        (longest + 1).div_ceil(TAB_EVERY) * TAB_EVERY
    }

    fn table_cells(&self) -> usize {
        let value = self.rows.iter().map(|(_, value)| value.chars().count()).max().unwrap_or(0);
        self.tab_stop() + value
    }
}

/// Blank paper, the outline, then `card` typed in [`Area::PICTURE`].
pub fn typed_postcard(font: &FontVec, card: &TypedCard) -> image::RgbaImage {
    let mut printed = Postcard::outlined();
    let (width, height) = Area::PICTURE.size();
    printed.print(&typed_layer(font, card, width, height).0, Area::PICTURE);
    printed.into_image()
}

/// The width of one cell at `px`: the widest ASCII character the card uses. Anything else may
/// overhang its cell, so one wide glyph in a name does not shrink the whole card.
fn pitch(font: &FontVec, card: &TypedCard, px: f32) -> f32 {
    let scaled = font.as_scaled(PxScale::from(px));
    let chars = card.heading.chars().chain(card.rows.iter().flat_map(|(label, value)| label.chars().chain(value.chars())));
    chars.filter(char::is_ascii_graphic).map(|c| scaled.h_advance(scaled.glyph_id(c))).fold(scaled.h_advance(scaled.glyph_id('0')), f32::max)
}

/// Left-aligned and centered top to bottom, at the largest size in [`TYPED_PX`] at which every
/// line fits. Also returns the size used.
pub fn typed_layer(font: &FontVec, card: &TypedCard, width: u32, height: u32) -> (image::RgbaImage, f32) {
    let lines_at = |px: f32| {
        let columns = (width as f32 / pitch(font, card, px)).floor().max(1.0) as usize;
        (columns, wrap_cells(&card.heading, columns))
    };
    let fits = |px: f32| {
        let (columns, heading) = lines_at(px);
        let lines = heading.len() + 1 + card.rows.len();
        card.table_cells() <= columns && lines as f32 * typed_line_height(font, px) <= height as f32
    };
    let (largest, smallest) = TYPED_PX;
    let size = if fits(largest) {
        largest
    } else {
        let (mut low, mut high) = (smallest, largest);
        for _ in 0..12 {
            let middle = (low + high) / 2.0;
            match fits(middle) {
                true => low = middle,
                false => high = middle,
            }
        }
        low
    };
    let (_, heading) = lines_at(size);
    let mut lines: Vec<(String, bool)> = heading.into_iter().map(|line| (line, true)).collect();
    lines.push((String::new(), false));
    let stop = card.tab_stop();
    for (label, value) in &card.rows {
        let gap = stop.saturating_sub(label.chars().count());
        lines.push((format!("{label}{}{value}", " ".repeat(gap)), false));
    }

    let mut layer = image::RgbaImage::from_pixel(width, height, image::Rgba([TYPED_INK[0], TYPED_INK[1], TYPED_INK[2], 0]));
    let scaled = font.as_scaled(PxScale::from(size));
    let cell = pitch(font, card, size);
    let step = typed_line_height(font, size);
    let mut top = ((height as f32 - lines.len() as f32 * step) / 2.0).max(0.0);
    for (row, (line, underlined)) in lines.iter().enumerate() {
        let baseline = top + (step - (scaled.ascent() - scaled.descent())) / 2.0 + scaled.ascent();
        let strike = |c: char, column: usize, salt: u32, layer: &mut image::RgbaImage| {
            let id = scaled.glyph_id(c);
            let x = column as f32 * cell + (cell - scaled.h_advance(id)) / 2.0;
            let jitter = (noise(column as u32, row as u32, salt) - 0.5) * 2.0 * STRIKE_JITTER * size;
            let strength = FAINTEST_STRIKE + (1.0 - FAINTEST_STRIKE) * noise(column as u32, row as u32, salt + 1);
            draw_glyph(font, id, size, x, baseline + jitter, strength, layer);
        };
        for (column, c) in line.chars().enumerate().filter(|(_, c)| !c.is_whitespace()) {
            strike(c, column, 3, &mut layer);
        }
        if *underlined {
            for column in 0..line.trim_end().chars().count() {
                strike('_', column, 5, &mut layer);
            }
        }
        top += step;
    }
    (layer, size)
}

fn typed_line_height(font: &FontVec, px: f32) -> f32 {
    let scaled = font.as_scaled(PxScale::from(px));
    (scaled.ascent() - scaled.descent() + scaled.line_gap()) * TYPED_LINE_SPACING
}

/// `text` broken at spaces into lines of at most `columns` characters; a longer word is broken
/// wherever it reaches the edge.
fn wrap_cells(text: &str, columns: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        let used = line.chars().count();
        if used > 0 && used + 1 + word.len() <= columns {
            line.push(' ');
            line.extend(word.iter());
            continue;
        }
        if used > 0 {
            lines.push(std::mem::take(&mut line));
        }
        while word.len() > columns {
            lines.push(word.drain(..columns).collect());
        }
        line = word.into_iter().collect();
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// A number in [0, 1) from a pixel's place and a `salt`.
fn noise(x: u32, y: u32, salt: u32) -> f32 {
    let mut h = x.wrapping_mul(0x8da6_b343) ^ y.wrapping_mul(0xd816_3841) ^ salt.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0xff_ffff) as f32 / 0x100_0000 as f32
}

/// Value noise across cells `cell` pixels wide, smoothly interpolated, in [0, 1).
fn smooth_noise(x: u32, y: u32, cell: f32, salt: u32) -> f32 {
    let (fx, fy) = (x as f32 / cell, y as f32 / cell);
    let (cx, cy) = (fx.floor() as u32, fy.floor() as u32);
    let ease = |t: f32| t * t * (3.0 - 2.0 * t);
    let (tx, ty) = (ease(fx.fract()), ease(fy.fract()));
    let top = noise(cx, cy, salt) * (1.0 - tx) + noise(cx + 1, cy, salt) * tx;
    let bottom = noise(cx, cy + 1, salt) * (1.0 - tx) + noise(cx + 1, cy + 1, salt) * tx;
    top * (1.0 - ty) + bottom * ty
}

fn paper_at(x: u32, y: u32) -> [f32; 3] {
    let grain = (noise(x, y, 1) - 0.5) * FIBER + (smooth_noise(x, y, BLOTCH, 2) - 0.5) * BLOTCH_DEPTH;
    PAPER.map(|channel| channel + grain)
}

fn to_pixel(color: [f32; 3]) -> image::Rgba<u8> {
    let [r, g, b] = color.map(|channel| channel.round().clamp(0.0, 255.0) as u8);
    image::Rgba([r, g, b, 255])
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARGIN_X: u32 = WIDTH / 8;
    const MARGIN_Y: u32 = HEIGHT / 8;

    fn is_paper(pixel: &image::Rgba<u8>) -> bool {
        let [r, _, b, a] = pixel.0;
        a == 255 && r > 220 && b > 200 && r < 255 && r >= b
    }

    fn is_ink(pixel: &image::Rgba<u8>) -> bool {
        let max = pixel.0[..3].iter().copied().max().unwrap();
        pixel.0[3] == 255 && max < 80 && max > 0
    }

    fn is_red(pixel: &image::Rgba<u8>) -> bool {
        let [r, g, b, _] = pixel.0;
        r as i32 > g as i32 + 80 && r as i32 > b as i32 + 80
    }

    #[test]
    fn the_picture_sits_an_eighth_in_from_every_side_of_a_paper_card_outlined_in_ink() {
        let card = postcard(&image::RgbaImage::from_pixel(300, 200, image::Rgba([255, 0, 0, 255])));
        assert_eq!(card.width() * 2, card.height() * 3);
        assert_eq!(card.get_pixel(0, 0).0[3], 0, "the rim is not transparent");
        assert!(is_ink(card.get_pixel(RIM, HEIGHT / 2)));
        assert!(is_paper(card.get_pixel(MARGIN_X - 1, HEIGHT / 2)));
        assert!(is_red(card.get_pixel(MARGIN_X, HEIGHT / 2)));
        assert!(is_red(card.get_pixel(WIDTH - MARGIN_X - 1, HEIGHT / 2)));
        assert!(is_paper(card.get_pixel(WIDTH / 2, MARGIN_Y - 1)));
        assert!(is_paper(card.get_pixel(WIDTH / 2, HEIGHT - MARGIN_Y)));
    }

    #[test]
    fn a_transparent_picture_leaves_paper_behind_it() {
        let card = postcard(&image::RgbaImage::new(300, 200));
        assert!(is_paper(card.get_pixel(WIDTH / 2, HEIGHT / 2)));
    }

    #[test]
    fn the_paper_has_grain() {
        let card = Postcard::blank().into_image();
        let row: Vec<_> = (40..80).map(|x| card.get_pixel(x, MARGIN_Y / 2).0).collect();
        assert!(row.iter().any(|pixel| *pixel != row[0]), "the paper is one flat color");
    }

    #[test]
    fn a_printed_layer_is_less_saturated_than_what_was_printed_and_not_flat() {
        let mut card = Postcard::blank();
        card.print(&image::RgbaImage::from_pixel(30, 20, image::Rgba([255, 0, 0, 255])), Area::WHOLE);
        let card = card.into_image();
        let pixel = card.get_pixel(WIDTH / 2, HEIGHT / 2).0;
        assert!(pixel[0] < 255 && pixel[1] > 0 && pixel[2] > 0, "printed red came out pure: {pixel:?}");
        let row: Vec<_> = (100..140).map(|x| card.get_pixel(x, HEIGHT / 2).0).collect();
        assert!(row.iter().any(|pixel| *pixel != row[0]), "a flat layer printed flat, with no noise");
    }

    #[test]
    fn a_later_layer_prints_over_an_earlier_one() {
        let mut card = Postcard::blank();
        card.print(&image::RgbaImage::from_pixel(3, 2, image::Rgba([255, 255, 0, 255])), Area::WHOLE);
        let yellow = card.card.get_pixel(WIDTH / 2, HEIGHT / 2).0;
        card.print(&image::RgbaImage::from_pixel(3, 2, image::Rgba([0, 255, 255, 255])), Area::PICTURE);
        let both = card.card.get_pixel(WIDTH / 2, HEIGHT / 2).0;
        assert!(both[0] < yellow[0] / 2, "cyan over yellow did not take the red out");
        assert!(both[1] > 100, "cyan over yellow did not leave green");
    }

    #[test]
    fn an_outlined_card_is_the_blank_card_with_the_outline_printed() {
        let mut card = Postcard::blank();
        card.print(&outline(), Area::WHOLE);
        assert_eq!(Postcard::outlined().into_image(), card.into_image());
    }

    #[test]
    fn the_picture_area_is_the_picture_size() {
        let (_, _, width, height) = Area::PICTURE.pixels();
        assert_eq!((width, height), (PICTURE_WIDTH, PICTURE_HEIGHT));
        assert_eq!(PICTURE_WIDTH * 2, PICTURE_HEIGHT * 3);
    }

    fn nova_round() -> FontVec {
        let bytes = crate::common::assets::Assets::default().read_from_packs(crate::common::postcard_print::TEXT_FONT).expect("the text font is missing");
        FontVec::try_from_vec(bytes).unwrap()
    }

    #[test]
    fn long_text_wraps_and_shrinks_to_fit_its_area() {
        let font = nova_round();
        let (width, height) = BODY.size();
        let (_, short) = text_layer(&font, "Jump.", width, height, BODY_PX, BODY_INK);
        let long = "Every word of this sentence has to fit inside the body of the card, so it wraps onto several lines and comes out smaller. ".repeat(3);
        let (layer, size) = text_layer(&font, &long, width, height, BODY_PX, BODY_INK);
        assert_eq!(short, BODY_PX.0);
        assert!(size < short && size >= BODY_PX.1);
        assert!(wrap(&font, &long, size, width as f32).len() > 1);
        assert!(layer.pixels().any(|pixel| pixel.0[3] > 200), "no text was drawn");
    }

    #[test]
    fn a_text_card_keeps_its_words_inside_the_margin() {
        let font = nova_round();
        let card = text_postcard(&font, &TextCard { heading: Some("Tip".into()), body: "W ".repeat(80) });
        let inside = RIM + OUTLINE..WIDTH - RIM - OUTLINE;
        let inside_y = RIM + OUTLINE..HEIGHT - RIM - OUTLINE;
        for y in inside_y.clone() {
            for x in inside.clone() {
                let in_margin = y < MARGIN_Y || y >= HEIGHT - MARGIN_Y || x < MARGIN_X || x >= WIDTH - MARGIN_X;
                assert!(!in_margin || is_paper(card.get_pixel(x, y)), "ink in the margin at ({x}, {y})");
            }
        }
        let inked = (MARGIN_Y..HEIGHT - MARGIN_Y).flat_map(|y| (MARGIN_X..WIDTH - MARGIN_X).map(move |x| (x, y)));
        assert!(inked.into_iter().any(|(x, y)| is_ink(card.get_pixel(x, y))), "no words were printed");
    }

    fn special_elite() -> FontVec {
        let bytes = crate::common::assets::Assets::default().read_from_packs(TYPEWRITER_FONT).expect("the typewriter font is missing");
        FontVec::try_from_vec(bytes).unwrap()
    }

    #[test]
    fn a_typed_tables_values_start_at_one_tab_stop() {
        let card = TypedCard { heading: "Stats".into(), rows: vec![("Frags:".into(), "1".into()), ("Total time:".into(), "00:01:00".into())] };
        assert_eq!(card.tab_stop(), 12);
        let font = special_elite();
        let (width, height) = Area::PICTURE.size();
        let (layer, size) = typed_layer(&font, &card, width, height);
        assert_eq!(size, TYPED_PX.0);
        assert!(layer.pixels().any(|pixel| pixel.0[3] > 200), "nothing was typed");
    }

    #[test]
    fn a_long_heading_wraps_and_the_type_shrinks_to_fit() {
        let font = special_elite();
        let (width, height) = Area::PICTURE.size();
        let rows: Vec<_> = (0..5).map(|i| (format!("Row {i}:"), "1234567".to_owned())).collect();
        let short = TypedCard { heading: "A's stats in B:".into(), rows: rows.clone() };
        let long = TypedCard { heading: "Somebody with a very long name indeed's stats in A Map Whose Name Goes On And On:".into(), rows };
        let (_, short_size) = typed_layer(&font, &short, width, height);
        let (_, long_size) = typed_layer(&font, &long, width, height);
        assert!(long_size <= short_size && long_size >= TYPED_PX.1);
        assert_eq!(wrap_cells("aaaa bb cccccccc", 4), ["aaaa", "bb", "cccc", "cccc"]);
    }

    #[test]
    fn the_same_picture_prints_the_same_card_every_time() {
        let picture = image::RgbaImage::from_fn(30, 20, |x, y| image::Rgba([(x * 8) as u8, (y * 12) as u8, 90, 255]));
        assert_eq!(postcard(&picture), postcard(&picture));
    }
}
