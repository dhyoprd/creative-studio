//! Ticket #337: what the pointer is on in a picture of a Set, and where something
//! has to be put to stand there.

mod common;

use common::studio::*;
use serde_json::json;
use studio_core::{
    Camera, Color, Light, LightKind, LightSettings, Millionths, SetItemId, Transform,
};
use studio_render::{Eye, Orbit, Target, View, light_position};

const REACH: [f64; 2] = [0.05; 2];

fn from_outside(orbit: Orbit) -> (Eye, View) {
    (Eye::Outside(orbit), View::outside(&orbit, 1.0))
}

/// From the front and above, at where the world begins.
const ABOVE: Orbit = Orbit {
    target: [0.0, 0.5, 0.0],
    distance: 8.0,
    around: 0.0,
    above: 0.6,
};

fn assert_near(found: [f64; 3], wanted: [f64; 3]) {
    let pairs = found.iter().zip(wanted);
    let is_near = pairs.into_iter().all(|(a, b)| (a - b).abs() < 1e-4);
    assert!(is_near, "{found:?} for {wanted:?}");
}

#[test]
fn the_nearest_is_under_the_pointer_in_either_view() {
    let [x, y, z] = ASIDE;
    let mut studio = Studio::new();
    let red = plain([1.0, 0.0, 0.0, 1.0], json!({}));
    studio.place(&red, [x + 0.5, y, z - 2.0]);
    studio.place(&red, ASIDE);
    let (far, near) = (SetItemId(1), SetItemId(2));
    let shown = studio.filmed(ASIDE, (2, 1.0), 4.0);
    let under = |studio: &Studio, at| studio.renderer.under(shown.view.seen(at).unwrap(), REACH);
    assert_eq!(under(&studio, ASIDE), Some(Target::Item(near)));
    let beside = [x + 0.95, y, z - 1.5];
    assert_eq!(under(&studio, beside), Some(Target::Item(far)));
    assert_eq!(under(&studio, [x - 0.9, y, z]), None);

    // From behind it is the other, and a turned and mirrored one is found too.
    studio.set.set_pieces[0].piece.transform = Transform {
        position: millionths([x, y, z - 2.0]),
        rotation: millionths([0.0, 0.0, 0.382_683, 0.923_880]),
        scale: millionths([-1.0, 1.0, 1.0]),
    };
    let shown = studio.filmed(ASIDE, (2, -1.0), 5.0);
    let under = |at| studio.renderer.under(shown.view.seen(at).unwrap(), REACH);
    assert_eq!(under(ASIDE), Some(Target::Item(far)));
    // Turned by 45°, it is higher in its middle and has no corners left.
    let back = z - 2.5;
    assert_eq!(under([x, y + 0.65, back]), Some(Target::Item(far)));
    assert_eq!(under([x + 0.45, y + 0.45, back]), None);
}

/// What isn't drawn of a surface isn't there for the pointer either.
#[test]
fn the_pointer_goes_through_backs_that_are_not_drawn() {
    let [x, y, z] = ASIDE;
    let mut studio = Studio::new();
    let red = [1.0, 0.0, 0.0, 1.0];
    studio.place(&plain(red, json!({})), ASIDE);
    studio.place(&plain(red, json!({})), [x, y, z - 2.0]);
    // From inside the first.
    let shown = studio.filmed(ASIDE, (2, 1.0), 0.0);
    let at = shown.view.seen([x, y, z - 1.5]).unwrap();
    let found = studio.renderer.under(at, REACH);
    assert_eq!(found, Some(Target::Item(SetItemId(2))));

    let both = plain(red, json!({ "doubleSided": true }));
    let blob = studio.keep(&both);
    studio.set.set_pieces[0].media.blob = blob;
    studio.filmed(ASIDE, (2, 1.0), 0.0);
    let found = studio.renderer.under(at, REACH);
    assert_eq!(found, Some(Target::Item(SetItemId(1))));
}

