//! A map's air divided into convex cells by a BSP tree, and for each cell the set of cells any part
//! of it can see.
//!
//! The tree's planes are those of the map's own walls ([`tree`]). Two cells that touch share a
//! portal, the opening between them, and one cell sees another when a straight line passes through a
//! chain of portals between them ([`vis`]). Every tolerance errs toward seeing: a set may include a
//! cell that cannot be seen, and must never lack one that can.
//!
//! A crate of its own so it is optimized in a development build.

pub mod cells;
pub mod tree;
pub mod vis;
mod winding;

pub use cells::{CellSet, Cells};
pub use tree::{Tree, Wall};
pub use vis::Search;
