//! A finished bake: the tree, and for each cell the cells it sees.

use glam::{DVec3, Vec3};
use serde::{Deserialize, Serialize};

use crate::tree::IN_PLANE;
use crate::winding::{Plane, Winding};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch(i32);

impl Branch {
    pub const SOLID: Branch = Branch(-1);

    pub fn node(index: usize) -> Self {
        Branch(index as i32)
    }

    pub fn cell(index: u32) -> Self {
        Branch(-2 - index as i32)
    }

    pub fn as_node(self) -> Option<usize> {
        (self.0 >= 0).then_some(self.0 as usize)
    }

    pub fn as_cell(self) -> Option<u32> {
        (self.0 <= -2).then(|| (-2i32).wrapping_sub(self.0) as u32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub normal: Vec3,
    pub w: f32,
    /// The side `normal` points to.
    pub front: Branch,
    pub back: Branch,
}

impl Node {
    fn plane(&self) -> Plane {
        Plane { normal: self.normal.as_dvec3(), w: self.w as f64 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CellSet(Vec<u64>);

impl CellSet {
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|word| *word == 0)
    }

    pub fn contains(&self, cell: u32) -> bool {
        self.0.get(cell as usize / 64).is_some_and(|word| word >> (cell % 64) & 1 == 1)
    }

    pub fn len(&self) -> usize {
        self.0.iter().map(|word| word.count_ones() as usize).sum()
    }

    pub fn meets(&self, other: &CellSet) -> bool {
        self.0.iter().zip(&other.0).any(|(a, b)| a & b != 0)
    }

    pub fn join(&mut self, other: &CellSet) {
        self.add(&other.0);
    }

    /// Leaves only the cells also in `other`.
    pub fn keep(&mut self, other: &CellSet) {
        for (word, kept) in self.0.iter_mut().zip(&other.0) {
            *word &= kept;
        }
    }

    fn insert(&mut self, cell: u32) {
        self.0[cell as usize / 64] |= 1 << (cell % 64);
    }

    fn add(&mut self, row: &[u64]) {
        for (word, more) in self.0.iter_mut().zip(row) {
            *word |= more;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cells {
    nodes: Vec<Node>,
    root: Branch,
    count: u32,
    /// Per cell, [`Cells::words`] words: a bit for each cell it sees, itself included.
    sees: Vec<u64>,
}

impl Cells {
    pub(crate) fn new(nodes: Vec<Node>, root: Branch, count: u32, sees: Vec<u64>) -> Self {
        Self { nodes, root, count, sees }
    }

    #[cfg(test)]
    pub(crate) fn into_parts(self) -> (Vec<Node>, Branch, u32, Vec<u64>) {
        (self.nodes, self.root, self.count, self.sees)
    }

    pub(crate) fn words(count: u32) -> usize {
        (count as usize).div_ceil(64)
    }

    /// Whether a tree read from a file can be walked without looping or indexing past its end.
    pub fn is_sound(&self) -> bool {
        let leads = |from: Option<usize>, branch: Branch| match (branch.as_node(), branch.as_cell()) {
            (Some(node), _) => node < self.nodes.len() && from.is_none_or(|from| node > from),
            (_, Some(cell)) => cell < self.count,
            _ => true,
        };
        self.sees.len() as u64 == self.count as u64 * Self::words(self.count) as u64
            && leads(None, self.root)
            && self.nodes.iter().enumerate().all(|(index, node)| leads(Some(index), node.front) && leads(Some(index), node.back))
    }

    pub fn count(&self) -> u32 {
        self.count
    }

    pub fn none(&self) -> CellSet {
        CellSet(vec![0; Self::words(self.count)])
    }

    fn row(&self, cell: u32) -> &[u64] {
        let words = Self::words(self.count);
        &self.sees[cell as usize * words..][..words]
    }

    pub fn sees(&self, from: u32, to: u32) -> bool {
        self.row(from)[to as usize / 64] >> (to % 64) & 1 == 1
    }

    pub fn seen_from(&self, from: u32) -> usize {
        self.row(from).iter().map(|word| word.count_ones() as usize).sum()
    }

    /// `None` in solid.
    pub fn at(&self, point: Vec3) -> Option<u32> {
        let mut branch = self.root;
        while let Some(index) = branch.as_node() {
            let node = &self.nodes[index];
            branch = if node.normal.dot(point) >= node.w { node.front } else { node.back };
        }
        branch.as_cell()
    }

    pub fn in_box(&self, center: Vec3, half: Vec3) -> CellSet {
        let mut found = self.none();
        let mut waiting = vec![self.root];
        while let Some(branch) = waiting.pop() {
            if let Some(cell) = branch.as_cell() {
                found.insert(cell);
            }
            let Some(node) = branch.as_node().map(|index| &self.nodes[index]) else { continue };
            let (distance, reach) = (node.normal.dot(center) - node.w, node.normal.abs().dot(half));
            if distance >= -reach {
                waiting.push(node.front);
            }
            if distance <= reach {
                waiting.push(node.back);
            }
        }
        found
    }

    /// A wall lying in a node's plane is only in the cells on the side it faces.
    pub fn on_wall(&self, corners: &[Vec3], normal: Vec3) -> CellSet {
        let mut found = self.none();
        for i in 1..corners.len().saturating_sub(1) {
            let triangle = [corners[0], corners[i], corners[i + 1]].map(|corner| corner.as_dvec3());
            if let Some(winding) = Winding::of(&triangle) {
                self.sift(self.root, winding, normal.as_dvec3(), &mut found);
            }
        }
        found
    }

    fn sift(&self, branch: Branch, winding: Winding, normal: DVec3, found: &mut CellSet) {
        if let Some(cell) = branch.as_cell() {
            found.insert(cell);
        }
        let Some(node) = branch.as_node().map(|index| &self.nodes[index]) else { return };
        let plane = node.plane();
        let (low, high) = winding.extent(&plane);
        match (low < -2.0 * IN_PLANE, high > 2.0 * IN_PLANE) {
            (false, false) => self.sift(if plane.normal.dot(normal) >= 0.0 { node.front } else { node.back }, winding, normal, found),
            (false, true) => self.sift(node.front, winding, normal, found),
            (true, false) => self.sift(node.back, winding, normal, found),
            (true, true) => {
                if let Some(piece) = winding.in_front(&plane) {
                    self.sift(node.front, piece, normal, found);
                }
                if let Some(piece) = winding.in_front(&plane.flipped()) {
                    self.sift(node.back, piece, normal, found);
                }
            }
        }
    }

    pub fn seeing(&self, cells: &CellSet) -> CellSet {
        let mut found = self.none();
        // Sight goes both ways, so each occupied cell contributes its row.
        for (index, &word) in cells.0.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let cell = index as u32 * 64 + bits.trailing_zeros();
                if cell >= self.count {
                    return found;
                }
                found.add(self.row(cell));
                bits &= bits - 1;
            }
        }
        found
    }
}

#[test]
fn seeing_combines_sparse_rows_across_word_boundaries() {
    let count = 193;
    let mut rows = vec![0; count as usize * Cells::words(count)];
    for cell in 0..count {
        rows[cell as usize * Cells::words(count) + cell as usize / 64] |= 1 << (cell % 64);
    }
    let cells = Cells::new(vec![], Branch::SOLID, count, rows);
    let mut occupied = cells.none();
    assert!(cells.seeing(&occupied).is_empty());
    for cell in [0, 63, 64, 65, 192] {
        occupied.insert(cell);
    }
    assert_eq!(cells.seeing(&occupied), occupied);
}
