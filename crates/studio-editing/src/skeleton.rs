//! DWPose skeleton rasterizer (ADR-0038).
//!
//! Draws COCO-WholeBody poses onto a black RGB8 canvas using the exact limb
//! topology, OpenPose-18 neck synthesis, colour palette, line widths, and
//! dimming from `IDEA-Research/DWPose` (`annotator/dwpose/wholebody.py` and
//! `annotator/dwpose/util.py` at `3dca5db79d9f9ffdd378753ddf6ec66535aace88`).

use studio_core::{Confidence, Keypoint, Pose};

/// Which parts of a pose are drawn, and how sure a keypoint must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkeletonStyle {
    pub body: bool,
    pub hands: bool,
    pub face: bool,
    pub min_confidence: Confidence,
}

impl SkeletonStyle {
    /// Default keypoint confidence threshold (0.3, matching DWPose's own code).
    pub const DEFAULT_CONFIDENCE_MILLIONTHS: i64 = 300_000;
}

impl Default for SkeletonStyle {
    fn default() -> Self {
        Self {
            body: true,
            hands: true,
            face: true,
            min_confidence: Confidence::from_millionths(Self::DEFAULT_CONFIDENCE_MILLIONTHS as i32)
                .expect("0.3 is within [0, 1]"),
        }
    }
}

/// Half-width of a body limb ellipse, in pixels (`stickwidth = 4` in DWPose).
const STICK_WIDTH: f64 = 4.0;
/// Radius of body and hand joint circles, in pixels.
const JOINT_RADIUS: i32 = 4;
/// Radius of face landmark circles, in pixels.
const FACE_RADIUS: i32 = 3;
/// Half-thickness of a 2-pixel hand edge (`thickness = 2` in DWPose).
const HAND_HALF_WIDTH: f64 = 0.8;

/// The 17 body limbs in 0-indexed OpenPose-18 order (`limbSeq[0..17]` in DWPose).
const BODY_LIMBS: [(usize, usize); 17] = [
    (1, 2),
    (1, 5),
    (2, 3),
    (3, 4),
    (5, 6),
    (6, 7),
    (1, 8),
    (8, 9),
    (9, 10),
    (1, 11),
    (11, 12),
    (12, 13),
    (1, 0),
    (0, 14),
    (14, 16),
    (0, 15),
    (15, 17),
];

/// DWPose's 18 body colours (`colors` in `util.py`), RGB.
const BODY_COLORS: [[u8; 3]; 18] = [
    [255, 0, 0],
    [255, 85, 0],
    [255, 170, 0],
    [255, 255, 0],
    [170, 255, 0],
    [85, 255, 0],
    [0, 255, 0],
    [0, 255, 85],
    [0, 255, 170],
    [0, 255, 255],
    [0, 170, 255],
    [0, 85, 255],
    [0, 0, 255],
    [85, 0, 255],
    [170, 0, 255],
    [255, 0, 255],
    [255, 0, 170],
    [255, 0, 85],
];

/// The 20 hand skeleton edges in 0-indexed hand order (`edges` in `util.py`).
const HAND_EDGES: [(usize, usize); 20] = [
    (0, 1),
    (1, 2),
    (2, 3),
    (3, 4),
    (0, 5),
    (5, 6),
    (6, 7),
    (7, 8),
    (0, 9),
    (9, 10),
    (10, 11),
    (11, 12),
    (0, 13),
    (13, 14),
    (14, 15),
    (15, 16),
    (0, 17),
    (17, 18),
    (18, 19),
    (19, 20),
];

/// Hand joint circle colour in DWPose (`(0, 0, 255)`).
const HAND_JOINT_COLOR: [u8; 3] = [0, 0, 255];
/// Face landmark circle colour in DWPose (`(255, 255, 255)`).
const FACE_COLOR: [u8; 3] = [255, 255, 255];