#[test]
fn lights_and_the_camera_are_found_where_they_are_drawn() {
    let mut studio = Studio::new();
    studio.film_with(Camera {
        position: millionths([-2.0, 1.0, 0.0]),
        rotation: millionths([0.0, 0.0, 0.0, 1.0]),
        ..Camera::default()
    });
    let light = |id, kind| Light {
        id: SetItemId(id),
        name: "Light".to_owned(),
        settings: LightSettings {
            kind,
            color: Color::WHITE,
            brightness: Millionths::ONE,
        },
    };
    let down = millionths([0.0, -1.0, 0.0]);
    studio.set.lights = vec![
        light(
            1,
            LightKind::Point {
                position: millionths([2.0, 1.0, 0.0]),
            },
        ),
        light(2, LightKind::Directional { direction: down }),
    ];
    let (eye, view) = from_outside(Orbit {
        above: 0.2,
        ..ABOVE
    });
    studio.shown(eye);
    let under = |at| studio.renderer.under(view.seen(at).unwrap(), REACH);
    assert_eq!(under([-2.0, 1.0, 0.0]), Some(Target::Camera));
    assert_eq!(under([-2.0, 1.0, -0.6]), Some(Target::Camera));
    assert_eq!(under([2.0, 1.0, 0.0]), Some(Target::Item(SetItemId(1))));
    let sun = light_position(&studio.set.lights[1].settings.kind);
    assert_near(sun, [0.0, 3.0, 0.0]);
    assert_eq!(under([0.0, 2.5, 0.0]), Some(Target::Item(SetItemId(2))));
    assert_eq!(under([0.0, 1.5, 0.0]), None);

    // What is before one hides it, and through the lens there is none.
    let red = plain([1.0, 0.0, 0.0, 1.0], json!({}));
    studio.place(&red, [1.9, 1.1, 1.0]).piece.id = SetItemId(3);
    studio.shown(eye);
    let at = view.seen([2.0, 1.0, 0.0]).unwrap();
    let found = studio.renderer.under(at, REACH);
    assert_eq!(found, Some(Target::Item(SetItemId(3))));
    studio.set.set_pieces.clear();
    let shown = studio.filmed([2.0, 1.0, 0.0], (2, 1.0), 2.0);
    let at = shown.view.seen([2.0, 1.0, 0.0]).unwrap();
    assert_eq!(studio.renderer.under(at, REACH), None);
}

#[test]
fn something_stands_on_what_is_under_the_pointer_or_on_the_ground() {
    let mut studio = Studio::new();
    let white = plain([1.0; 4], json!({}));
    studio.place(&white, [0.0, 0.5, 0.0]);
    let (eye, view) = from_outside(ABOVE);
    studio.shown(eye);
    // Its own space begins at a corner of its base.
    let size = [[0.0, -1.0, 0.0], [0.4, 1.0, 0.2]];
    let standing = |at| {
        let point = view.seen(at).unwrap();
        studio.renderer.position_on(point, size).unwrap()
    };
    assert_near(standing([0.1, 1.0, 0.2]), [-0.1, 2.0, 0.1]);
    assert_near(standing([2.0, 0.0, 1.0]), [1.8, 1.0, 0.9]);
    // A wall beside is no floor, however much of it is under it.
    let wall = studio.place(&white, [0.5, 1.5, 1.0]);
    wall.piece.transform.scale = millionths([0.1, 3.0, 1.0]);
    studio.shown(eye);
    let standing = |at| {
        let point = view.seen(at).unwrap();
        studio.renderer.position_on(point, size).unwrap()
    };
    // On the side of the box it would hang: it stands before it.
    assert_near(standing([0.1, 0.5, 0.5]), [-0.1, 1.0, 0.5]);
}

