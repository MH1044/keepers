//! Face crops (Scope 6): a square around the face box, turned so the eye line is level, sampled
//! bilinearly from the full-size oriented preview. Turning the crop follows MediaPipe's own
//! region of interest; the landmark model was trained on upright faces.

use image::{Rgb, RgbImage};

use super::FaceBox;

/// A face square whose side is under this many preview pixels is too small to judge.
pub const MIN_CROP_SIDE: f64 = 64.0;

/// The square a face is cropped from, in preview pixels; `angle` in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropGeometry {
    /// Centre x.
    pub cx: f64,
    /// Centre y.
    pub cy: f64,
    /// Side of the square: 1.5 × the box's longer side.
    pub side: f64,
    /// The eye line's angle, `atan2(left.y − right.y, left.x − right.x)`.
    pub angle: f64,
}

/// The crop square of a face given in preview pixels: centred on the box, 1.5 × its longer side
/// (25% on each side of a square box), turned by the eye line's angle.
pub fn crop_geometry(face: &FaceBox) -> CropGeometry {
    let (rx, ry) = face.right_eye;
    let (lx, ly) = face.left_eye;
    CropGeometry {
        cx: face.x + face.w / 2.0,
        cy: face.y + face.h / 2.0,
        side: 1.5 * face.w.max(face.h),
        angle: libm::atan2(ly - ry, lx - rx),
    }
}

/// Whether a face is too small to judge: its square is under 64 preview pixels wide.
pub fn is_too_small(geometry: &CropGeometry) -> bool {
    geometry.side < MIN_CROP_SIDE
}

