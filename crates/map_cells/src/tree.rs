//! The BSP tree: space divided by the planes of the map's walls until no wall crosses a cell.

use glam::{DVec3, Vec3};

use crate::cells::{Branch, Node};
use crate::winding::{Plane, Winding};

/// Meters a wall's corners may be off a plane already in use and still share it. Each room's walls
/// are cut in its own coordinates, so walls in one plane come back a few microns apart.
const SAME_PLANE: f64 = 1.0e-4;

/// Meters within which a wall counts as lying in a plane. More than [`SAME_PLANE`], so that a wall
/// always lies in its own.
pub const IN_PLANE: f64 = 3.0e-4;

/// Meters. A thinner cell is taken as air, since a point in it cannot be tested reliably and solid
/// would close the openings either side of it.
const THIN: f64 = 1.0e-3;

/// Square meters. A smaller opening is rounding error between two planes.
const SMALLEST_OPENING: f64 = 1.0e-6;

/// Meters kept clear round the walls, so the outermost have solid behind them.
const MARGIN: f64 = 1.0;

/// Corners a wall may have before it is cut into several. Fewer than a [`Winding`] holds, since
/// clipping adds some.
const WALL_CORNERS: usize = 12;

/// A convex piece of the surface between air and solid.
#[derive(Clone, Debug)]
pub struct Wall {
    pub corners: Vec<Vec3>,
    /// Unit, into the air.
    pub normal: Vec3,
}

#[derive(Clone)]
struct Piece {
    plane: usize,
    winding: Winding,
}

enum Draft {
    Solid,
    Air,
    Split { plane: usize, front: Box<Draft>, back: Box<Draft> },
}

/// An opening between two cells, `back` behind its plane and `front` before it.
pub struct Opening {
    pub back: u32,
    pub front: u32,
    pub plane: Plane,
    pub winding: Winding,
}

pub struct Tree {
    pub nodes: Vec<Node>,
    pub root: Branch,
    pub cells: u32,
    pub openings: Vec<Opening>,
}

/// The half-spaces bounding a convex region, each facing in.
#[derive(Clone)]
struct Region {
    planes: Vec<Plane>,
    middle: DVec3,
    reach: f64,
}

impl Region {
    fn around(min: DVec3, max: DVec3) -> Self {
        let planes = [DVec3::X, DVec3::Y, DVec3::Z]
            .into_iter()
            .flat_map(|axis| [Plane { normal: axis, w: axis.dot(min) }, Plane { normal: -axis, w: -axis.dot(max) }])
            .collect();
        Self { planes, middle: (min + max) / 2.0, reach: (max - min).length() }
    }

    fn slice(&self, plane: &Plane) -> Option<Winding> {
        let mut slice = Winding::square(plane, self.middle, self.reach);
        for side in &self.planes {
            slice = slice.in_front(side)?;
        }
        Some(slice)
    }

    fn side(&self, index: usize) -> Option<Winding> {
        let mut side = Winding::square(&self.planes[index], self.middle, self.reach);
        for (other, plane) in self.planes.iter().enumerate() {
            if other != index {
                side = side.in_front(plane)?;
            }
        }
        Some(side)
    }

    /// Half-spaces that no longer bound the region are dropped.
    fn in_front(&self, plane: &Plane) -> Region {
        let mut region = self.clone();
        region.planes.push(*plane);
        let bounding: Vec<bool> = (0..region.planes.len()).map(|index| region.side(index).is_some()).collect();
        let mut bounding = bounding.into_iter();
        region.planes.retain(|_| bounding.next().unwrap_or(true));
        region
    }

    fn corners(&self) -> Vec<DVec3> {
        (0..self.planes.len()).filter_map(|index| self.side(index)).flat_map(|side| side.points().to_vec()).collect()
    }
}

/// `is_air` is asked only about points off every wall, a few times per cell at most.
pub fn build(walls: &[Wall], is_air: &dyn Fn(Vec3) -> bool) -> Tree {
    let mut builder = Builder { planes: Vec::new(), is_air };
    let pieces = builder.pieces(walls);
    let mut corners = walls.iter().flat_map(|wall| &wall.corners).map(|corner| corner.as_dvec3());
    let first = corners.next().unwrap_or_default();
    let (min, max) = corners.fold((first, first), |(min, max), p| (min.min(p), max.max(p)));
    let space = Region::around(min - MARGIN, max + MARGIN);
    let draft = match pieces.is_empty() {
        true => Draft::Solid,
        false => builder.divide(pieces, space.clone()),
    };

    let mut tree = Tree { nodes: Vec::new(), root: Branch::SOLID, cells: 0, openings: Vec::new() };
    tree.root = builder.number(&draft, &mut tree);
    builder.open(&draft, tree.root, &space, &mut tree);
    tree
}