#[test]
fn what_is_dropped_lands_on_the_highest_that_is_below_it() {
    let mut studio = Studio::new();
    let white = plain([1.0; 4], json!({}));
    studio.place(&white, [0.0, 0.5, 0.0]);
    studio.place(&white, [0.0, 1.5, 3.0]);
    studio.place(&white, [0.0, 7.0, 0.0]);
    let (eye, _) = from_outside(ABOVE);
    let dropped = SetItemId(4);
    let mut falls = |position, rotation: [f64; 4]| {
        let transform = Transform {
            position: millionths(position),
            rotation: millionths(rotation),
            ..Transform::default()
        };
        studio.set.set_pieces.truncate(3);
        studio.place(&white, [0.0; 3]).piece.transform = transform;
        studio.shown(eye);
        studio.renderer.to_the_floor(dropped).unwrap()
    };
    let still = [0.0, 0.0, 0.0, 1.0];
    for (position, by) in [
        // On the box, if only by an edge, and not on what is above.
        ([0.0, 4.0, 0.0], -2.5),
        ([0.9, 4.0, 0.9], -2.5),
        // Beside it, where it only touches it, and under the ground.
        ([1.0, 4.0, 0.0], -3.5),
        ([5.0, -2.0, 0.0], 2.5),
        // It stands there already.
        ([0.0, 1.5, 0.0], 0.0),
        ([0.0, 2.5, 3.0], 0.0),
    ] {
        let found = falls(position, still);
        assert!((found - by).abs() < 1e-5, "{position:?}: {found}");
    }
    // A little sunk into the box it comes up, and deep in it goes down.
    assert!((falls([0.0, 1.3, 0.0], still) - 0.2).abs() < 1e-5);
    assert!((falls([0.0, 0.9, 0.0], still) + 0.4).abs() < 1e-5);
    // Turned by 45° it comes down on its edge.
    let found = falls([5.0, 4.0, 0.0], [0.0, 0.0, 0.382_683, 0.923_880]);
    assert!((found + 4.0 - 0.5_f64.sqrt()).abs() < 1e-5, "{found}");
}

/// Seen from above, something long that is turned has no more under it than there is.
#[test]
fn what_is_beside_something_turned_does_not_hold_it_up() {
    let mut studio = Studio::new();
    let white = plain([1.0; 4], json!({}));
    studio.place(&white, [1.6, 0.5, 1.6]);
    let wall = studio.place(&white, [0.0, 4.0, 0.0]);
    let eighth = std::f64::consts::FRAC_PI_8;
    wall.piece.transform = Transform {
        position: millionths([0.0, 4.0, 0.0]),
        // To the left, so that it runs from the back left to the front right.
        rotation: millionths([0.0, -eighth.sin(), 0.0, eighth.cos()]),
        scale: millionths([5.0, 1.0, 0.1]),
    };
    let (eye, _) = from_outside(ABOVE);
    studio.shown(eye);
    let falls = studio.renderer.to_the_floor(SetItemId(2)).unwrap();
    assert!((falls + 2.5).abs() < 1e-5, "it is over the box: {falls}");
    studio.set.set_pieces[1].piece.transform.rotation[1] = Millionths::new(eighth.sin()).unwrap();
    studio.shown(eye);
    let falls = studio.renderer.to_the_floor(SetItemId(2)).unwrap();
    assert!((falls + 3.5).abs() < 1e-5, "it is beside the box: {falls}");
}

#[test]
fn nothing_stands_on_what_is_seen_from_below() {
    let mut studio = Studio::new();
    let ceiling = plain([1.0; 4], json!({ "doubleSided": true }));
    let slab = studio.place(&ceiling, [0.0, 4.0, 0.0]);
    slab.piece.transform.scale = millionths([6.0, 0.1, 6.0]);
    studio.film_with(Camera {
        position: millionths([0.0, 1.5, 4.0]),
        // Up by about 30°.
        rotation: millionths([0.258_819, 0.0, 0.0, 0.965_926]),
        ..Camera::default()
    });
    let shown = studio.shown(Eye::Lens);
    let point = shown.view.seen([0.5, 3.95, 0.5]).unwrap();
    let size = [[-0.5, 0.0, -0.5], [0.5, 1.0, 0.5]];
    let at = studio.renderer.position_on(point, size).unwrap();
    assert_near(at, [0.5, 0.0, 0.5]);
}