/// Draws `people` on a black `width x height` RGB8 canvas following DWPose.
pub fn draw_frame(width: u32, height: u32, people: &[Pose], style: SkeletonStyle) -> Vec<u8> {
    let mut canvas = Canvas::new(width as usize, height as usize);
    if people.is_empty() {
        return canvas.data;
    }
    if style.body {
        let openpose: Vec<[Option<(f64, f64)>; 18]> = people
            .iter()
            .map(|pose| coco_to_openpose18(pose.body(), width, height, style.min_confidence))
            .collect();
        draw_bodies(&mut canvas, &openpose);
    }
    if style.hands {
        for pose in people {
            draw_hand(
                &mut canvas,
                pose.left_hand(),
                width,
                height,
                style.min_confidence,
            );
            draw_hand(
                &mut canvas,
                pose.right_hand(),
                width,
                height,
                style.min_confidence,
            );
        }
    }
    if style.face {
        for pose in people {
            draw_face(
                &mut canvas,
                pose.face(),
                width,
                height,
                style.min_confidence,
            );
        }
    }
    canvas.data
}

/// Converts COCO-17 body keypoints to OpenPose-18 pixel coordinates, inserting
/// the synthetic neck at index 1 as the midpoint of left (5) and right (6)
/// shoulders when both meet `min_confidence`.
fn coco_to_openpose18(
    body: &[Keypoint],
    width: u32,
    height: u32,
    min_confidence: Confidence,
) -> [Option<(f64, f64)>; 18] {
    let pt = |coco: usize| point_px(&body[coco], width, height, min_confidence);
    let neck = match (pt(5), pt(6)) {
        (Some((x0, y0)), Some((x1, y1))) => Some(((x0 + x1) * 0.5, (y0 + y1) * 0.5)),
        _ => None,
    };
    [
        pt(0),  // 0: nose
        neck,   // 1: neck (synthetic)
        pt(6),  // 2: right shoulder
        pt(8),  // 3: right elbow
        pt(10), // 4: right wrist
        pt(5),  // 5: left shoulder
        pt(7),  // 6: left elbow
        pt(9),  // 7: left wrist
        pt(12), // 8: right hip
        pt(14), // 9: right knee
        pt(16), // 10: right ankle
        pt(11), // 11: left hip
        pt(13), // 12: left knee
        pt(15), // 13: left ankle
        pt(2),  // 14: right eye
        pt(1),  // 15: left eye
        pt(4),  // 16: right ear
        pt(3),  // 17: left ear
    ]
}

fn point_px(
    keypoint: &Keypoint,
    width: u32,
    height: u32,
    min_confidence: Confidence,
) -> Option<(f64, f64)> {
    if keypoint.confidence < min_confidence {
        return None;
    }
    let x = f64::from(keypoint.at.x.share()) * f64::from(width);
    let y = f64::from(keypoint.at.y.share()) * f64::from(height);
    Some((x, y))
}

/// Draws all body limbs, dims the limb layer by 0.6, then draws all body joint
/// circles, matching `draw_bodypose` in DWPose's `util.py`.
fn draw_bodies(canvas: &mut Canvas, people: &[[Option<(f64, f64)>; 18]]) {
    for (limb_idx, (a, b)) in BODY_LIMBS.into_iter().enumerate() {
        let color = BODY_COLORS[limb_idx];
        for joints in people {
            if let (Some(p0), Some(p1)) = (joints[a], joints[b]) {
                canvas.fill_limb_ellipse(p0, p1, STICK_WIDTH, color);
            }
        }
    }
    for byte in &mut canvas.data {
        *byte = (f64::from(*byte) * 0.6) as u8;
    }
    for (joint_idx, color) in BODY_COLORS.into_iter().enumerate() {
        for joints in people {
            if let Some((x, y)) = joints[joint_idx] {
                canvas.fill_circle(x as i32, y as i32, JOINT_RADIUS, color);
            }
        }
    }
}

fn draw_hand(
    canvas: &mut Canvas,
    hand: &[Keypoint],
    width: u32,
    height: u32,
    min_confidence: Confidence,
) {
    let points: Vec<Option<(f64, f64)>> = hand
        .iter()
        .map(|kp| point_px(kp, width, height, min_confidence))
        .collect();
    for (edge_idx, (a, b)) in HAND_EDGES.into_iter().enumerate() {
        if let (Some((x0, y0)), Some((x1, y1))) = (points[a], points[b]) {
            let color = hsv_to_rgb_full(edge_idx as f64 / HAND_EDGES.len() as f64);
            canvas.draw_segment(
                (f64::from(x0 as i32), f64::from(y0 as i32)),
                (f64::from(x1 as i32), f64::from(y1 as i32)),
                HAND_HALF_WIDTH,
                color,
            );
        }
    }
    for (x, y) in points.into_iter().flatten() {
        canvas.fill_circle(x as i32, y as i32, JOINT_RADIUS, HAND_JOINT_COLOR);
    }
}

