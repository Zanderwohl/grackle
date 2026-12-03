//! What a feature's bodies are once it has run: flush faces it joined made
//! one face, and each connected piece of solid its own body. Runs on every
//! body a feature makes, so a union, a mirror onto itself and a pattern all
//! answer the same way.

use bevy::prelude::*;

use crate::common::csg;
use crate::prop::box_grid::BoxGrid;
use crate::prop::seam::FaceTable;
use crate::prop::solid::{Polygon, Solid, NO_FACE};

/// Meters a corner may sit off another polygon's edge and still touch it.
const TOUCH: f32 = 1e-5;
/// Two faces' planes agree when their normals' dot is past this and their
/// offsets are within [`TOUCH`].
const SAME_NORMAL: f32 = 1.0 - 1e-5;
/// Cubic meters. A piece smaller than this is a kernel sliver, kept with the
/// largest piece rather than made a body.
const SLIVER: f32 = 1e-12;

/// Faces from different generators, or different copies of one, that lie in
/// one plane with one surface and share an edge become one face, named by
/// the tag interned first. Two faces of one generator stay apart: an extrude
/// of two collinear lines keeps a face per line.
pub fn merge_flush_faces(solid: Solid, faces: &mut FaceTable) -> Solid {
    let polygons = solid.polygons();
    let mut tags: Vec<u32> = polygons.iter().map(|polygon| polygon.surface.tag).filter(|&tag| tag != NO_FACE).collect();
    tags.sort_unstable();
    tags.dedup();
    let flat: Vec<(u32, csg::Plane, Vec<usize>)> = tags
        .iter()
        .filter_map(|&tag| {
            let members: Vec<usize> = (0..polygons.len()).filter(|&i| polygons[i].surface.tag == tag).collect();
            let plane = polygons[members[0]].plane;
            let surface = polygons[members[0]].surface.surface;
            members
                .iter()
                .all(|&i| same_plane(&polygons[i].plane, &plane) && polygons[i].surface.surface == surface)
                .then_some((tag, plane, members))
        })
        .collect();

    let mut parent: Vec<usize> = (0..flat.len()).collect();
    for a in 0..flat.len() {
        for b in a + 1..flat.len() {
            let (tag_a, plane_a, members_a) = &flat[a];
            let (tag_b, plane_b, members_b) = &flat[b];
            if !same_plane(plane_a, plane_b) || polygons[members_a[0]].surface.surface != polygons[members_b[0]].surface.surface {
                continue;
            }
            let (Some(name_a), Some(name_b)) = (faces.name(*tag_a), faces.name(*tag_b)) else { continue };
            if name_a.source == name_b.source {
                continue;
            }
            let adjacent = members_a.iter().any(|&i| members_b.iter().any(|&j| share_an_edge(&polygons[i], &polygons[j])));
            if adjacent {
                let (ra, rb) = (root(&mut parent, a), root(&mut parent, b));
                parent[ra.max(rb)] = ra.min(rb);
            }
        }
    }
    // `flat` is sorted by tag, so a group's root is its smallest tag.
    let mut renamed: Vec<(u32, u32)> = Vec::new();
    for i in 0..flat.len() {
        let r = root(&mut parent, i);
        if r != i {
            renamed.push((flat[i].0, flat[r].0));
            faces.absorb(flat[i].0, flat[r].0);
        }
    }
    if renamed.is_empty() {
        return solid;
    }
    solid.retagged(|tag| renamed.iter().find(|(from, _)| *from == tag).map_or(tag, |(_, to)| *to))
}

