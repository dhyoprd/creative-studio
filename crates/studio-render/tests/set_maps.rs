//! Ticket #340: how near what the virtual camera of a Set films is, pixel by pixel.
//! Every distance here is worked out by hand.

mod common;

use common::studio::*;
use serde_json::json;
use studio_core::{
    Camera, CameraKey, CameraPath, Format, MediaSpec, Millionths, Rational, SetItemId, SplatSpec,
};
use studio_render::{Eye, FilmError, SetFilm, View};

/// From the front.
const FRONT: (usize, f64) = (2, 1.0);

/// A map, and where it was taken from.
struct Map {
    view: View,
    size: (u32, u32),
    nearness: Vec<f32>,
}

impl Map {
    /// How near what covers the pixel is in which the point `at` of the world lies,
    /// `off` pixels to the right of it and down.
    fn beside(&self, at: [f64; 3], off: [f64; 2]) -> f32 {
        let (width, height) = self.size;
        let [x, y] = self.view.seen(at).expect("it is in front of the camera");
        let x = (x + 1.0) / 2.0 * f64::from(width) + off[0];
        let y = (1.0 - y) / 2.0 * f64::from(height) + off[1];
        self.nearness[(y as u32 * width + x as u32) as usize]
    }

    fn at(&self, at: [f64; 3]) -> f32 {
        self.beside(at, [0.0; 2])
    }
}

fn opened(studio: &Studio) -> Result<SetFilm, FilmError> {
    let file = |blob: &_| studio.files[blob].clone();
    SetFilm::open(&studio.set, studio.format, file, || true)
}

fn mapped(studio: &Studio, time: Rational) -> Map {
    let size = (studio.format.width(), studio.format.height());
    let mut view = studio.view(Eye::Lens);
    view.time = time;
    Map {
        view: view.view(f64::from(size.0) / f64::from(size.1)),
        size,
        nearness: opened(studio).unwrap().nearness(time).unwrap(),
    }
}

/// Checks that something is as near as what is `metres` away.
fn assert_away(nearness: f32, metres: f64) {
    let error = f64::from(nearness) * metres - 1.0;
    assert!(error.abs() < 1e-4, "{} isn't {metres} away", 1.0 / nearness);
}

#[test]
fn a_box_is_as_near_as_it_stands_from_each_side_and_around_it_is_nothing() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    for side in SIDES {
        for distance in [2.0, 3.5] {
            studio.film_with(before(ASIDE, side, distance));
            let map = mapped(&studio, Rational::ZERO);
            assert_away(map.at(ASIDE), distance - 0.5);
            // The corners of its front, to the pixel.
            let [from, to] = side_of(ASIDE, side, [1.0; 3]);
            let [a, b] = [from, to].map(|at| map.view.seen(at).unwrap());
            for (corner, other, seen) in [(from, b, a), (to, a, b)] {
                let inward = [(other[0] - seen[0]).signum(), (seen[1] - other[1]).signum()];
                let inside = map.beside(corner, inward.map(|way| way * 1.5));
                assert_away(inside, distance - 0.5);
                let outside = map.beside(corner, inward.map(|way| way * -1.5));
                assert_eq!(outside, 0.0, "beside {corner:?}");
            }
        }
    }
}

/// What is measured is how far ahead something is, and not how far from the lens.
#[test]
fn a_wall_across_the_view_is_as_near_everywhere_and_a_floor_comes_closer() {
    let [x, y, z] = ASIDE;
    let mut studio = Studio::new();
    let wall = studio.place(&painted(), [x, y, z - 4.5]);
    wall.piece.transform.scale = millionths([50.0, 50.0, 1.0]);
    let floor = studio.place(&painted(), [x, y - 1.5, z]);
    floor.piece.transform.scale = millionths([50.0, 1.0, 50.0]);
    studio.film_with(Camera {
        // Wide, so that the corners are much farther from it than the middle.
        focal_length: Millionths::new(12.0).unwrap(),
        ..before(ASIDE, FRONT, 0.0)
    });
    let map = mapped(&studio, Rational::ZERO);
    for right in [-3.5, 0.0, 3.5] {
        for up in [0.0, 1.0, 3.5] {
            assert_away(map.at([x + right, y + up, z - 4.0]), 4.0);
        }
    }
    // A pixel is of more than one distance there.
    for ahead in [2.0, 3.0] {
        let seen = 1.0 / f64::from(map.at([x, y - 1.0, z - ahead]));
        assert!((seen - ahead).abs() < 0.05, "{seen} and not {ahead}");
    }
}