fn draw_face(
    canvas: &mut Canvas,
    face: &[Keypoint],
    width: u32,
    height: u32,
    min_confidence: Confidence,
) {
    for kp in face {
        if let Some((x, y)) = point_px(kp, width, height, min_confidence) {
            canvas.fill_circle(x as i32, y as i32, FACE_RADIUS, FACE_COLOR);
        }
    }
}

/// `matplotlib.colors.hsv_to_rgb([h, 1.0, 1.0]) * 255` as `[u8; 3]`.
fn hsv_to_rgb_full(hue: f64) -> [u8; 3] {
    let h = (hue.rem_euclid(1.0)) * 6.0;
    let sector = h.floor() as i32;
    let f = h - f64::from(sector);
    let q = 1.0 - f;
    let (r, g, b) = match sector % 6 {
        0 => (1.0, f, 0.0),
        1 => (q, 1.0, 0.0),
        2 => (0.0, 1.0, f),
        3 => (0.0, q, 1.0),
        4 => (f, 0.0, 1.0),
        _ => (1.0, 0.0, q),
    };
    [
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    ]
}

struct Canvas {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            data: vec![0; width * height * 3],
        }
    }

    #[inline]
    fn put(&mut self, x: i32, y: i32, color: [u8; 3]) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return;
        }
        let offset = (y as usize * self.width + x as usize) * 3;
        self.data[offset..offset + 3].copy_from_slice(&color);
    }

    fn fill_circle(&mut self, cx: i32, cy: i32, radius: i32, color: [u8; 3]) {
        let r2 = radius * radius;
        let x0 = (cx - radius).max(0);
        let x1 = (cx + radius).min(self.width as i32 - 1);
        let y0 = (cy - radius).max(0);
        let y1 = (cy + radius).min(self.height as i32 - 1);
        for y in y0..=y1 {
            let dy = y - cy;
            let dy2 = dy * dy;
            for x in x0..=x1 {
                let dx = x - cx;
                if dx * dx + dy2 <= r2 {
                    self.put(x, y, color);
                }
            }
        }
    }

    /// Filled rotated ellipse between `p0` and `p1` with semi-minor axis `half_width`.
    fn fill_limb_ellipse(
        &mut self,
        p0: (f64, f64),
        p1: (f64, f64),
        half_width: f64,
        color: [u8; 3],
    ) {
        let cx = ((p0.0 + p1.0) * 0.5) as i32 as f64;
        let cy = ((p0.1 + p1.1) * 0.5) as i32 as f64;
        let dx = p0.0 - p1.0;
        let dy = p0.1 - p1.1;
        let half_len = (dx * dx + dy * dy).sqrt() * 0.5;
        if half_len < 1.0 {
            self.fill_circle(cx as i32, cy as i32, half_width as i32, color);
            return;
        }
        let angle = dy.atan2(dx);
        let (sin_a, cos_a) = angle.sin_cos();
        let extent_x = (half_len * cos_a.abs() + half_width * sin_a.abs()).ceil() as i32 + 1;
        let extent_y = (half_len * sin_a.abs() + half_width * cos_a.abs()).ceil() as i32 + 1;
        let x0 = (cx as i32 - extent_x).max(0);
        let x1 = (cx as i32 + extent_x).min(self.width as i32 - 1);
        let y0 = (cy as i32 - extent_y).max(0);
        let y1 = (cy as i32 + extent_y).min(self.height as i32 - 1);
        let inv_a2 = 1.0 / (half_len * half_len);
        let inv_b2 = 1.0 / (half_width * half_width);
        for y in y0..=y1 {
            let py = f64::from(y) - cy;
            for x in x0..=x1 {
                let px = f64::from(x) - cx;
                let u = px * cos_a + py * sin_a;
                let v = -px * sin_a + py * cos_a;
                if u * u * inv_a2 + v * v * inv_b2 <= 1.0 {
                    self.put(x, y, color);
                }
            }
        }
    }

    /// Draws a segment of thickness `2 * half_width` between `p0` and `p1`.
    fn draw_segment(&mut self, p0: (f64, f64), p1: (f64, f64), half_width: f64, color: [u8; 3]) {
        let min_x = p0.0.min(p1.0).floor() as i32 - half_width.ceil() as i32 - 1;
        let max_x = p0.0.max(p1.0).ceil() as i32 + half_width.ceil() as i32 + 1;
        let min_y = p0.1.min(p1.1).floor() as i32 - half_width.ceil() as i32 - 1;
        let max_y = p0.1.max(p1.1).ceil() as i32 + half_width.ceil() as i32 + 1;
        let x0 = min_x.max(0);
        let x1 = max_x.min(self.width as i32 - 1);
        let y0 = min_y.max(0);
        let y1 = max_y.min(self.height as i32 - 1);
        let vx = p1.0 - p0.0;
        let vy = p1.1 - p0.1;
        let len2 = vx * vx + vy * vy;
        let r2 = half_width * half_width;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let wx = f64::from(x) - p0.0;
                let wy = f64::from(y) - p0.1;
                let t = if len2 > 0.0 {
                    ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = p0.0 + t * vx - (f64::from(x) - 0.5);
                let cy = p0.1 + t * vy - (f64::from(y) - 0.5);
                if cx * cx + cy * cy <= r2 {
                    self.put(x, y, color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use studio_core::Point;

    use super::*;

    fn kp(x: f32, y: f32, confidence: f32) -> Keypoint {
        Keypoint {
            at: Point::new(x, y).unwrap(),
            confidence: Confidence::new(confidence).unwrap(),
        }
    }

    fn blank_pose() -> Pose {
        Pose::new([kp(0.0, 0.0, 0.0); Pose::KEYPOINTS])
    }

    fn with_keypoints(edits: &[(usize, Keypoint)]) -> Pose {
        let mut all = [kp(0.0, 0.0, 0.0); Pose::KEYPOINTS];
        for &(index, point) in edits {
            all[index] = point;
        }
        Pose::new(all)
    }

    fn pixel(canvas: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
        let offset = (y as usize * width as usize + x as usize) * 3;
        [canvas[offset], canvas[offset + 1], canvas[offset + 2]]
    }

    #[test]
    fn an_empty_frame_is_pure_black() {
        let canvas = draw_frame(64, 48, &[], SkeletonStyle::default());
        assert_eq!(canvas.len(), 64 * 48 * 3);
        assert!(canvas.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn a_known_pose_matches_worked_out_dwpose_pixels() {
        // 200x200 canvas:
        // left shoulder (COCO 5) = (0.60, 0.30) -> (120, 60)
        // right shoulder (COCO 6) = (0.40, 0.30) -> (80, 60)
        // synthetic neck (OpenPose 1) = (100, 60)
        // limb 0: OpenPose (1, 2) = neck (100,60) -> right shoulder (80,60), color BODY_COLORS[0] = [255, 0, 0]
        // dimmed by 0.6 -> [153, 0, 0] at midpoint (90, 60)!
        // limb 1: OpenPose (1, 5) = neck (100,60) -> left shoulder (120,60), color BODY_COLORS[1] = [255, 85, 0]
        // dimmed by 0.6 -> [153, 51, 0] at midpoint (110, 60)!
        // right shoulder joint (OpenPose 2) at (80, 60): full BODY_COLORS[2] = [255, 170, 0]
        // left hand (91..112): wrist 91 at (0.20, 0.70) = (40, 140), thumb base 92 at (0.30, 0.70) = (60, 140)
        //   edge 0 has hue 0 -> RGB [255, 0, 0] at (50, 140); wrist dot at (40, 140) -> [0, 0, 255]
        // face point 0 (index 23) at (0.50, 0.15) = (100, 30) -> white [255, 255, 255]
        let pose = with_keypoints(&[
            (5, kp(0.60, 0.30, 0.9)),
            (6, kp(0.40, 0.30, 0.9)),
            (23, kp(0.50, 0.15, 0.9)),
            (91, kp(0.20, 0.70, 0.9)),
            (92, kp(0.30, 0.70, 0.9)),
        ]);

        let canvas = draw_frame(200, 200, &[pose], SkeletonStyle::default());

        assert_eq!(pixel(&canvas, 200, 0, 0), [0, 0, 0], "background is black");
        assert_eq!(
            pixel(&canvas, 200, 90, 60),
            [153, 0, 0],
            "neck->right shoulder limb is dimmed red"
        );
        assert_eq!(
            pixel(&canvas, 200, 110, 60),
            [153, 51, 0],
            "neck->left shoulder limb is dimmed orange"
        );
        assert_eq!(
            pixel(&canvas, 200, 80, 60),
            [255, 170, 0],
            "right shoulder joint is full brightness"
        );
        assert_eq!(
            pixel(&canvas, 200, 100, 60),
            [255, 85, 0],
            "synthetic neck joint is full brightness"
        );
        assert_eq!(
            pixel(&canvas, 200, 50, 140),
            [255, 0, 0],
            "first hand edge is red (hue 0)"
        );
        assert_eq!(
            pixel(&canvas, 200, 40, 140),
            [0, 0, 255],
            "hand joint circle is blue"
        );
        assert_eq!(
            pixel(&canvas, 200, 100, 30),
            [255, 255, 255],
            "face landmark is white"
        );
    }

    #[test]
    fn parts_can_be_left_out_and_low_confidence_is_skipped() {
        let pose = with_keypoints(&[
            (5, kp(0.60, 0.30, 0.9)),
            (6, kp(0.40, 0.30, 0.5)), // below 0.6 -> drops right shoulder AND synthetic neck!
            (23, kp(0.50, 0.15, 0.9)),
            (91, kp(0.20, 0.70, 0.9)),
            (92, kp(0.30, 0.70, 0.9)),
        ]);

        let no_body = draw_frame(
            200,
            200,
            std::slice::from_ref(&pose),
            SkeletonStyle {
                body: false,
                ..SkeletonStyle::default()
            },
        );
        assert_eq!(pixel(&no_body, 200, 90, 60), [0, 0, 0]);
        assert_eq!(pixel(&no_body, 200, 40, 140), [0, 0, 255]);
        assert_eq!(pixel(&no_body, 200, 100, 30), [255, 255, 255]);

        let no_hands = draw_frame(
            200,
            200,
            std::slice::from_ref(&pose),
            SkeletonStyle {
                hands: false,
                ..SkeletonStyle::default()
            },
        );
        assert_eq!(pixel(&no_hands, 200, 40, 140), [0, 0, 0]);
        assert_eq!(pixel(&no_hands, 200, 50, 140), [0, 0, 0]);

        let no_face = draw_frame(
            200,
            200,
            std::slice::from_ref(&pose),
            SkeletonStyle {
                face: false,
                ..SkeletonStyle::default()
            },
        );
        assert_eq!(pixel(&no_face, 200, 100, 30), [0, 0, 0]);

        let strict = draw_frame(
            200,
            200,
            &[pose],
            SkeletonStyle {
                min_confidence: Confidence::new(0.6).unwrap(),
                ..SkeletonStyle::default()
            },
        );
        // Right shoulder (0.5 < 0.6) is gone, so neck and neck->shoulder limbs are gone too.
        assert_eq!(pixel(&strict, 200, 80, 60), [0, 0, 0]);
        assert_eq!(pixel(&strict, 200, 100, 60), [0, 0, 0]);
        assert_eq!(pixel(&strict, 200, 90, 60), [0, 0, 0]);
        // Left shoulder (0.9 >= 0.6) stays drawn.
        assert_eq!(pixel(&strict, 200, 120, 60), BODY_COLORS[5]);
    }

    #[test]
    fn several_people_are_drawn_and_bytes_are_deterministic() {
        let first = with_keypoints(&[(23, kp(0.25, 0.50, 0.9))]);
        let second = with_keypoints(&[(23, kp(0.75, 0.50, 0.9))]);
        let people = [first, blank_pose(), second];

        let one = draw_frame(100, 100, &people, SkeletonStyle::default());
        let two = draw_frame(100, 100, &people, SkeletonStyle::default());

        assert_eq!(one, two);
        assert_eq!(pixel(&one, 100, 25, 50), FACE_COLOR);
        assert_eq!(pixel(&one, 100, 75, 50), FACE_COLOR);
    }
}
