//! The sketch's Use tool: model edges, seams and other sketches' curves,
//! seen straight down the open sketch's plane and copied into it. What is
//! copied is positions, not references, so it does not follow the model.

use bevy::prelude::*;

use crate::prop::curve::Curve2;
use crate::prop::document::Pick;
use crate::prop::feature::Evaluated;
use crate::prop::plane::Plane;
use crate::prop::reference::{Element, GeomRef, Located};

/// Meters a projected piece must span to be kept: an edge along the plane's
/// normal lands on a point.
const LEAST_LENGTH: f32 = 1e-5;

/// How far from parallel two planes may be, as one minus the cosine between
/// their normals, for a circle on one to land as a circle on the other.
const PARALLEL: f32 = 1e-5;

#[derive(Clone, Debug, PartialEq)]
pub enum Used {
    /// A model edge or seam; a closed one does not repeat its first point.
    Polyline { points: Vec<Vec3>, closed: bool },
    Sketched { plane: Plane, curve: Curve2 },
}

impl Used {
    pub fn segments(&self) -> Vec<(Vec3, Vec3)> {
        match self {
            Used::Polyline { points, closed } => {
                let mut segments: Vec<(Vec3, Vec3)> = points.windows(2).map(|pair| (pair[0], pair[1])).collect();
                if let (true, Some(&first), Some(&last)) = (*closed && points.len() > 2, points.first(), points.last()) {
                    segments.push((last, first));
                }
                segments
            }
            Used::Sketched { plane, curve } => {
                curve.facets().windows(2).map(|pair| (plane.lift(pair[0]), plane.lift(pair[1]))).collect()
            }
        }
    }
}

/// `None` once `pick` no longer stands, or for something the tool does not copy.
pub fn used(evaluated: &Evaluated, pick: &Pick) -> Option<Used> {
    match pick {
        Pick::Geom(reference @ GeomRef { element: Element::Edge(_), .. }) => {
            evaluated.pickables.iter().find_map(|pickable| match pickable.at {
                Located::Edge(a, b) if pickable.reference == *reference => {
                    Some(Used::Polyline { points: vec![a, b], closed: false })
                }
                _ => None,
            })
        }
        Pick::Seam(name) => {
            let seam = evaluated.seams().iter().find(|seam| seam.name == *name)?;
            Some(Used::Polyline { points: seam.points.clone(), closed: seam.closed })
        }
        Pick::SketchCurve { sketch, entity } => {
            let placed = evaluated.sketches.iter().find(|placed| placed.id == *sketch)?;
            Some(Used::Sketched { plane: placed.plane, curve: placed.sketch.curve(*entity)? })
        }
        _ => None,
    }
}

/// Seen straight down `onto`'s normal. The projection is affine, so lines,
/// Béziers and NURBS keep their kind; an arc or circle does only between
/// parallel planes and is cut into lines otherwise.
pub fn project(used: &Used, onto: &Plane) -> Vec<Curve2> {
    let flat = |p: Vec3| onto.flatten(p);
    match used {
        Used::Polyline { points, closed } => {
            let mut landed: Vec<Vec2> = Vec::with_capacity(points.len() + 1);
            for point in points.iter().map(|p| flat(*p)) {
                if landed.last().is_none_or(|last| last.distance(point) >= LEAST_LENGTH) {
                    landed.push(point);
                }
            }
            let mut landed = one_line_if_straight(landed);
            if *closed && landed.len() > 2 && landed[0].distance(landed[landed.len() - 1]) >= LEAST_LENGTH {
                landed.push(landed[0]);
            }
            lines_through(&landed)
        }
        Used::Sketched { plane, curve } => {
            let lift = |p: Vec2| flat(plane.lift(p));
            let facing = plane.normal.dot(*onto.normal);
            let parallel = 1.0 - facing.abs() <= PARALLEL;
            let projected = match curve {
                Curve2::Line { a, b } => Some(Curve2::Line { a: lift(*a), b: lift(*b) }),
                Curve2::Bezier { points } => Some(Curve2::Bezier { points: points.iter().map(|p| lift(*p)).collect() }),
                Curve2::Nurbs { degree, points, weights, knots } => Some(Curve2::Nurbs {
                    degree: *degree,
                    points: points.iter().map(|p| lift(*p)).collect(),
                    weights: weights.clone(),
                    knots: knots.clone(),
                }),
                // Seen from the back, counter-clockwise is clockwise.
                Curve2::Arc { center, start, end, sweep } if parallel => Some(Curve2::Arc {
                    center: lift(*center),
                    start: lift(*start),
                    end: lift(*end),
                    sweep: sweep * facing.signum(),
                }),
                Curve2::Circle { center, radius } if parallel => Some(Curve2::Circle { center: lift(*center), radius: *radius }),
                Curve2::Arc { .. } | Curve2::Circle { .. } => None,
            };
            match projected {
                Some(curve) if spans(&curve) => vec![curve],
                Some(_) => vec![],
                None => {
                    let facets: Vec<Vec2> = curve.facets().into_iter().map(lift).collect();
                    let mut landed: Vec<Vec2> = Vec::with_capacity(facets.len());
                    for point in facets {
                        if landed.last().is_none_or(|last| last.distance(point) >= LEAST_LENGTH) {
                            landed.push(point);
                        }
                    }
                    lines_through(&one_line_if_straight(landed))
                }
            }
        }
    }
}

