//! Boxes around faces, in pixels of the picture that shows them.

use crate::character::Crop;
use crate::faces::Face;

/// How many of its own sizes a crop around a face is wide and high, so that it
/// has the hair and some shoulder.
const ROOM: f32 = 2.2;
/// The shortest side that a crop is given where the picture allows: Endpoints
/// exist that take no reference smaller than this, in pixels.
const LEAST: f32 = 300.0;
/// How far a crop's middle is below its face's, in sizes of the face.
const LOWER: f32 = 0.15;

/// A rectangle, in pixels of an image. It is worked out from a [`Face`] when
/// it is needed, and never kept: its numbers are not exact.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Bounds {
    pub(crate) left: f32,
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
}

impl Bounds {
    /// All of a picture this wide and high.
    pub(crate) fn whole((width, height): (u32, u32)) -> Bounds {
        Bounds {
            left: 0.0,
            top: 0.0,
            right: width as f32,
            bottom: height as f32,
        }
    }

    /// The box around `face` in a picture this wide and high.
    pub(crate) fn of(face: &Face, (width, height): (u32, u32)) -> Bounds {
        let (width, height) = (width as f32, height as f32);
        Bounds {
            left: face.top_left.x.share() * width,
            top: face.top_left.y.share() * height,
            right: face.bottom_right.x.share() * width,
            bottom: face.bottom_right.y.share() * height,
        }
    }

    pub(crate) fn width(&self) -> f32 {
        self.right - self.left
    }

    pub(crate) fn height(&self) -> f32 {
        self.bottom - self.top
    }

    /// Its shorter side: how large the face in it is.
    pub(crate) fn size(&self) -> f32 {
        self.width().min(self.height())
    }

    pub(crate) fn middle(&self) -> (f32, f32) {
        (
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        )
    }

    /// The part of it that is in `other` too.
    pub(crate) fn within(self, other: Bounds) -> Bounds {
        Bounds {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    /// What to show of the face in it: the face with some room around it.
    pub(crate) fn with_room(&self) -> Bounds {
        let (x, y) = self.middle();
        let reach = self.width().max(self.height()) * ROOM / 2.0;
        let y = y + self.height() * LOWER;
        Bounds {
            left: x - reach,
            top: y - reach,
            right: x + reach,
            bottom: y + reach,
        }
    }

    /// It, or a larger one around it that is not too small to be sent. Where
    /// `part` itself is, nothing would help.
    pub(crate) fn large_enough(self, part: Bounds) -> Bounds {
        if part.size() < LEAST {
            return self;
        }
        let spread = |(from, to): (f32, f32), (first, last): (f32, f32)| {
            let missing = LEAST - (to - from);
            if missing <= 0.0 {
                return (from, to);
            }
            let from = (from - missing / 2.0).clamp(first, last - LEAST);
            (from, from + LEAST)
        };
        let (left, right) = spread((self.left, self.right), (part.left, part.right));
        let (top, bottom) = spread((self.top, self.bottom), (part.top, part.bottom));
        Bounds {
            left,
            top,
            right,
            bottom,
        }
    }

    /// The whole pixels of `part`, itself whole pixels, that have some of it.
    /// One at least, for a box that is all outside.
    pub(crate) fn to_crop(self, part: Bounds) -> Crop {
        let inside = |at: f32, from: f32, to: f32| at.clamp(from, (to - 1.0).max(from));
        let left = inside(self.left.floor(), part.left, part.right);
        let top = inside(self.top.floor(), part.top, part.bottom);
        let (right, bottom) = (
            self.right.ceil().min(part.right),
            self.bottom.ceil().min(part.bottom),
        );
        Crop {
            x: left as u32,
            y: top as u32,
            width: ((right - left) as u32).max(1),
            height: ((bottom - top) as u32).max(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PART: Bounds = Bounds {
        left: 10.0,
        top: 10.0,
        right: 50.0,
        bottom: 40.0,
    };

    fn crop(left: f32, top: f32, right: f32, bottom: f32) -> (u32, u32, u32, u32) {
        let bounds = Bounds {
            left,
            top,
            right,
            bottom,
        };
        let crop = bounds.to_crop(PART);
        (crop.x, crop.y, crop.width, crop.height)
    }

    #[test]
    fn a_crop_is_whole_pixels_and_never_outside() {
        assert_eq!(crop(12.4, 15.0, 20.2, 30.0), (12, 15, 9, 15));
        assert_eq!(crop(-5.0, 0.0, 99.0, 99.0), (10, 10, 40, 30));
        assert_eq!(crop(60.0, 60.0, 70.0, 70.0), (49, 39, 1, 1));
        assert_eq!(crop(0.0, 0.0, 5.0, 5.0), (10, 10, 1, 1));
    }

    /// A small face at an edge gets what the picture has on the other side.
    #[test]
    fn a_crop_is_large_enough_to_be_sent_where_the_picture_is() {
        let part = Bounds::whole((640, 480));
        let sent = |left, top, right, bottom, part| {
            let small = Bounds {
                left,
                top,
                right,
                bottom,
            };
            let Crop {
                x,
                y,
                width,
                height,
            } = small.large_enough(part).to_crop(part);
            (x, y, width, height)
        };
        assert_eq!(sent(200.0, 100.0, 300.0, 200.0, part), (100, 0, 300, 300));
        assert_eq!(sent(0.0, 400.0, 80.0, 480.0, part), (0, 180, 300, 300));
        assert_eq!(sent(600.0, 0.0, 640.0, 350.0, part), (340, 0, 300, 350));
        let small = Bounds::whole((640, 200));
        assert_eq!(sent(200.0, 50.0, 300.0, 150.0, small), (200, 50, 100, 100));
    }
}
