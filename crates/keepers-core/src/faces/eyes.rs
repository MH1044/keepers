//! Eye openness from face landmarks (Scope 8): the eye aspect ratio of Soukupová and Čech (CVWW
//! 2016) on six MediaPipe Face Mesh points per eye, and the face's eye state from both eyes.

use super::{EyeState, Point2};

/// The subject's right eye: p1 (outer corner), p2, p3 (upper lid), p4 (inner corner), p5, p6
/// (lower lid), as MediaPipe Face Mesh indices.
const RIGHT_EYE: [usize; 6] = [33, 160, 158, 133, 153, 144];
/// The subject's left eye, in the same order.
const LEFT_EYE: [usize; 6] = [362, 385, 387, 263, 373, 380];

/// Below this ratio an eye is closed.
pub const EAR_CLOSED: f64 = 0.18;
/// From this ratio up an eye is open; between the two it is uncertain.
pub const EAR_OPEN: f64 = 0.25;

/// Euclidean distance. `sqrt` is correctly rounded everywhere (unlike `hypot`), so ratios are
/// identical on every platform.
fn distance(a: Point2, b: Point2) -> f64 {
    let (dx, dy) = (a.x - b.x, a.y - b.y);
    (dx * dx + dy * dy).sqrt()
}

/// `EAR = (|p2 − p6| + |p3 − p5|) / (2 |p1 − p4|)` for points `[p1, p2, p3, p4, p5, p6]`. Not
/// finite when p1 and p4 coincide.
pub fn eye_aspect_ratio(points: &[Point2; 6]) -> f64 {
    let [p1, p2, p3, p4, p5, p6] = *points;
    (distance(p2, p6) + distance(p3, p5)) / (2.0 * distance(p1, p4))
}

/// One eye's six points out of a landmark set.
fn eye_points(landmarks: &[Point2], indices: [usize; 6]) -> [Point2; 6] {
    indices.map(|i| landmarks[i])
}

/// One eye's state from its ratio.
fn one_eye(ear: f64) -> EyeState {
    if ear < EAR_CLOSED {
        EyeState::Closed
    } else if ear >= EAR_OPEN {
        EyeState::Open
    } else {
        EyeState::Uncertain
    }
}

