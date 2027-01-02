//! A picture of one 3D Asset by itself, to tell it from others by and to see how
//! large it is.

use std::path::PathBuf;

use studio_core::{
    Asset, AssetId, BoundingBox, CameraPath, Color, Correction, Environment, EnvironmentKind,
    Format, Light, LightKind, LightSettings, MediaRef, Millionths, Rational, ResolvedEnvironment,
    ResolvedSet, ResolvedSetPiece, SetItemId, SetPiece, Transform,
};

use super::drawing::Drawing;
use super::{DrawState, Eye, SetRenderer, SetView, Targets, spec_bounds};
use crate::compositor::check_size;
use crate::renderer::RenderError;
use crate::view::{Orbit, values};

/// From where it is seen: from its front, a little to its left and above.
const ALONE: [f64; 2] = [0.6, 0.35];
/// The same beside a person, where more of both is seen from ahead.
const BESIDE: [f64; 2] = [0.3, 0.12];
/// How many times as far away the eye is as it has to be, so that there is some room
/// around.
const ROOM_AROUND: f64 = 1.08;
/// How much room there is between the Asset and a person, and how wide and high one
/// is, in metres.
const ROOM: f64 = 0.3;
const PERSON: [f64; 2] = [0.64, 1.75];

/// What a picture of an Asset shows. Two that are equal are the same picture.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AssetPicture {
    media: MediaRef,
    correction: Correction,
    beside_a_person: bool,
}

/// What there is of a picture of an Asset.
#[derive(Debug, Clone, PartialEq)]
pub enum Pictured<Texture> {
    /// Nothing until the Asset is read.
    Waiting,
    Drawn(Texture),
    /// Nothing, for this reason.
    Refused(String),
}

impl<Texture> Pictured<Texture> {
    /// The same with what `with` makes of the texture.
    pub fn map<Other>(self, with: impl FnOnce(Texture) -> Other) -> Pictured<Other> {
        match self {
            Pictured::Waiting => Pictured::Waiting,
            Pictured::Drawn(texture) => Pictured::Drawn(with(texture)),
            Pictured::Refused(why) => Pictured::Refused(why),
        }
    }
}

impl AssetPicture {
    /// `asset` by itself. How large it is can't be told from that.
    pub fn alone(asset: &Asset) -> AssetPicture {
        AssetPicture {
            media: asset.media(),
            correction: Correction {
                scale: Millionths::ONE,
                ..asset.correction
            },
            beside_a_person: false,
        }
    }

    /// `asset` with a person to its right who stands as low as it does.
    pub fn beside_a_person(asset: &Asset) -> AssetPicture {
        AssetPicture {
            media: asset.media(),
            correction: asset.correction,
            beside_a_person: true,
        }
    }

    /// The picture of `set`, `aspect` times as wide as high, with what is beside the
    /// Asset in it. `bounds` are of the Asset, in its own space.
    fn view(&self, set: ResolvedSet, bounds: BoundingBox, aspect: f64) -> (SetView, Drawing) {
        let BoundingBox { from, to } = bounds.corrected(&self.correction);
        let (mut from, mut to) = (values(from), values(to));
        let mut drawing = Drawing::default();
        if self.beside_a_person {
            let [wide, high] = PERSON;
            let x = to[0] + ROOM + wide / 2.0;
            drawing.person([x, from[1], (from[2] + to[2]) / 2.0]);
            to[0] = x + wide / 2.0;
            to[1] = to[1].max(from[1] + high);
        }
        for axis in 0..3 {
            // Also for what is flat there is somewhere to look from.
            let middle = (from[axis] + to[axis]) / 2.0;
            from[axis] = from[axis].min(middle - 1e-4);
            to[axis] = to[axis].max(middle + 1e-4);
        }
        let way = if self.beside_a_person { BESIDE } else { ALONE };
        let mut orbit = Orbit::about([from, to], way, aspect);
        orbit.distance *= ROOM_AROUND;
        let view = SetView {
            set,
            time: Rational::ZERO,
            format: Format::new(2, 2).expect("it is a Format"),
            eye: Eye::Outside(orbit),
            selected: None,
        };
        (view, drawing)
    }

    /// The Asset where a world begins, in even light with more from the eye's left.
    fn set(&self) -> ResolvedSet {
        let share = |number: f64| Millionths::new(number).unwrap_or_default();
        ResolvedSet {
            camera: CameraPath::default(),
            set_pieces: vec![ResolvedSetPiece {
                piece: SetPiece {
                    id: SetItemId(1),
                    name: String::new(),
                    asset: AssetId::UNSET,
                    transform: Transform::default(),
                },
                media: self.media.clone(),
                correction: self.correction,
            }],
            lights: vec![Light {
                id: SetItemId(2),
                name: String::new(),
                settings: LightSettings {
                    kind: LightKind::Directional {
                        direction: [share(0.36), share(-0.64), share(-0.68)],
                    },
                    color: Color::WHITE,
                    brightness: share(2.2),
                },
            }],
            environment: Some(ResolvedEnvironment {
                environment: Environment {
                    kind: EnvironmentKind::Color(Color([share(0.16), share(0.17), share(0.19)])),
                    brightness: Millionths::ONE,
                },
                media: None,
            }),
        }
    }
}

impl SetRenderer {
    /// A picture of an Asset, `size` pixels large, in a texture of its own. What was
    /// drawn of a Set stays as it is. `file` says where the Asset's bytes are, once
    /// that is known, or why nobody will know.
    pub fn picture_asset(
        &self,
        of: &AssetPicture,
        size: (u32, u32),
        file: Option<Result<PathBuf, String>>,
    ) -> Result<Pictured<wgpu::Texture>, RenderError> {
        check_size(&self.gpu, size.0, size.1)?;
        let aspect = f64::from(size.0) / f64::from(size.1);
        let set = of.set();
        let (states, held) = self.pieces(&set, |_| file.clone());
        match states.into_iter().next() {
            Some(DrawState::Drawn) => {}
            Some(DrawState::Refused(why)) => return Ok(Pictured::Refused(why)),
            Some(DrawState::Waiting) | None => return Ok(Pictured::Waiting),
        }
        let targets = Targets::new(&self.gpu, size.0, size.1);
        // A few that are far from all else would leave a splat hardly to be seen.
        let extent = held.splats.iter().next().map(|splat| splat.upload.extent());
        let extent = extent.map(|corners| {
            let [from, to] = corners
                .map(|corner| corner.map(|part| Millionths::new(part.into()).unwrap_or_default()));
            BoundingBox { from, to }
        });
        let bounds = extent.unwrap_or_else(|| spec_bounds(&of.media.spec));
        let (view, drawing) = of.view(set, bounds, aspect);
        self.paint(&view, &view.view(aspect), drawing, &held, &targets);
        drop(held);
        self.gpu.meshes.make_room_beside_what_is_awaited();
        self.gpu.splats.make_room_beside_what_is_awaited();
        Ok(Pictured::Drawn(targets.texture))
    }
}
