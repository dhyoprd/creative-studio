//! Pictures in linear light, as [`PixelFormat::RgbaF32`] holds them: 1 is
//! white, and a lamp is as much brighter as it is.
//!
//! [`PixelFormat::RgbaF32`]: studio_core::PixelFormat::RgbaF32

use crate::size::fit;

/// A picture of straight alpha: a colour is as bright as if nothing could be
/// seen through it. Where nothing covers anything, it is the light that is there
/// all the same, such as a flame's. Every number in it is finite.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LinearPicture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixels: Vec<[f32; 4]>,
}

/// The largest number that OpenEXR's short format holds, for what went over it.
const BRIGHTEST_HALF: f32 = 65504.0;

/// A pixel of the light that reaches the eye and how much of it covers what is
/// behind, as a [`LinearPicture`] holds it.
pub(crate) fn straight([r, g, b]: [f32; 3], alpha: f32) -> [f32; 4] {
    match alpha > 0.0 {
        true => [r / alpha, g / alpha, b / alpha, alpha],
        false => [r, g, b, 0.0],
    }
}

/// The light of a pixel that reaches the eye, and its alpha.
fn reaching([r, g, b, alpha]: [f32; 4]) -> [f32; 4] {
    match alpha > 0.0 {
        true => [r * alpha, g * alpha, b * alpha, alpha],
        false => [r, g, b, 0.0],
    }
}

impl LinearPicture {
    /// A picture of what was decoded, whose colours are as they are.
    pub(crate) fn new(width: u32, height: u32, mut pixels: Vec<[f32; 4]>) -> LinearPicture {
        for number in pixels.iter_mut().flatten() {
            if !number.is_finite() {
                *number = match *number {
                    f32::INFINITY => BRIGHTEST_HALF,
                    _ => 0.0,
                };
            }
        }
        LinearPicture {
            width,
            height,
            pixels,
        }
    }

    /// What a picture for the screen shows, whose colours are sRGB from 0 to 1.
    pub(crate) fn of_srgb(width: u32, height: u32, samples: &[f32]) -> LinearPicture {
        let pixels = samples.as_chunks::<4>().0.iter();
        let light = pixels.map(|[r, g, b, a]| match *a > 0.0 {
            true => [to_light(*r), to_light(*g), to_light(*b), *a],
            // A colour that nobody sees shines on nothing.
            false => [0.0; 4],
        });
        LinearPicture::new(width, height, light.collect())
    }

    /// The picture with each colour as `change` makes it.
    pub(crate) fn in_other_colors(
        mut self,
        change: impl Fn([f32; 3]) -> [f32; 3],
    ) -> LinearPicture {
        for pixel in &mut self.pixels {
            let [r, g, b, _] = *pixel;
            [pixel[0], pixel[1], pixel[2]] = change([r, g, b]);
        }
        LinearPicture::new(self.width, self.height, self.pixels)
    }

    /// The picture at the largest size within `max`, if it is larger. Each
    /// pixel has as much light as all that it covers.
    pub(crate) fn within(self, max: Option<(u32, u32)>) -> LinearPicture {
        let (width, height) = fit(self.width, self.height, max);
        if (width, height) == (self.width, self.height) {
            return self;
        }
        let columns = covers(self.width, width);
        let rows = covers(self.height, height);
        // One side at a time.
        let narrow: Vec<[f32; 4]> = (self.pixels)
            .chunks_exact(self.width as usize)
            .flat_map(|row| columns.iter().map(|cover| cover.mean(|x| reaching(row[x]))))
            .collect();
        let at = |x: usize, y: usize| narrow[y * width as usize + x];
        let pixels = rows
            .iter()
            .flat_map(|cover| (0..width as usize).map(move |x| cover.mean(|y| at(x, y))))
            .map(|[r, g, b, alpha]| straight([r, g, b], alpha))
            .collect();
        LinearPicture {
            width,
            height,
            pixels,
        }
    }

    /// The samples of [`RgbaF32`](studio_core::PixelFormat::RgbaF32).
    pub(crate) fn samples(&self) -> Vec<u8> {
        let mut samples = Vec::with_capacity(self.pixels.len() * 16);
        for number in self.pixels.iter().flatten() {
            samples.extend_from_slice(&number.to_le_bytes());
        }
        samples
    }

    /// The picture as a screen shows it, in RGBA. Whatever is brighter than
    /// white is white.
    pub(crate) fn rgba(&self) -> Vec<u8> {
        let byte = |share: f32| (share.clamp(0.0, 1.0) * 255.0).round() as u8;
        let pixels = self.pixels.iter();
        pixels
            .flat_map(|[r, g, b, a]| {
                [
                    byte(from_light(*r)),
                    byte(from_light(*g)),
                    byte(from_light(*b)),
                    byte(*a),
                ]
            })
            .collect()
    }
}

