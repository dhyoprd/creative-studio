//! Ticket #337: what the pointer is on in a picture of a Set, and where something
//! has to be put to stand there.

mod common;

use common::studio::*;
use serde_json::json;
use studio_core::{
    Camera, Color, Light, LightKind, LightSettings, Millionths, SetItemId, Transform,
};
use studio_render::{Eye, Orbit, Target, View, light_place};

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

fn is_near_to(found: [f64; 3], wanted: [f64; 3]) {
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
    let sun = light_place(&studio.set.lights[1].settings.kind);
    is_near_to(sun, [0.0, 3.0, 0.0]);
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
        studio.renderer.standing(point, size).unwrap()
    };
    is_near_to(standing([0.1, 1.0, 0.2]), [-0.1, 2.0, 0.1]);
    is_near_to(standing([2.0, 0.0, 1.0]), [1.8, 1.0, 0.9]);
    // On the side of the box it would hang: it stands before it.
    is_near_to(standing([0.1, 0.5, 0.5]), [-0.1, 1.0, 0.5]);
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
    // Turned by 45° it comes down on its edge.
    let found = falls([5.0, 4.0, 0.0], [0.0, 0.0, 0.382_683, 0.923_880]);
    assert!((found + 4.0 - 0.5_f64.sqrt()).abs() < 1e-5, "{found}");
}
