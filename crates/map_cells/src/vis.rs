//! Which cells see which, by the search Quake's `vis` makes.
//!
//! A sight line leaves its cell through a portal and crosses a chain of them. From each portal the
//! chains are walked depth first. Each next portal is cut to the part that some line through both
//! the first portal and the previous one reaches ([`separate`]), and a chain ends when nothing of
//! its next portal is left.

use crate::cells::{Cells, Node};
use crate::tree::{Opening, Tree};
use crate::winding::{Plane, Winding, ON};

/// Portals one search may visit. One that needs more gives up, and its portal is taken to see all
/// it might.
const MOST_STEPS: usize = 4_000_000;

/// Meters. A shorter edge's direction is mostly rounding error.
const SHORTEST_EDGE: f64 = 1.0e-6;

/// An opening, crossed one way.
struct Portal {
    into: u32,
    /// Facing `into`.
    plane: Plane,
    winding: Winding,
}

/// A bit per portal.
type Set = Vec<u64>;

fn has(set: &Set, index: u32) -> bool {
    set[index as usize / 64] >> (index % 64) & 1 == 1
}

fn add(set: &mut Set, index: u32) {
    set[index as usize / 64] |= 1 << (index % 64);
}

pub struct Found {
    portal: u32,
    sees: Set,
    gave_up: bool,
}

pub struct Search {
    nodes: Vec<Node>,
    root: crate::cells::Branch,
    cells: u32,
    portals: Vec<Portal>,
    /// The portals leading out of each cell.
    exits: Vec<Vec<u32>>,
    /// What each portal might see, from [`Search::flood`].
    might: Vec<Set>,
    done: Vec<Option<Set>>,
    /// Fewest possibilities first, since a finished search shortens the later ones that reach it.
    order: Vec<u32>,
    next: usize,
    finished: usize,
    /// Searches that hit [`MOST_STEPS`].
    pub gave_up: usize,
}

impl Search {
    pub fn new(tree: Tree) -> Self {
        let mut portals = Vec::with_capacity(tree.openings.len() * 2);
        let mut exits = vec![Vec::new(); tree.cells as usize];
        for Opening { back, front, plane, winding } in tree.openings {
            for (from, into, plane) in [(back, front, plane), (front, back, plane.flipped())] {
                exits[from as usize].push(portals.len() as u32);
                portals.push(Portal { into, plane, winding });
            }
        }
        let mut search = Self {
            nodes: tree.nodes,
            root: tree.root,
            cells: tree.cells,
            exits,
            might: Vec::new(),
            done: portals.iter().map(|_| None).collect(),
            order: Vec::new(),
            next: 0,
            finished: 0,
            gave_up: 0,
            portals,
        };
        search.might = (0..search.portals.len()).map(|portal| search.flood(portal)).collect();
        search.order = (0..search.portals.len() as u32).collect();
        let count = |set: &Set| set.iter().map(|word| word.count_ones()).sum::<u32>();
        search.order.sort_by_key(|portal| count(&search.might[*portal as usize]));
        search
    }

    pub fn cells(&self) -> u32 {
        self.cells
    }

    pub fn portals(&self) -> usize {
        self.portals.len()
    }

    pub fn finished(&self) -> usize {
        self.finished
    }

    pub fn is_done(&self) -> bool {
        self.finished == self.portals.len()
    }

    /// Each portal taken must be given to [`Search::search`], on any thread, and the result to
    /// [`Search::land`].
    pub fn take(&mut self, most: usize) -> Vec<u32> {
        let to = (self.next + most).min(self.order.len());
        let taken = self.order[self.next..to].to_vec();
        self.next = to;
        taken
    }

    pub fn land(&mut self, found: Found) {
        self.gave_up += usize::from(found.gave_up);
        self.finished += 1;
        self.done[found.portal as usize] = Some(found.sees);
    }

    fn nothing(&self) -> Set {
        vec![0; self.portals.len().div_ceil(64)]
    }

    /// Every portal reached from `from` through portals that are partly in front of it and have it
    /// partly behind them, as any portal crossed after `from` must.
    fn flood(&self, from: usize) -> Set {
        let base = &self.portals[from];
        let mut reached = self.nothing();
        let mut waiting = vec![base.into];
        let mut entered = vec![false; self.cells as usize];
        entered[base.into as usize] = true;
        while let Some(cell) = waiting.pop() {
            for &exit in &self.exits[cell as usize] {
                let portal = &self.portals[exit as usize];
                if portal.winding.extent(&base.plane).1 <= ON || base.winding.extent(&portal.plane).0 >= -ON {
                    continue;
                }
                add(&mut reached, exit);
                if !std::mem::replace(&mut entered[portal.into as usize], true) {
                    waiting.push(portal.into);
                }
            }
        }
        reached
    }

    pub fn search(&self, portal: u32) -> Found {
        let base = &self.portals[portal as usize];
        let mut walk = Walk { search: self, base, sees: self.nothing(), on_the_way: vec![false; self.cells as usize], levels: Vec::new(), steps: 0 };
        walk.follow(base.into, 0, &self.might[portal as usize], &base.winding, None);
        let gave_up = walk.steps > MOST_STEPS;
        Found { portal, sees: if gave_up { self.might[portal as usize].clone() } else { walk.sees }, gave_up }
    }

