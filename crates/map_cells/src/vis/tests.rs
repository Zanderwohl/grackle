use glam::Vec3;

use super::*;
use crate::tree::{build, Wall};

/// Boxes of air, none overlapping, open to each other where they touch.
struct Map {
    rooms: Vec<(Vec3, Vec3)>,
}

impl Map {
    fn is_air(&self, p: Vec3) -> bool {
        self.rooms.iter().any(|(min, max)| p.cmpge(*min).all() && p.cmple(*max).all())
    }

    /// The boundary of the union, in half-meter squares.
    fn walls(&self) -> Vec<Wall> {
        const STEP: f32 = 0.5;
        let mut walls = Vec::new();
        for (min, max) in &self.rooms {
            for axis in 0..3 {
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                for (at, normal) in [(min[axis], 1.0), (max[axis], -1.0)] {
                    let count = |k: usize| ((max[k] - min[k]) / STEP).round() as i32;
                    for i in 0..count(u) {
                        for j in 0..count(v) {
                            let corner = |a: i32, b: i32| {
                                let mut p = Vec3::ZERO;
                                (p[axis], p[u], p[v]) = (at, min[u] + a as f32 * STEP, min[v] + b as f32 * STEP);
                                p
                            };
                            let mut behind = (corner(i, j) + corner(i + 1, j + 1)) / 2.0;
                            behind[axis] -= normal * 0.01;
                            if self.is_air(behind) {
                                continue;
                            }
                            let mut facing = Vec3::ZERO;
                            facing[axis] = normal;
                            walls.push(Wall { corners: vec![corner(i, j), corner(i + 1, j), corner(i + 1, j + 1), corner(i, j + 1)], normal: facing });
                        }
                    }
                }
            }
        }
        walls
    }

    fn cells(&self) -> Cells {
        let tree = build(&self.walls(), &|p| self.is_air(p));
        let mut search = Search::new(tree);
        while !search.is_done() {
            for portal in search.take(1) {
                let found = search.search(portal);
                search.land(found);
            }
        }
        search.finish()
    }

    fn is_clear(&self, a: Vec3, b: Vec3) -> bool {
        let steps = (a.distance(b) / 0.02).ceil() as i32;
        (0..=steps).all(|i| self.is_air(a.lerp(b, i as f32 / steps as f32)))
    }
}

fn room(min: [f32; 3], max: [f32; 3]) -> (Vec3, Vec3) {
    (Vec3::from(min), Vec3::from(max))
}

/// Two rooms joined by a passage that turns twice.
fn dog_leg() -> Map {
    Map {
        rooms: vec![
            room([0.0, 0.0, 0.0], [6.0, 3.0, 6.0]),
            room([6.0, 0.0, 2.0], [10.0, 3.0, 4.0]),
            room([8.0, 0.0, 4.0], [10.0, 3.0, 14.0]),
            room([10.0, 0.0, 12.0], [16.0, 3.0, 14.0]),
            room([16.0, 0.0, 10.0], [22.0, 3.0, 16.0]),
        ],
    }
}

#[test]
fn a_room_round_two_corners_is_not_seen() {
    let map = dog_leg();
    let cells = map.cells();
    let at = |x: f32, z: f32| cells.at(Vec3::new(x, 1.5, z)).expect("in the air");
    let (first, last) = (at(1.0, 1.0), at(20.0, 15.0));
    assert!(!cells.sees(first, last));
    assert!(cells.sees(first, at(7.0, 3.0)), "the passage out of the room is seen from it");
    assert!(cells.sees(at(9.0, 5.0), at(9.0, 13.0)), "a passage is seen along its length");
    assert_eq!(cells.at(Vec3::new(3.0, 1.5, 9.0)), None, "solid is no cell");
}

#[test]
fn no_clear_line_joins_two_cells_said_not_to_see_each_other() {
    let map = dog_leg();
    let cells = map.cells();
    let mut seed = 1u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    let points: Vec<Vec3> = std::iter::repeat_with(|| Vec3::new(next() * 22.0, next() * 3.0, next() * 16.0)).filter(|p| map.is_air(*p)).take(250).collect();
    for a in &points {
        for b in &points {
            let (from, to) = (cells.at(*a).unwrap(), cells.at(*b).unwrap());
            assert!(cells.sees(from, to) || !map.is_clear(*a, *b), "{a} sees {b}, but cell {from} does not see {to}");
        }
    }
}

/// Breaks if a tree from a file could make a walk loop or index past its end.
#[test]
fn a_damaged_tree_is_not_sound() {
    let cells = dog_leg().cells();
    assert!(cells.is_sound());
    let (mut nodes, root, count, sees) = cells.into_parts();
    nodes[1].front = crate::cells::Branch::node(0);
    assert!(!Cells::new(nodes.clone(), root, count, sees.clone()).is_sound(), "a loop");
    nodes[1].front = crate::cells::Branch::cell(count);
    assert!(!Cells::new(nodes, root, count, sees.clone()).is_sound(), "a cell that is not there");
    assert!(!Cells::new(Vec::new(), root, count, sees).is_sound(), "a node that is not there");
}