struct Builder<'a> {
    planes: Vec<Plane>,
    is_air: &'a dyn Fn(Vec3) -> bool,
}

impl Builder<'_> {
    /// Largest first, so walls that share a plane take the largest one's.
    fn pieces(&mut self, walls: &[Wall]) -> Vec<Piece> {
        let mut windings: Vec<(DVec3, Winding)> = walls
            .iter()
            .flat_map(|wall| {
                let corners: Vec<DVec3> = wall.corners.iter().map(|corner| corner.as_dvec3()).collect();
                fans(&corners).into_iter().map(|fan| (wall.normal.as_dvec3().normalize(), fan)).collect::<Vec<_>>()
            })
            .collect();
        windings.sort_by(|a, b| b.1.area().total_cmp(&a.1.area()));
        windings.into_iter().map(|(normal, winding)| Piece { plane: self.plane_of(normal, &winding), winding }).collect()
    }

    fn plane_of(&mut self, normal: DVec3, winding: &Winding) -> usize {
        let on = |plane: &Plane| {
            let (low, high) = winding.extent(plane);
            plane.normal.dot(normal).abs() > 0.999 && low >= -SAME_PLANE && high <= SAME_PLANE
        };
        if let Some(known) = self.planes.iter().position(on) {
            return known;
        }
        let axis = normal.abs().max_position();
        let normal = match normal.abs()[axis] > 1.0 - 1.0e-9 {
            true => DVec3::AXES[axis],
            false => normal,
        };
        self.planes.push(Plane { normal, w: normal.dot(winding.center()) });
        self.planes.len() - 1
    }

    fn divide(&self, pieces: Vec<Piece>, region: Region) -> Draft {
        if pieces.is_empty() {
            return match self.holds_air(&region) {
                true => Draft::Air,
                false => Draft::Solid,
            };
        }
        let index = self.choose(&pieces);
        let plane = self.planes[index];
        let (mut front, mut back) = (Vec::new(), Vec::new());
        for piece in pieces {
            let (low, high) = piece.winding.extent(&plane);
            match (low < -IN_PLANE, high > IN_PLANE) {
                (false, false) => {}
                (false, true) => front.push(piece),
                (true, false) => back.push(piece),
                (true, true) => {
                    front.extend(piece.winding.in_front(&plane).map(|winding| Piece { winding, ..piece }));
                    back.extend(piece.winding.in_front(&plane.flipped()).map(|winding| Piece { winding, ..piece }));
                }
            }
        }
        // A plane along the region's own side divides nothing.
        if region.slice(&plane).is_none() {
            let in_front = plane.distance(region.corners().iter().sum::<DVec3>() / region.corners().len().max(1) as f64) > 0.0;
            return self.divide(if in_front { front } else { back }, region);
        }
        let front = self.divide(front, region.in_front(&plane));
        let back = self.divide(back, region.in_front(&plane.flipped()));
        match (&front, &back) {
            // No wall stands between them.
            (Draft::Air, Draft::Air) => Draft::Air,
            (Draft::Solid, Draft::Solid) => Draft::Solid,
            _ => Draft::Split { plane: index, front: Box::new(front), back: Box::new(back) },
        }
    }

    fn choose(&self, pieces: &[Piece]) -> usize {
        let total: f64 = pieces.iter().map(|piece| piece.winding.area()).sum();
        let mut candidates: Vec<usize> = pieces.iter().map(|piece| piece.plane).collect();
        candidates.sort_unstable();
        candidates.dedup();
        let cost = |candidate: usize| {
            let plane = &self.planes[candidate];
            let (mut front, mut back, mut cut, mut settled) = (0usize, 0usize, 0usize, 0.0);
            for piece in pieces {
                let (low, high) = piece.winding.extent(plane);
                match (low < -IN_PLANE, high > IN_PLANE) {
                    (false, false) => settled += piece.winding.area(),
                    (false, true) => front += 1,
                    (true, false) => back += 1,
                    (true, true) => cut += 1,
                }
            }
            let count = pieces.len() as f64;
            CUT_COST * cut as f64 / count + UNEVEN_COST * front.abs_diff(back) as f64 / count - SETTLED_WORTH * settled / total.max(1.0e-9)
        };
        candidates
            .into_iter()
            .map(|candidate| (cost(candidate), candidate))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, candidate)| candidate)
            .expect("there is at least one piece")
    }

    fn holds_air(&self, region: &Region) -> bool {
        let corners = region.corners();
        if corners.is_empty() {
            return true;
        }
        let across = region.planes.iter().map(|plane| corners.iter().map(|corner| plane.distance(*corner)).fold(0.0, f64::max));
        if across.fold(f64::INFINITY, f64::min) < THIN {
            return true;
        }
        let middle = corners.iter().sum::<DVec3>() / corners.len() as f64;
        (self.is_air)(middle.as_vec3()) || corners.iter().any(|corner| (self.is_air)(middle.lerp(*corner, 0.9).as_vec3()))
    }

    /// Numbers parents before children, which [`Cells::is_sound`](crate::Cells::is_sound) requires.
    fn number(&self, draft: &Draft, tree: &mut Tree) -> Branch {
        match draft {
            Draft::Solid => Branch::SOLID,
            Draft::Air => {
                tree.cells += 1;
                Branch::cell(tree.cells - 1)
            }
            Draft::Split { plane, front, back } => {
                let index = tree.nodes.len();
                let Plane { normal, w } = self.planes[*plane];
                tree.nodes.push(Node { normal: normal.as_vec3(), w: w as f32, front: Branch::SOLID, back: Branch::SOLID });
                let (front, back) = (self.number(front, tree), self.number(back, tree));
                let node = &mut tree.nodes[index];
                (node.front, node.back) = (front, back);
                Branch::node(index)
            }
        }
    }

    fn open(&self, draft: &Draft, at: Branch, region: &Region, tree: &mut Tree) {
        let (Draft::Split { plane, front, back }, Some(index)) = (draft, at.as_node()) else { return };
        let plane = self.planes[*plane];
        let (front_at, back_at) = (tree.nodes[index].front, tree.nodes[index].back);
        if let Some(slice) = region.slice(&plane) {
            let mut before = Vec::new();
            self.sift(front, front_at, &tree.nodes, slice, &mut before);
            for (front_cell, piece) in before {
                let mut behind = Vec::new();
                self.sift(back, back_at, &tree.nodes, piece, &mut behind);
                for (back_cell, winding) in behind {
                    if winding.area() >= SMALLEST_OPENING {
                        tree.openings.push(Opening { back: back_cell, front: front_cell, plane, winding });
                    }
                }
            }
        }
        self.open(front, front_at, &region.in_front(&plane), tree);
        self.open(back, back_at, &region.in_front(&plane.flipped()), tree);
    }

    fn sift(&self, draft: &Draft, at: Branch, nodes: &[Node], winding: Winding, into: &mut Vec<(u32, Winding)>) {
        match draft {
            Draft::Solid => {}
            Draft::Air => into.extend(at.as_cell().map(|cell| (cell, winding))),
            Draft::Split { plane, front, back } => {
                let Some(index) = at.as_node() else { return };
                let plane = self.planes[*plane];
                let (in_front, behind) = (winding.in_front(&plane), winding.in_front(&plane.flipped()));
                // It lies in this plane too, so the side it opens onto is rounding error: take both.
                let (in_front, behind) = match (in_front, behind) {
                    (None, None) => (Some(winding), Some(winding)),
                    pieces => pieces,
                };
                if let Some(piece) = in_front {
                    self.sift(front, nodes[index].front, nodes, piece, into);
                }
                if let Some(piece) = behind {
                    self.sift(back, nodes[index].back, nodes, piece, into);
                }
            }
        }
    }
}

const CUT_COST: f64 = 4.0;
const UNEVEN_COST: f64 = 0.5;
const SETTLED_WORTH: f64 = 1.0;

fn fans(corners: &[DVec3]) -> Vec<Winding> {
    if corners.len() < 3 {
        return Vec::new();
    }
    let mut fans = Vec::new();
    let mut from = 1;
    while from + 1 < corners.len() {
        let to = (from + WALL_CORNERS - 2).min(corners.len() - 1);
        let fan: Vec<DVec3> = std::iter::once(corners[0]).chain(corners[from..=to].iter().copied()).collect();
        fans.extend(Winding::of(&fan));
        from = to;
    }
    fans
}
