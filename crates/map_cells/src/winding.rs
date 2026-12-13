//! Planes and convex polygons in `f64`. The map's own corners are `f32`, so distances under [`ON`]
//! are rounding error.

use glam::DVec3;

/// Meters within which a point counts as on a plane.
pub const ON: f64 = 1.0e-5;

/// A winding that clipping would give more is left unclipped, which can only let more be seen.
const MOST_CORNERS: usize = 24;

/// Points with `normal · p > w` are in front.
#[derive(Clone, Copy, Debug)]
pub struct Plane {
    pub normal: DVec3,
    pub w: f64,
}

impl Plane {
    pub fn distance(&self, point: DVec3) -> f64 {
        self.normal.dot(point) - self.w
    }

    pub fn flipped(&self) -> Plane {
        Plane { normal: -self.normal, w: -self.w }
    }
}

/// A convex polygon on the stack, since the visibility search cuts millions of them.
#[derive(Clone, Copy, Debug)]
pub struct Winding {
    count: usize,
    points: [DVec3; MOST_CORNERS],
}

impl Winding {
    fn empty() -> Self {
        Self { count: 0, points: [DVec3::ZERO; MOST_CORNERS] }
    }

    /// `half` is in meters, each way from the point of `plane` nearest `center`.
    pub fn square(plane: &Plane, center: DVec3, half: f64) -> Self {
        let middle = center - plane.normal * plane.distance(center);
        let u = plane.normal.any_orthonormal_vector();
        let v = plane.normal.cross(u);
        let mut square = Self::empty();
        for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            square.push(middle + u * (a * half) + v * (b * half));
        }
        square
    }

    pub fn of(points: &[DVec3]) -> Option<Self> {
        let mut winding = Self::empty();
        points.iter().all(|point| winding.push(*point)).then_some(winding)
    }

    fn push(&mut self, point: DVec3) -> bool {
        if self.count == MOST_CORNERS {
            return false;
        }
        self.points[self.count] = point;
        self.count += 1;
        true
    }

    pub fn points(&self) -> &[DVec3] {
        &self.points[..self.count]
    }

    pub fn center(&self) -> DVec3 {
        self.points().iter().sum::<DVec3>() / self.count as f64
    }

    pub fn area(&self) -> f64 {
        let p = self.points();
        let a = p[0];
        p[1..].windows(2).map(|w| (w[0] - a).cross(w[1] - a)).sum::<DVec3>().length() / 2.0
    }

    /// The least and greatest distance from `plane`.
    pub fn extent(&self, plane: &Plane) -> (f64, f64) {
        self.points().iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), point| {
            let distance = plane.distance(*point);
            (low.min(distance), high.max(distance))
        })
    }

    /// `None` if nothing reaches more than [`ON`] in front.
    pub fn in_front(&self, plane: &Plane) -> Option<Winding> {
        let mut distances = [0.0; MOST_CORNERS];
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        for (distance, point) in distances.iter_mut().zip(self.points()) {
            *distance = plane.distance(*point);
            (low, high) = (low.min(*distance), high.max(*distance));
        }
        if high <= ON {
            return None;
        }
        if low >= -ON {
            return Some(*self);
        }
        let mut kept = Self::empty();
        let mut fits = true;
        for i in 0..self.count {
            let j = (i + 1) % self.count;
            let (a, b) = (distances[i], distances[j]);
            if a >= -ON {
                fits &= kept.push(self.points[i]);
            }
            if (a > ON && b < -ON) || (a < -ON && b > ON) {
                fits &= kept.push(self.points[i].lerp(self.points[j], a / (a - b)));
            }
        }
        match (fits, kept.count) {
            (false, _) => Some(*self),
            (true, 3..) => Some(kept),
            (true, _) => None,
        }
    }
}