/// The solid's connected pieces, in the order of their first polygons. A
/// closed hollow inside a piece (an inside-out shell) stays with the
/// smallest piece whose box holds it.
pub fn pieces(solid: Solid) -> Vec<Solid> {
    let polygons = solid.polygons();
    if polygons.len() < 2 {
        return vec![solid];
    }
    let reach = Vec3::splat(TOUCH);
    let boxes: Vec<(Vec3, Vec3)> = polygons.iter().map(|polygon| bounds(&polygon.vertices)).map(|(lo, hi)| (lo - reach, hi + reach)).collect();
    let grid = BoxGrid::new(&boxes);
    let mut parent: Vec<usize> = (0..polygons.len()).collect();
    for i in 0..polygons.len() {
        for j in grid.near_box(boxes[i].0, boxes[i].1) {
            if j <= i || root(&mut parent, i) == root(&mut parent, j) {
                continue;
            }
            if overlaps(&boxes[i], &boxes[j]) && touch(&polygons[i], &polygons[j]) {
                let (ri, rj) = (root(&mut parent, i), root(&mut parent, j));
                parent[ri.max(rj)] = ri.min(rj);
            }
        }
    }
    let mut groups: Vec<(usize, Vec<Polygon>)> = Vec::new();
    for (i, polygon) in polygons.iter().enumerate() {
        let r = root(&mut parent, i);
        match groups.iter_mut().find(|(at, _)| *at == r) {
            Some((_, members)) => members.push(polygon.clone()),
            None => groups.push((r, vec![polygon.clone()])),
        }
    }
    if groups.len() == 1 {
        return vec![solid];
    }

    let shells: Vec<(f32, (Vec3, Vec3), Vec<Polygon>)> = groups
        .into_iter()
        .map(|(_, members)| {
            let volume = csg::signed_volume_x6(&members) / 6.0;
            let span = members.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), polygon| {
                let (a, b) = bounds(&polygon.vertices);
                (lo.min(a), hi.max(b))
            });
            (volume, span, members)
        })
        .collect();
    let largest = (0..shells.len()).max_by(|&a, &b| shells[a].0.total_cmp(&shells[b].0)).expect("two or more shells");
    let solid_ones: Vec<usize> = (0..shells.len()).filter(|&i| shells[i].0 > SLIVER).collect();
    if solid_ones.len() < 2 {
        return vec![solid];
    }
    let mut made: Vec<Vec<Polygon>> = vec![Vec::new(); shells.len()];
    for (i, (volume, span, members)) in shells.iter().enumerate() {
        let home = match *volume > SLIVER {
            true => i,
            false if *volume < -SLIVER => solid_ones
                .iter()
                .copied()
                .filter(|&j| holds(&shells[j].1, span))
                .min_by(|&a, &b| shells[a].0.total_cmp(&shells[b].0))
                .unwrap_or(largest),
            false => largest,
        };
        made[home].extend(members.iter().cloned());
    }
    made.into_iter().filter(|members| !members.is_empty()).map(Solid::from_polygons).collect()
}

fn same_plane(a: &csg::Plane, b: &csg::Plane) -> bool {
    a.normal.dot(b.normal) > SAME_NORMAL && (a.w - b.w).abs() < TOUCH
}

/// An edge of one runs along an edge of the other, the opposite way, for
/// more than [`TOUCH`].
fn share_an_edge(a: &Polygon, b: &Polygon) -> bool {
    let edges = |polygon: &Polygon| {
        let v = polygon.vertices.clone();
        (0..v.len()).map(move |i| (v[i], v[(i + 1) % v.len()])).collect::<Vec<_>>()
    };
    let other = edges(b);
    edges(a).into_iter().any(|(p, q)| {
        let length = p.distance(q);
        if length < TOUCH {
            return false;
        }
        let along = (q - p) / length;
        other.iter().any(|&(r, s)| {
            let off = |x: Vec3| (x - p - along * (x - p).dot(along)).length();
            if off(r) > TOUCH || off(s) > TOUCH || (s - r).dot(along) >= 0.0 {
                return false;
            }
            let (u, w) = ((r - p).dot(along), (s - p).dot(along));
            u.max(w).min(length) - u.min(w).max(0.0) > TOUCH
        })
    })
}

/// A corner of either lies on an edge of the other.
fn touch(a: &Polygon, b: &Polygon) -> bool {
    let on_an_edge = |point: Vec3, polygon: &Polygon| {
        let v = &polygon.vertices;
        (0..v.len()).any(|i| crate::prop::seam::distance_to_segment(point, v[i], v[(i + 1) % v.len()]) < TOUCH)
    };
    a.vertices.iter().any(|&p| on_an_edge(p, b)) || b.vertices.iter().any(|&p| on_an_edge(p, a))
}

fn bounds(points: &[Vec3]) -> (Vec3, Vec3) {
    points.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(*p), hi.max(*p)))
}

fn overlaps(a: &(Vec3, Vec3), b: &(Vec3, Vec3)) -> bool {
    a.0.cmple(b.1).all() && b.0.cmple(a.1).all()
}

fn holds(outer: &(Vec3, Vec3), inner: &(Vec3, Vec3)) -> bool {
    let reach = Vec3::splat(TOUCH);
    (outer.0 - reach).cmple(inner.0).all() && inner.1.cmple(outer.1 + reach).all()
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}
