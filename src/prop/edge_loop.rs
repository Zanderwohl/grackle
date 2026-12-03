//! The boundary loop of a face through one of its edges, found from the
//! seams: every edge between two faces is a seam, offered or not, so the
//! seams naming a face are its whole boundary.

use bevy::prelude::*;

use crate::prop::document::Pick;
use crate::prop::feature::Evaluated;
use crate::prop::reference::{Element, GeomRef, Located};
use crate::prop::seam::{distance_to_segment, Seam, JOIN};

/// Meters two seams' ends may be apart and still meet at a corner.
const MEETS: f32 = 1e-3;

/// Which of the faces an edge borders to go round.
#[derive(Clone, Copy, Debug)]
pub enum Beside<'a> {
    /// This face if the edge borders it, else the first it borders.
    Toward(Option<&'a GeomRef>),
    /// The first face the edge borders that is not this one.
    AwayFrom(&'a GeomRef),
}

#[derive(Clone, Debug, PartialEq)]
pub struct FaceLoop {
    pub face: GeomRef,
    /// The edge first, the rest in order along the loop from it, so a path
    /// slot can take them one by one.
    pub picks: Vec<Pick>,
}

/// Every edge round a face beside `edge`. `None` when `edge` is not an edge
/// on a body.
pub fn face_loop(evaluated: &Evaluated, edge: &Pick, beside: Beside) -> Option<FaceLoop> {
    let seams = evaluated.seams();
    let start: Vec<usize> = match edge {
        Pick::Seam(name) => seams.iter().position(|seam| seam.name == *name).into_iter().collect(),
        Pick::Geom(reference @ GeomRef { element: Element::Edge(_), .. }) => {
            let (body, a, b) = evaluated.pickables.iter().find_map(|pickable| match pickable.at {
                Located::Edge(a, b) if pickable.reference == *reference => Some((pickable.body, a, b)),
                _ => None,
            })?;
            let on_edge = |seam: &Seam| {
                seam.body == body && seam.segments().any(|(p, q)| distance_to_segment(p.lerp(q, 0.5), a, b) < JOIN)
            };
            (0..seams.len()).filter(|&i| on_edge(&seams[i])).collect()
        }
        _ => return None,
    };
    let &first = start.first()?;
    let borders = |i: usize, face: &GeomRef| seams[i].name.faces.contains(face);
    let mut faces = start.iter().flat_map(|&i| &seams[i].name.faces);
    let face = match beside {
        Beside::Toward(Some(face)) if start.iter().any(|&i| borders(i, face)) => face.clone(),
        Beside::Toward(_) => seams[first].name.faces[0].clone(),
        Beside::AwayFrom(not) => faces.find(|face| *face != not)?.clone(),
    };
    let body = seams[first].body;
    let round: Vec<usize> = (0..seams.len()).filter(|&i| seams[i].body == body && borders(i, &face)).collect();

    // Breadth first from the clicked seams: on a loop each seam found meets
    // an end of what was found before it.
    let mut found: Vec<usize> = start.iter().copied().filter(|i| round.contains(i)).collect();
    let mut next = 0;
    while next < found.len() {
        let from = &seams[found[next]];
        next += 1;
        for &i in &round {
            if !found.contains(&i) && meet(from, &seams[i]) {
                found.push(i);
            }
        }
    }

    let mut picks = vec![edge.clone()];
    for i in found {
        for pick in picks_for(evaluated, &seams[i]) {
            if !picks.contains(&pick) {
                picks.push(pick);
            }
        }
    }
    Some(FaceLoop { face, picks })
}

fn ends(seam: &Seam) -> Option<[Vec3; 2]> {
    match seam.closed {
        true => None,
        false => Some([*seam.points.first()?, *seam.points.last()?]),
    }
}

fn meet(a: &Seam, b: &Seam) -> bool {
    let (Some(a), Some(b)) = (ends(a), ends(b)) else { return false };
    a.iter().any(|p| b.iter().any(|q| p.distance(*q) < MEETS))
}

/// What picks a seam: itself where offered, else the generator edges it
/// lies on, which keep their names.
fn picks_for(evaluated: &Evaluated, seam: &Seam) -> Vec<Pick> {
    if seam.offered {
        return vec![Pick::Seam(seam.name.clone())];
    }
    evaluated
        .pickables
        .iter()
        .filter(|pickable| pickable.body == seam.body && !evaluated.replaced(&pickable.reference))
        .filter_map(|pickable| match pickable.at {
            Located::Edge(a, b) => seam
                .segments()
                .any(|(p, q)| distance_to_segment(p.lerp(q, 0.5), a, b) < JOIN)
                .then(|| Pick::Geom(pickable.reference.clone())),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prop::document::PropDoc;
    use crate::prop::feature::{evaluate, BodyRef, FeatureOp, PropFeatureId};
    use crate::prop::profile::Placement;
    use crate::prop::refs::Resolve;
    use crate::prop::slot::chained;
    use crate::prop::solid::Shape;
    use crate::prop::surface::Surface;

    fn cube(at: Vec3, size: f32) -> FeatureOp {
        FeatureOp::Primitive {
            shape: Shape::Box { size: [size; 3] },
            placement: Placement::at(at.x, at.y, at.z),
            surface: Surface::default(),
        }
    }

    fn edge_of(evaluated: &Evaluated, feature: u32) -> Pick {
        let pickable = evaluated
            .pickables
            .iter()
            .find(|p| p.reference.source.feature == PropFeatureId(feature) && matches!(p.at, Located::Edge(..)))
            .expect("an edge");
        Pick::Geom(pickable.reference.clone())
    }

    /// The loop's curves join end to end and close.
    fn closes(picks: &[Pick], evaluated: &Evaluated) -> bool {
        let Some(curves) = chained(picks, evaluated) else { return false };
        let scope = evaluated.scope();
        let resolved: Vec<_> = curves.iter().map(|c| c.resolve(&scope).expect("resolves")).collect();
        let ends = |i: usize| (resolved[i].start(), resolved[i].end());
        let (first, last) = (ends(0), ends(resolved.len() - 1));
        [first.0, first.1].iter().any(|p| [last.0, last.1].iter().any(|q| p.distance(*q) < MEETS))
    }

    #[test]
    fn a_cube_edge_loops_round_one_of_its_faces() {
        let mut doc = PropDoc::new("test");
        doc.push(cube(Vec3::ZERO, 0.1));
        let evaluated = evaluate(&doc.features);
        let edge = edge_of(&evaluated, 0);
        let picks = face_loop(&evaluated, &edge, Beside::Toward(None)).expect("a loop").picks;
        assert_eq!(picks.len(), 4, "{picks:?}");
        assert_eq!(picks[0], edge);
        assert!(closes(&picks, &evaluated), "{picks:?}");
    }

    #[test]
    fn the_face_beside_decides_which_loop() {
        let mut doc = PropDoc::new("test");
        doc.push(cube(Vec3::ZERO, 0.1));
        let evaluated = evaluate(&doc.features);
        let edge = edge_of(&evaluated, 0);
        let Pick::Geom(reference) = &edge else { unreachable!() };
        let Located::Edge(a, b) = evaluated.locate(reference).expect("located") else { panic!() };
        let faces = evaluated
            .seams()
            .iter()
            .find(|seam| seam.segments().any(|(p, q)| distance_to_segment(p.lerp(q, 0.5), a, b) < JOIN))
            .expect("a seam under the edge")
            .name
            .faces
            .clone();
        let one = face_loop(&evaluated, &edge, Beside::Toward(Some(&faces[0]))).expect("a loop");
        let other = face_loop(&evaluated, &edge, Beside::AwayFrom(&one.face)).expect("a loop");
        assert_eq!(one.face, faces[0]);
        assert_eq!(other.face, faces[1], "away from one face is the other");
        assert_eq!(one.picks.len(), 4);
        assert_eq!(other.picks.len(), 4);
        assert_eq!(one.picks.iter().filter(|p| other.picks.contains(p)).count(), 1, "the two loops share only the edge");
    }

    #[test]
    fn a_cut_face_loops_through_its_seams() {
        // A small cube cut out of a big one's corner: the top face's loop
        // runs round the notch, through edges the cut made.
        let mut doc = PropDoc::new("test");
        doc.push(cube(Vec3::ZERO, 0.2));
        doc.push(cube(Vec3::splat(0.1), 0.1));
        doc.push(FeatureOp::Subtract {
            targets: vec![BodyRef::whole(PropFeatureId(0))],
            tools: vec![BodyRef::whole(PropFeatureId(1))],
            keep_tools: false,
        });
        let evaluated = evaluate(&doc.features);
        let seam = evaluated.seams().iter().find(|seam| seam.offered).expect("the cut makes a seam");
        let edge = Pick::Seam(seam.name.clone());
        for face in &seam.name.faces {
            let picks = face_loop(&evaluated, &edge, Beside::Toward(Some(face))).expect("a loop").picks;
            assert!(picks.len() >= 4, "{picks:?}");
            assert!(closes(&picks, &evaluated), "{picks:?}");
        }
    }
}