#[test]
fn what_is_nearer_hides_what_is_behind_it_whichever_was_placed_first() {
    let [x, y, z] = ASIDE;
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    studio.place(&painted(), [x, y, z + 2.0]);
    studio.film_with(before(ASIDE, FRONT, 5.0));
    for _ in 0..2 {
        assert_away(mapped(&studio, Rational::ZERO).at(ASIDE), 2.5);
        studio.set.set_pieces.reverse();
    }
}

#[test]
fn only_what_is_more_than_half_solid_covers_what_is_behind_it() {
    let [x, y, z] = ASIDE;
    let of = |mode: &str, alpha: f32| plain([1.0, 0.0, 0.0, alpha], json!({ "alphaMode": mode }));
    for (glb, away) in [
        (of("BLEND", 0.5), 5.5),
        (of("BLEND", 0.6), 3.5),
        // Holes are where it is less than half solid, and the rest is there.
        (of("MASK", 0.4), 5.5),
        (of("MASK", 0.5), 3.5),
        (of("OPAQUE", 0.1), 3.5),
    ] {
        let mut studio = Studio::new();
        studio.place(&glb, ASIDE);
        studio.place(&painted(), [x, y, z - 2.0]);
        studio.film_with(before(ASIDE, FRONT, 4.0));
        assert_away(mapped(&studio, Rational::ZERO).at(ASIDE), away);
    }
}

/// Without the grid, the lights and all else that only helps whoever arranges it.
#[test]
fn nothing_is_in_it_but_what_stands_in_the_set() {
    let mut studio = Studio::new();
    studio.film_with(Camera::default());
    let map = mapped(&studio, Rational::ZERO);
    assert!(map.nearness.iter().all(|&near| near == 0.0));
}

#[test]
fn it_is_filmed_along_the_camera_path_in_the_size_that_is_asked_for() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    studio.format = Format::new(320, 90).unwrap();
    let [start, end] = [6.5, 2.5].map(|distance| before(ASIDE, FRONT, distance));
    let keys = [(0, start), (4, end)].map(|(at, camera)| CameraKey {
        time: Rational::whole(at),
        camera,
    });
    studio.set.camera = CameraPath::new(keys.into()).unwrap();
    for time in [0, 1, 2, 4, 9] {
        let time = Rational::whole(time);
        let map = mapped(&studio, time);
        assert_eq!(map.nearness.len(), 320 * 90);
        let front = ASIDE[2] + 0.5;
        let camera = studio.set.camera.at(time).position[2].value();
        assert_away(map.at(ASIDE), camera - front);
    }
}

#[test]
fn a_set_is_filmed_whole_or_not_at_all() {
    let refused = |studio: &Studio| match opened(studio) {
        Err(FilmError::SetPiece { name, reason }) => (name, reason),
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("it is filmed"),
    };
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    studio.place(b"no box", [0.0; 3]).piece.name = "Chair".to_owned();
    assert_eq!(refused(&studio).0, "Chair");

    let piece = &mut studio.set.set_pieces[1];
    let MediaSpec::Mesh(mesh) = &piece.media.spec else {
        unreachable!("a box is a mesh");
    };
    piece.media.spec = MediaSpec::Splat(SplatSpec {
        gaussians: 1,
        degree: 0,
        bounds: mesh.bounds,
        upright: Default::default(),
    });
    let (name, reason) = refused(&studio);
    assert_eq!((name.as_str(), reason.contains("splat")), ("Chair", true));
}

#[test]
fn whoever_gives_up_waits_for_nothing() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE).piece.id = SetItemId(7);
    let file = |blob: &_| studio.files[blob].clone();
    let opened = SetFilm::open(&studio.set, studio.format, file, || false);
    assert_eq!(opened.err(), Some(FilmError::Cancelled));
}