    pub fn finish(self) -> Cells {
        let words = Cells::words(self.cells);
        let mut sees = vec![0u64; words * self.cells as usize];
        for (cell, exits) in self.exits.iter().enumerate() {
            let row = &mut sees[cell * words..][..words];
            let mut mark = |cell: u32| row[cell as usize / 64] |= 1 << (cell % 64);
            mark(cell as u32);
            for exit in exits {
                mark(self.portals[*exit as usize].into);
                let seen = self.done[*exit as usize].as_ref().unwrap_or(&self.might[*exit as usize]);
                (0..self.portals.len() as u32).filter(|portal| has(seen, *portal)).for_each(|portal| mark(self.portals[portal as usize].into));
            }
        }
        // Each direction is searched separately and finds every real sight line, so one found in
        // only one direction is not real.
        let one_way = sees.clone();
        let both = |a: usize, b: usize| one_way[b * words + a / 64] >> (a % 64) & 1 == 1;
        for a in 0..self.cells as usize {
            for b in 0..self.cells as usize {
                if !both(a, b) {
                    sees[a * words + b / 64] &= !(1 << (b % 64));
                }
            }
        }
        Cells::new(self.nodes, self.root, self.cells, sees)
    }
}

struct Walk<'a> {
    search: &'a Search,
    base: &'a Portal,
    sees: Set,
    /// Cells in the chain so far. A line crosses a convex cell once.
    on_the_way: Vec<bool>,
    /// A set per depth, reused so that a step allocates nothing.
    levels: Vec<Set>,
    steps: usize,
}

impl Walk<'_> {
    /// `source` is what is left of the first portal and `pass` what is left of the last one crossed,
    /// `None` while that is the first.
    fn follow(&mut self, cell: u32, depth: usize, might: &Set, source: &Winding, pass: Option<&Winding>) {
        let search = self.search;
        self.on_the_way[cell as usize] = true;
        if self.levels.len() == depth {
            self.levels.push(search.nothing());
        }
        for &exit in &search.exits[cell as usize] {
            let portal = &search.portals[exit as usize];
            if !has(might, exit) || self.on_the_way[portal.into as usize] {
                continue;
            }
            self.steps += 1;
            if self.steps > MOST_STEPS {
                break;
            }
            let mut left = std::mem::take(&mut self.levels[depth]);
            let beyond = search.done[exit as usize].as_ref().unwrap_or(&search.might[exit as usize]);
            let mut more = !has(&self.sees, exit);
            for (word, left) in left.iter_mut().enumerate() {
                *left = might[word] & beyond[word];
                more |= *left & !self.sees[word] != 0;
            }
            // Without `more`, the portal is already seen and nothing beyond it is new.
            if more && let Some((source, target)) = self.cut(portal, source, pass) {
                add(&mut self.sees, exit);
                self.follow(portal.into, depth + 1, &left, &source, Some(&target));
            }
            self.levels[depth] = left;
        }
        self.on_the_way[cell as usize] = false;
    }

    /// What is left of the first portal and of `portal` for lines through both and `pass`.
    fn cut(&self, portal: &Portal, source: &Winding, pass: Option<&Winding>) -> Option<(Winding, Winding)> {
        let target = portal.winding.in_front(&self.base.plane)?;
        let source = source.in_front(&portal.plane.flipped())?;
        let Some(pass) = pass else { return Some((source, target)) };
        let target = separate(&source, pass, target, false)?;
        let target = separate(pass, &source, target, true)?;
        Some((source, target))
    }
}

/// Cuts `target` by every plane through an edge of `a` and a corner of `b` that has `a` on one side
/// and `b` on the other, which bound the lines through both. `target` is beyond `pass`, so it keeps
/// the side `pass` is on: `b`'s, or `a`'s when `swapped`.
fn separate(a: &Winding, b: &Winding, mut target: Winding, swapped: bool) -> Option<Winding> {
    let corners = a.points();
    for (i, &from) in corners.iter().enumerate() {
        let to = corners[(i + 1) % corners.len()];
        let edge = to - from;
        if edge.length_squared() < SHORTEST_EDGE * SHORTEST_EDGE {
            continue;
        }
        for &corner in b.points() {
            let normal = edge.cross(corner - from);
            let length = normal.length();
            if length < SHORTEST_EDGE * edge.length() {
                continue;
            }
            let normal = normal / length;
            let plane = Plane { normal, w: normal.dot(corner) };
            // The edge lies in the plane, so a convex `a` is wholly on one side of it or crosses it.
            let (low, high) = a.extent(&plane);
            let plane = match (low < -ON, high > ON) {
                (true, false) => plane,
                (false, true) => plane.flipped(),
                _ => continue,
            };
            // `a` is behind the plane now.
            let (low, high) = b.extent(&plane);
            if low < -ON || high <= ON {
                continue;
            }
            target = target.in_front(&if swapped { plane.flipped() } else { plane })?;
        }
    }
    Some(target)
}

#[cfg(test)]
mod tests;