/// So a loop seen edge-on is one line, not pieces running out and back over it.
fn one_line_if_straight(points: Vec<Vec2>) -> Vec<Vec2> {
    let Some(&first) = points.first() else { return points };
    let farthest_from = |from: Vec2| points.iter().copied().max_by(|p, q| p.distance(from).total_cmp(&q.distance(from)));
    let (Some(a), true) = (farthest_from(first), points.len() > 2) else { return points };
    let Some(b) = farthest_from(a) else { return points };
    let Some(along) = (b - a).try_normalize() else { return points };
    let straight = points.iter().all(|p| (*p - a).perp_dot(along).abs() < LEAST_LENGTH);
    match straight {
        true => vec![a, b],
        false => points,
    }
}

fn lines_through(points: &[Vec2]) -> Vec<Curve2> {
    points.windows(2).map(|pair| Curve2::Line { a: pair[0], b: pair[1] }).collect()
}

fn spans(curve: &Curve2) -> bool {
    match curve {
        Curve2::Circle { radius, .. } => *radius >= LEAST_LENGTH,
        _ => {
            let facets = curve.facets();
            facets.windows(2).map(|pair| pair[0].distance(pair[1])).sum::<f32>() >= LEAST_LENGTH
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prop::document::PropDoc;
    use crate::prop::feature::{evaluate, FeatureOp};
    use crate::prop::plane::OriginPlane;
    use crate::prop::profile::Placement;
    use crate::prop::sketch::{Sketch, SketchEntity};
    use crate::prop::solid::Shape;
    use crate::prop::surface::Surface;

    fn plane(origin: Vec3, x: Vec3, normal: Vec3) -> Plane {
        Plane { origin, x: Dir3::new(x).unwrap(), normal: Dir3::new(normal).unwrap() }
    }

    fn flat_xy() -> Plane {
        plane(Vec3::ZERO, Vec3::X, Vec3::Z)
    }

    /// Fails if a slanted edge keeps its height, or one along the normal is
    /// copied as a zero-length line.
    #[test]
    fn an_edge_lands_straight_down_the_normal() {
        let slanted = Used::Polyline { points: vec![Vec3::new(0.0, 0.0, 1.0), Vec3::new(1.0, 2.0, -3.0)], closed: false };
        assert_eq!(project(&slanted, &flat_xy()), vec![Curve2::Line { a: Vec2::ZERO, b: Vec2::new(1.0, 2.0) }]);

        let upright = Used::Polyline { points: vec![Vec3::new(0.5, 0.5, 0.0), Vec3::new(0.5, 0.5, 2.0)], closed: false };
        assert!(project(&upright, &flat_xy()).is_empty());
    }

    /// Fails if a loop seen edge-on is copied as pieces running back over
    /// each other.
    #[test]
    fn a_loop_seen_edge_on_is_one_line() {
        let rim: Vec<Vec3> = (0..24)
            .map(|i| {
                let angle = i as f32 / 24.0 * std::f32::consts::TAU;
                Vec3::new(angle.cos(), 0.5, angle.sin())
            })
            .collect();
        let lines = project(&Used::Polyline { points: rim, closed: true }, &flat_xy());
        let [Curve2::Line { a, b }] = &lines[..] else { panic!("one line, not {lines:?}") };
        assert!((a.distance(*b) - 2.0).abs() < 1e-5);
    }

    #[test]
    fn a_closed_seam_closes_its_chain() {
        let square = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]].map(|[x, y]| Vec3::new(x, y, 0.3));
        let lines = project(&Used::Polyline { points: square.to_vec(), closed: true }, &flat_xy());
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3], Curve2::Line { a: Vec2::new(0.0, 1.0), b: Vec2::ZERO });
    }

    /// Fails if a circle on a parallel plane is cut into lines, or one seen
    /// from the back keeps its turn.
    #[test]
    fn arcs_stay_arcs_between_parallel_planes() {
        let below = plane(Vec3::new(0.0, 0.0, -1.0), Vec3::X, Vec3::Z);
        let circle = Used::Sketched { plane: below, curve: Curve2::Circle { center: Vec2::new(0.2, 0.1), radius: 0.05 } };
        assert_eq!(project(&circle, &flat_xy()), vec![Curve2::Circle { center: Vec2::new(0.2, 0.1), radius: 0.05 }]);

        let arc = Curve2::Arc { center: Vec2::ZERO, start: Vec2::X, end: Vec2::Y, sweep: std::f32::consts::FRAC_PI_2 };
        let facing_away = plane(Vec3::ZERO, Vec3::X, Vec3::NEG_Z);
        let [Curve2::Arc { start, end, sweep, .. }] = &project(&Used::Sketched { plane: facing_away, curve: arc }, &flat_xy())[..]
        else {
            panic!("an arc between parallel planes stays one arc");
        };
        assert_eq!((*start, *end), (Vec2::X, Vec2::new(0.0, -1.0)));
        assert!(*sweep < 0.0, "seen from the back it turns the other way");
    }

    #[test]
    fn a_circle_seen_at_a_slant_is_cut_into_lines() {
        let tilted = plane(Vec3::ZERO, Vec3::X, Vec3::new(0.0, 1.0, 1.0));
        let circle = Used::Sketched { plane: tilted, curve: Curve2::Circle { center: Vec2::ZERO, radius: 1.0 } };
        let lines = project(&circle, &flat_xy());
        assert!(lines.len() > 8 && lines.iter().all(|line| matches!(line, Curve2::Line { .. })));
        let widest = lines.iter().map(|line| line.point(0.0).x.abs()).fold(0.0, f32::max);
        let tallest = lines.iter().map(|line| line.point(0.0).y.abs()).fold(0.0, f32::max);
        assert!((widest - 1.0).abs() < 1e-3 && (tallest - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-2, "{widest} {tallest}");
    }

    #[test]
    fn a_bezier_projects_by_its_points() {
        let tilted = plane(Vec3::ZERO, Vec3::X, Vec3::new(0.0, 1.0, 1.0));
        let points = vec![Vec2::ZERO, Vec2::new(0.5, 1.0), Vec2::new(1.0, 0.0)];
        let [Curve2::Bezier { points: landed }] =
            &project(&Used::Sketched { plane: tilted, curve: Curve2::Bezier { points: points.clone() } }, &flat_xy())[..]
        else {
            panic!("a Bézier stays one Bézier");
        };
        for (from, to) in points.iter().zip(landed) {
            assert!(flat_xy().flatten(tilted.lift(*from)).distance(*to) < 1e-6);
        }
    }

    /// Fails if a box's edges cannot be found from their picks, or a copied
    /// outline does not enclose a region in the sketch.
    #[test]
    fn a_boxs_outline_copies_into_a_closed_region() {
        let mut doc = PropDoc::new("test");
        doc.push(FeatureOp::Primitive {
            shape: Shape::Box { size: [0.2, 0.1, 0.3] },
            placement: Placement::default(),
            surface: Surface::default(),
        });
        let evaluated = evaluate(&doc.features);
        let onto = OriginPlane::Xz.plane();

        let mut sketch = Sketch::default();
        for pickable in &evaluated.pickables {
            let Located::Edge(..) = pickable.at else { continue };
            let pick = Pick::Geom(pickable.reference.clone());
            let used = used(&evaluated, &pick).expect("an edge on the box");
            sketch.add_curves(&project(&used, &onto));
        }
        let lines = sketch.entities.iter().filter(|entity| matches!(entity, SketchEntity::Line { .. })).count();
        assert_eq!(lines, 4, "the vertical edges land on points and the top and bottom on the same four lines");
        assert_eq!(sketch.points.len(), 4);
        let regions = crate::prop::region::arrange(&sketch).regions;
        assert_eq!(regions.len(), 1);
    }
}