/// Which pixels one covers of a longer row, and how much of each.
struct Cover {
    first: usize,
    shares: Vec<f32>,
}

impl Cover {
    fn mean(&self, at: impl Fn(usize) -> [f32; 4]) -> [f32; 4] {
        let mut sum = [0.0; 4];
        for (index, share) in self.shares.iter().enumerate() {
            for (sum, number) in sum.iter_mut().zip(at(self.first + index)) {
                *sum += share * number;
            }
        }
        sum
    }
}

/// What each of `to` pixels covers of `from`, which are no fewer.
fn covers(from: u32, to: u32) -> Vec<Cover> {
    let step = f64::from(from) / f64::from(to);
    (0..to)
        .map(|index| {
            let start = f64::from(index) * step;
            let end = (start + step).min(f64::from(from));
            let first = start.floor();
            let shares = (first as usize..end.ceil() as usize).map(|pixel| {
                let covered = end.min(pixel as f64 + 1.0) - start.max(pixel as f64);
                (covered / (end - start)) as f32
            });
            Cover {
                first: first as usize,
                shares: shares.collect(),
            }
        })
        .collect()
}

/// sRGB's curve, from a sample to light.
fn to_light(sample: f32) -> f32 {
    match sample {
        ..=0.04045 => sample / 12.92,
        _ => ((sample + 0.055) / 1.055).powf(2.4),
    }
}

/// The same back.
fn from_light(light: f32) -> f32 {
    match light {
        ..=0.003_130_8 => light * 12.92,
        _ => 1.055 * light.powf(1.0 / 2.4) - 0.055,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_smaller_picture_has_as_much_light() {
        let lamp = |x: u32| match x {
            3 => [600.0, 0.0, 6.0, 1.0],
            _ => [0.0, 1.0, 0.0, 1.0],
        };
        let pixels = (0..7 * 3).map(|at| lamp(at % 7)).collect();
        let picture = LinearPicture::new(7, 3, pixels);
        let light = |picture: &LinearPicture| {
            let sum: f32 = picture.pixels.iter().map(|pixel| pixel[0]).sum();
            sum / picture.pixels.len() as f32
        };

        let small = picture.clone().within(Some((3, 3)));

        assert_eq!((small.width, small.height), (3, 1));
        assert!((light(&small) - light(&picture)).abs() < 1e-2);
        assert!(
            small
                .pixels
                .iter()
                .all(|pixel| (pixel[3] - 1.0).abs() < 1e-6)
        );
    }

    /// What can be seen through counts as much as it covers, or there would be a
    /// seam around every cut-out.
    #[test]
    fn a_smaller_cut_out_keeps_its_colours() {
        let red = [0.5, 0.0, 0.0, 1.0];
        let nearly_gone = [100.0, 100.0, 100.0, 1e-4];
        let pixels = vec![red, nearly_gone, red, [0.0; 4]];

        let small = LinearPicture::new(4, 1, pixels).within(Some((2, 1)));

        let [seam, edge] = small.pixels[..] else {
            panic!("expected two pixels, got {small:?}");
        };
        assert!((edge[0] - 0.5).abs() < 1e-6 && edge[3] == 0.5, "{edge:?}");
        assert!((seam[0] - 0.51).abs() < 0.01, "{seam:?}");
        assert!(seam[1] < 0.02, "{seam:?}");
        // A flame covers nothing, and still shines.
        let flame = vec![[8.0, 4.0, 0.0, 0.0], [0.0; 4]];
        let small = LinearPicture::new(2, 1, flame).within(Some((1, 1)));
        assert_eq!(small.pixels, [[4.0, 2.0, 0.0, 0.0]]);
    }

    #[test]
    fn a_screen_shows_every_shade_it_had() {
        // A pixel without alpha has no shade.
        let shades = 1..=255_u8;
        let samples: Vec<f32> = (shades.clone())
            .map(|shade| f32::from(shade) / 255.0)
            .flat_map(|share| [share, 0.0, 1.0, share])
            .collect();

        let shown = LinearPicture::of_srgb(255, 1, &samples).rgba();

        for (shade, pixel) in shades.zip(shown.chunks(4)) {
            assert_eq!(pixel, [shade, 0, 255, shade]);
        }
    }

    #[test]
    fn what_is_no_number_is_dark_and_what_is_endless_is_very_bright() {
        let picture = LinearPicture::new(
            1,
            1,
            vec![[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0]],
        );

        assert_eq!(picture.pixels, [[0.0, 65504.0, 0.0, 1.0]]);
        assert_eq!(picture.rgba(), [0, 255, 0, 255]);
    }
}
