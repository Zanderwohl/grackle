//! Color buttons for colors stored as numbers. egui's popup shows 0–255 sRGB by default, the
//! numbers an image editor shows, so a color stored as sRGB is edited as bytes with no trip
//! through linear RGB: what is typed is what is stored and what the swatch draws.

use bevy_egui::egui::{Response, Ui};

/// Edits an sRGB color with channels in 0–1. Only a channel whose byte changed is written back,
/// so an untouched channel keeps its digits.
pub fn srgb_button(ui: &mut Ui, srgb: &mut [f32; 3]) -> Response {
    let before = to_bytes(*srgb);
    let mut bytes = before;
    let response = ui.color_edit_button_srgb(&mut bytes);
    if response.changed() {
        write_back(srgb, before, bytes);
    }
    response
}

fn write_back(srgb: &mut [f32; 3], before: [u8; 3], after: [u8; 3]) {
    let picked = from_bytes(after);
    for channel in 0..3 {
        if before[channel] != after[channel] {
            srgb[channel] = picked[channel];
        }
    }
}

fn to_bytes(srgb: [f32; 3]) -> [u8; 3] {
    srgb.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn from_bytes(bytes: [u8; 3]) -> [f32; 3] {
    bytes.map(|b| f32::from(b) / 255.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_egui::egui::Color32;
    use bevy_egui::egui::ecolor::Hsva;

    /// The popup turns typed bytes into an `Hsva` and the button back into a `Color32`.
    #[test]
    fn typed_numbers_are_stored_and_drawn_unchanged() {
        for typed in [[128, 114, 75], [0, 0, 0], [255, 255, 255], [1, 2, 254]] {
            let picked = Color32::from(Hsva::from_srgba_unmultiplied([typed[0], typed[1], typed[2], 255]));
            let stored = from_bytes([picked.r(), picked.g(), picked.b()]);
            assert_eq!(to_bytes(stored), typed);
            let drawn = Hsva::from(Color32::from_rgb(typed[0], typed[1], typed[2])).to_srgba_unmultiplied();
            assert_eq!(&drawn[..3], &typed);
            use bevy::color::ColorToPacked;
            let shown = bevy::prelude::Color::srgb(stored[0], stored[1], stored[2]).to_srgba().to_u8_array();
            assert_eq!(&shown[..3], &typed, "the renderer reads the stored numbers as the same color");
        }
    }

    #[test]
    fn an_untouched_channel_keeps_its_digits() {
        let mut srgb = [0.3, 0.5, 0.7];
        let before = to_bytes(srgb);
        write_back(&mut srgb, before, [200, before[1], before[2]]);
        assert_eq!(srgb, [200.0 / 255.0, 0.5, 0.7]);
    }

    #[test]
    fn a_stored_color_reads_as_its_nearest_bytes() {
        assert_eq!(to_bytes([0.502, 0.447, 0.294]), [128, 114, 75]);
        assert_eq!(to_bytes([-1.0, 2.0, 0.5]), [0, 255, 128]);
    }
}