/// `(ear_left, ear_right, state)` of a face from its landmarks (468 or 478 points; any other
/// count gives `(None, None, Uncertain)`). The face is `Closed` when both eyes are closed, `Open`
/// when both are open, and `Uncertain` otherwise, and also when the narrower eye (`|p1 − p4|`) is
/// less than half as wide as the other: a turned head foreshortens one eye and its ratio means
/// nothing. A ratio that is not finite is `None` and makes the face `Uncertain`.
pub fn eye_state(landmarks: &[Point2]) -> (Option<f64>, Option<f64>, EyeState) {
    if landmarks.len() != 468 && landmarks.len() != 478 {
        return (None, None, EyeState::Uncertain);
    }
    let right = eye_points(landmarks, RIGHT_EYE);
    let left = eye_points(landmarks, LEFT_EYE);
    let finite = |v: f64| v.is_finite().then_some(v);
    let ear_right = finite(eye_aspect_ratio(&right));
    let ear_left = finite(eye_aspect_ratio(&left));
    let right_width = distance(right[0], right[3]);
    let left_width = distance(left[0], left[3]);
    let turned = right_width.min(left_width) < 0.5 * right_width.max(left_width);
    let state = match (ear_left, ear_right) {
        _ if turned => EyeState::Uncertain,
        (Some(l), Some(r)) => match (one_eye(l), one_eye(r)) {
            (EyeState::Closed, EyeState::Closed) => EyeState::Closed,
            (EyeState::Open, EyeState::Open) => EyeState::Open,
            _ => EyeState::Uncertain,
        },
        _ => EyeState::Uncertain,
    };
    (ear_left, ear_right, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point2 {
        Point2 { x, y }
    }

    /// An eye `width` wide at `origin` whose two lid gaps are `gap`.
    fn eye(origin: (f64, f64), width: f64, gap: f64) -> [Point2; 6] {
        let (x, y) = origin;
        let h = gap / 2.0;
        [
            p(x, y),
            p(x + 0.3 * width, y + h),
            p(x + 0.7 * width, y + h),
            p(x + width, y),
            p(x + 0.7 * width, y - h),
            p(x + 0.3 * width, y - h),
        ]
    }

    /// A 478-point set holding the two eyes and zeros elsewhere.
    fn face(right: [Point2; 6], left: [Point2; 6]) -> Vec<Point2> {
        let mut points = vec![p(0.0, 0.0); 478];
        for (k, i) in RIGHT_EYE.iter().enumerate() {
            points[*i] = right[k];
        }
        for (k, i) in LEFT_EYE.iter().enumerate() {
            points[*i] = left[k];
        }
        points
    }

    #[test]
    fn the_worked_example_gives_0_30() {
        let points = [
            p(0.0, 0.0),
            p(3.0, 1.5),
            p(7.0, 1.5),
            p(10.0, 0.0),
            p(7.0, -1.5),
            p(3.0, -1.5),
        ];
        assert!((eye_aspect_ratio(&points) - 0.30).abs() < 1e-12);
        assert!((eye_aspect_ratio(&eye((0.0, 0.0), 10.0, 1.0)) - 0.10).abs() < 1e-12);
        assert!((eye_aspect_ratio(&eye((0.0, 0.0), 10.0, 2.2)) - 0.22).abs() < 1e-12);
    }

    #[test]
    fn face_states_follow_both_eyes() {
        let open = |o| eye(o, 10.0, 3.0);
        let closed = |o| eye(o, 10.0, 1.0);
        let unsure = |o| eye(o, 10.0, 2.2);
        let (r, l) = ((0.0, 0.0), (20.0, 0.0));
        let cases = [
            (open(r), open(l), EyeState::Open),
            (closed(r), closed(l), EyeState::Closed),
            (open(r), closed(l), EyeState::Uncertain),
            (unsure(r), unsure(l), EyeState::Uncertain),
            (closed(r), unsure(l), EyeState::Uncertain),
        ];
        for (right, left, want) in cases {
            let (ear_left, ear_right, state) = eye_state(&face(right, left));
            assert_eq!(state, want);
            assert!((ear_left.unwrap() - eye_aspect_ratio(&left)).abs() < 1e-15);
            assert!((ear_right.unwrap() - eye_aspect_ratio(&right)).abs() < 1e-15);
        }
        // Thresholds: exactly 0.25 is open, just under 0.18 closed.
        let at_open = eye_state(&face(eye(r, 10.0, 2.5), eye(l, 10.0, 2.5))).2;
        assert_eq!(at_open, EyeState::Open);
        let under = eye_state(&face(eye(r, 10.0, 1.79), eye(l, 10.0, 1.79))).2;
        assert_eq!(under, EyeState::Closed);
        let at_closed = eye_state(&face(eye(r, 10.0, 1.8), eye(l, 10.0, 1.8))).2;
        assert_eq!(at_closed, EyeState::Uncertain);
    }

    #[test]
    fn a_turned_head_is_uncertain_whatever_the_ratios() {
        let wide_open = eye((0.0, 0.0), 10.0, 3.0);
        let narrow_open = eye((20.0, 0.0), 4.0, 1.2);
        let (l, r, state) = eye_state(&face(wide_open, narrow_open));
        assert_eq!(state, EyeState::Uncertain);
        assert!(l.unwrap() >= EAR_OPEN && r.unwrap() >= EAR_OPEN);
        let narrow_closed = eye((20.0, 0.0), 4.0, 0.2);
        let wide_closed = eye((0.0, 0.0), 10.0, 0.5);
        assert_eq!(
            eye_state(&face(wide_closed, narrow_closed)).2,
            EyeState::Uncertain
        );
        // Exactly half as wide is not turned.
        let half = eye((20.0, 0.0), 5.0, 1.5);
        assert_eq!(eye_state(&face(wide_open, half)).2, EyeState::Open);
    }

    #[test]
    fn other_point_counts_and_degenerate_eyes_are_uncertain() {
        assert_eq!(
            eye_state(&vec![p(0.0, 0.0); 100]),
            (None, None, EyeState::Uncertain)
        );
        let mut mesh = face(eye((0.0, 0.0), 10.0, 3.0), eye((20.0, 0.0), 10.0, 3.0));
        mesh.truncate(468);
        assert_eq!(eye_state(&mesh).2, EyeState::Open);
        let (l, r, state) = eye_state(&vec![p(0.0, 0.0); 478]);
        assert_eq!((l, r, state), (None, None, EyeState::Uncertain));
    }
}
