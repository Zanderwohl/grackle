//! Where the app's window opens: filling the main screen's visible area, between the menu bar
//! and the Dock, as macOS's Window → Fill does. Winit reports a monitor's whole size and not
//! its work area, so on macOS it is asked of AppKit. Elsewhere the window opens at Bevy's
//! default size and place.

use bevy::prelude::*;
use bevy::window::{WindowPosition, WindowResolution};

/// The window's outer top-left in physical pixels and its client size in logical pixels.
pub struct Fill {
    pub position: IVec2,
    pub size: UVec2,
}

impl Fill {
    pub fn apply(self, window: Window) -> Window {
        Window {
            position: WindowPosition::At(self.position),
            // At the default scale factor of 1 these "physical" sizes are the logical ones,
            // which bevy_winit hands winit as a `LogicalSize`.
            resolution: WindowResolution::new(self.size.x, self.size.y),
            ..window
        }
    }
}

/// Must be called on the main thread, before the window is made.
#[cfg(target_os = "macos")]
pub fn screen_fill() -> Option<Fill> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSScreen, NSWindow, NSWindowStyleMask};

    let mtm = MainThreadMarker::new()?;
    let screen = NSScreen::mainScreen(mtm)?;
    // Cocoa's y runs up from the bottom of the first screen (the one with the menu bar), and
    // winit's runs down from its top.
    let first = NSScreen::screens(mtm).firstObject()?;
    let top = first.frame().origin.y + first.frame().size.height;
    let visible = screen.visibleFrame();
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    // The title bar comes out of the visible height.
    let content = unsafe { NSWindow::contentRectForFrameRect_styleMask(visible, style, mtm) };
    let scale = screen.backingScaleFactor();
    let left = visible.origin.x * scale;
    let down = (top - (visible.origin.y + visible.size.height)) * scale;
    Some(Fill {
        position: IVec2::new(left.round() as i32, down.round() as i32),
        size: UVec2::new(content.size.width.floor() as u32, content.size.height.floor() as u32),
    })
}

#[cfg(not(target_os = "macos"))]
pub fn screen_fill() -> Option<Fill> {
    None
}