/// A `size` × `size` crop. Crop pixel (u, v) samples the preview at
/// `centre + R(angle) · ((u + 0.5)/size − 0.5, (v + 0.5)/size − 0.5) · side − (0.5, 0.5)`, with
/// `R(a) = [[cos a, −sin a], [sin a, cos a]]` in image coordinates (y down), so the crop's x axis
/// runs along the eye line from the right eye to the left one and the face comes out upright.
/// Samples are bilinear, each channel rounded to 8 bits; a sample whose four neighbours are not
/// all inside the preview is black.
pub fn sample_crop(preview: &RgbImage, geometry: &CropGeometry, size: u32) -> RgbImage {
    let (width, height) = (f64::from(preview.width()), f64::from(preview.height()));
    let (sin, cos) = (libm::sin(geometry.angle), libm::cos(geometry.angle));
    let n = f64::from(size);
    RgbImage::from_fn(size, size, |u, v| {
        let du = (f64::from(u) + 0.5) / n - 0.5;
        let dv = (f64::from(v) + 0.5) / n - 0.5;
        let px = geometry.cx + (cos * du - sin * dv) * geometry.side - 0.5;
        let py = geometry.cy + (sin * du + cos * dv) * geometry.side - 0.5;
        let (x0, y0) = (px.floor(), py.floor());
        if !(x0 >= 0.0 && y0 >= 0.0 && x0 + 1.0 < width && y0 + 1.0 < height) {
            return Rgb([0, 0, 0]);
        }
        let (fx, fy) = (px - x0, py - y0);
        let (x, y) = (x0 as u32, y0 as u32);
        let p00 = preview.get_pixel(x, y).0;
        let p10 = preview.get_pixel(x + 1, y).0;
        let p01 = preview.get_pixel(x, y + 1).0;
        let p11 = preview.get_pixel(x + 1, y + 1).0;
        let mut out = [0u8; 3];
        for (c, value) in out.iter_mut().enumerate() {
            let top = f64::from(p00[c]) * (1.0 - fx) + f64::from(p10[c]) * fx;
            let bottom = f64::from(p01[c]) * (1.0 - fx) + f64::from(p11[c]) * fx;
            let mixed = top * (1.0 - fy) + bottom * fy;
            *value = mixed.round().clamp(0.0, 255.0) as u8;
        }
        Rgb(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

    fn face(x: f64, y: f64, w: f64, h: f64, right: (f64, f64), left: (f64, f64)) -> FaceBox {
        FaceBox {
            x,
            y,
            w,
            h,
            score: 0.9,
            right_eye: right,
            left_eye: left,
        }
    }

    /// A preview whose value rises left to right: red = x, the other channels constant.
    fn ramp(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, _| Rgb([x as u8, 50, 200]))
    }

    #[test]
    fn a_level_box_gives_its_centre_side_and_angle() {
        let g = crop_geometry(&face(
            100.0,
            100.0,
            40.0,
            40.0,
            (110.0, 115.0),
            (130.0, 115.0),
        ));
        assert_eq!(
            g,
            CropGeometry {
                cx: 120.0,
                cy: 120.0,
                side: 60.0,
                angle: 0.0
            }
        );
        let tall = crop_geometry(&face(0.0, 0.0, 20.0, 40.0, (5.0, 10.0), (15.0, 10.0)));
        assert_eq!(tall.side, 60.0);
        let turned = crop_geometry(&face(0.0, 0.0, 40.0, 40.0, (20.0, 10.0), (20.0, 30.0)));
        assert!((turned.angle - FRAC_PI_2).abs() < 1e-15);
    }

    #[test]
    fn a_level_crop_at_one_pixel_per_sample_copies_the_square() {
        let preview = ramp(240, 240);
        let g = crop_geometry(&face(
            100.0,
            100.0,
            40.0,
            40.0,
            (110.0, 115.0),
            (130.0, 115.0),
        ));
        let crop = sample_crop(&preview, &g, 60);
        // Crop column u samples preview column 90 + u exactly: the square 90..150.
        for u in 0..60 {
            assert_eq!(crop.get_pixel(u, 30).0, [(90 + u) as u8, 50, 200]);
        }
    }

    #[test]
    fn samples_outside_the_preview_are_black_and_the_side_is_kept() {
        let preview = ramp(200, 200);
        let g = crop_geometry(&face(0.0, 0.0, 40.0, 40.0, (10.0, 15.0), (30.0, 15.0)));
        assert_eq!(g.side, 60.0);
        let crop = sample_crop(&preview, &g, 256);
        assert_eq!(crop.get_pixel(0, 0).0, [0, 0, 0]);
        assert_eq!(crop.get_pixel(255, 255).0[1], 50, "inside the preview");
    }

    #[test]
    fn the_crop_turns_with_the_eye_line() {
        let preview = ramp(256, 256);
        let red = |img: &RgbImage, u: u32, v: u32| img.get_pixel(u, v).0[0];
        let level = crop_geometry(&face(
            88.0,
            88.0,
            80.0,
            80.0,
            (108.0, 118.0),
            (148.0, 118.0),
        ));
        let crop = sample_crop(&preview, &level, 64);
        assert!(
            red(&crop, 10, 32) < red(&crop, 50, 32),
            "rises left to right"
        );
        assert_eq!(red(&crop, 32, 10), red(&crop, 32, 50), "flat top to bottom");
        // The left eye straight below the right one: the head's top points to +x, so the upright
        // crop's top samples the bright right side and the value falls from top to bottom.
        let turned = crop_geometry(&face(
            88.0,
            88.0,
            80.0,
            80.0,
            (128.0, 108.0),
            (128.0, 148.0),
        ));
        let crop = sample_crop(&preview, &turned, 64);
        assert!(
            red(&crop, 32, 10) > red(&crop, 32, 50),
            "falls top to bottom"
        );
        assert_eq!(red(&crop, 10, 32), red(&crop, 50, 32), "flat left to right");
    }

    #[test]
    fn too_small_is_a_square_under_64_pixels() {
        let side = |w: f64| crop_geometry(&face(0.0, 0.0, w, w, (0.0, 0.0), (1.0, 0.0)));
        assert!(is_too_small(&side(40.0)), "square 60");
        assert!(!is_too_small(&side(44.0)), "square 66");
        assert!(!is_too_small(&CropGeometry {
            cx: 0.0,
            cy: 0.0,
            side: 64.0,
            angle: 0.0
        }));
    }
}
