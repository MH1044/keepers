//! Intersection over union and greedy non-maximum suppression of face boxes (Scope 5).

use std::cmp::Ordering;

use super::FaceBox;

/// Area of the intersection over area of the union of two `(x, y, w, h)` boxes; 0 when they do
/// not overlap or both are empty.
pub fn iou(a: &FaceBox, b: &FaceBox) -> f64 {
    let ix = ((a.x + a.w).min(b.x + b.w) - a.x.max(b.x)).max(0.0);
    let iy = ((a.y + a.h).min(b.y + b.h) - a.y.max(b.y)).max(0.0);
    let inter = ix * iy;
    let union = a.w.max(0.0) * a.h.max(0.0) + b.w.max(0.0) * b.h.max(0.0) - inter;
    if union > 0.0 { inter / union } else { 0.0 }
}

/// The order boxes are considered in: score descending, then x, then y ascending, so equal scores
/// give the same result whatever order the candidates came in.
fn by_score(a: &FaceBox, b: &FaceBox) -> Ordering {
    b.score
        .total_cmp(&a.score)
        .then_with(|| a.x.total_cmp(&b.x))
        .then_with(|| a.y.total_cmp(&b.y))
}

/// Greedy NMS: in score order, a box is dropped when its IoU with a box already kept is above
/// `iou_threshold`; at most `keep` boxes are kept, best first.
pub fn nms(mut candidates: Vec<FaceBox>, iou_threshold: f64, keep: usize) -> Vec<FaceBox> {
    candidates.sort_by(by_score);
    let mut kept: Vec<FaceBox> = Vec::new();
    for candidate in candidates {
        if kept.len() >= keep {
            break;
        }
        if kept.iter().all(|k| iou(k, &candidate) <= iou_threshold) {
            kept.push(candidate);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(x: f64, y: f64, w: f64, h: f64, score: f64) -> FaceBox {
        FaceBox {
            x,
            y,
            w,
            h,
            score,
            right_eye: (x + 0.3 * w, y + 0.4 * h),
            left_eye: (x + 0.7 * w, y + 0.4 * h),
        }
    }

    #[test]
    fn iou_of_the_worked_example() {
        let a = bx(0.0, 0.0, 10.0, 10.0, 0.9);
        let b = bx(1.0, 1.0, 10.0, 10.0, 0.8);
        assert!((iou(&a, &b) - 81.0 / 119.0).abs() < 1e-15);
        assert_eq!(iou(&a, &a), 1.0);
        assert_eq!(iou(&a, &bx(20.0, 20.0, 10.0, 10.0, 0.5)), 0.0);
        assert_eq!(iou(&a, &bx(10.0, 0.0, 10.0, 10.0, 0.5)), 0.0, "touching");
        let empty = bx(0.0, 0.0, 0.0, 0.0, 0.5);
        assert_eq!(iou(&empty, &empty), 0.0);
    }

    #[test]
    fn nms_keeps_the_best_of_overlapping_boxes() {
        let first = bx(0.0, 0.0, 10.0, 10.0, 0.9);
        let second = bx(1.0, 1.0, 10.0, 10.0, 0.8);
        assert_eq!(nms(vec![second, first], 0.3, 50), [first]);
        let far = bx(20.0, 20.0, 10.0, 10.0, 0.8);
        assert_eq!(nms(vec![far, first], 0.3, 50), [first, far]);
        // At exactly the threshold a box stays; above it, it goes.
        let half = bx(5.0, 0.0, 10.0, 10.0, 0.7);
        assert!((iou(&first, &half) - 50.0 / 150.0).abs() < 1e-15);
        assert_eq!(nms(vec![first, half], 50.0 / 150.0, 50).len(), 2);
        assert_eq!(nms(vec![first, half], 0.3, 50).len(), 1);
    }

    #[test]
    fn nms_keeps_at_most_the_limit_in_score_order() {
        let boxes: Vec<FaceBox> = (0..60)
            .map(|i| {
                bx(
                    f64::from(i) * 20.0,
                    0.0,
                    10.0,
                    10.0,
                    0.5 + f64::from(i) / 200.0,
                )
            })
            .collect();
        let kept = nms(boxes, 0.3, 50);
        assert_eq!(kept.len(), 50);
        assert_eq!(kept[0].x, 59.0 * 20.0);
        assert!(kept.windows(2).all(|w| w[0].score >= w[1].score));
    }

    #[test]
    fn equal_scores_are_ordered_by_x_then_y() {
        let a = bx(30.0, 0.0, 10.0, 10.0, 0.9);
        let b = bx(0.0, 30.0, 10.0, 10.0, 0.9);
        let c = bx(0.0, 0.0, 10.0, 10.0, 0.9);
        assert_eq!(nms(vec![a, b, c], 0.3, 50), [c, b, a]);
        assert_eq!(nms(vec![c, a, b], 0.3, 50), [c, b, a]);
    }
}
