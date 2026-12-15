//! Draws a prop as a catalog picture: the thumbnail's three-quarter view over its six elevations,
//! on a transparent background. Opens no window. The work is in `grackle::prop::catalog`.
//!
//! ```text
//! cargo run --bin render_prop -- rocket_launcher
//! cargo run --bin render_prop -- default:crate crate.png
//! cargo run --bin render_prop -- --all
//! ```

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    grackle::prop::catalog::run();
}
