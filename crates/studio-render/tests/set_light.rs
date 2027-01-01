//! Ticket #335: the lights and the environment of a Set light its meshes, and the
//! environment is seen behind them. What a surface gives back is worked out here
//! by glTF's own formulas.

mod common;

use std::f64::consts::PI;

use common::panorama::Panorama;
use common::studio::*;
use serde_json::json;
use studio_core::{
    AssetId, Color, Environment, EnvironmentKind, ImageSpec, Light, LightKind, LightSettings,
    MediaRef, MediaSpec, Millionths, ResolvedEnvironment, SetItemId,
};
use studio_render::{DrawState, Eye, Orbit};

type Vector = [f64; 3];

fn dot(a: Vector, b: Vector) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn unit(vector: Vector) -> Vector {
    let length = dot(vector, vector).sqrt();
    vector.map(|part| part / length)
}

/// What a grey surface that is no metal gives back of light of 1 from `to_light` to
/// `to_eye`: appendix B of glTF 2.0, by its own names.
fn given_back(color: f64, roughness: f64, n: Vector, to_light: Vector, to_eye: Vector) -> f64 {
    let (l, v) = (unit(to_light), unit(to_eye));
    let h = unit([l[0] + v[0], l[1] + v[1], l[2] + v[2]]);
    let [nl, nv, nh, vh] = [dot(n, l), dot(n, v), dot(n, h), dot(v, h)];
    if nl <= 0.0 {
        return 0.0;
    }
    let a2 = roughness.powi(4);
    let d = a2 / (PI * (nh * nh * (a2 - 1.0) + 1.0).powi(2));
    let f = 0.04 + 0.96 * (1.0 - vh).powi(5);
    // Smith's term for both of them together, as both are hidden by the same.
    let root = |x: f64| (a2 + (1.0 - a2) * x * x).sqrt();
    let both = 2.0 * nl * nv / (nl * root(nv) + nv * root(nl));
    ((1.0 - f) * color / PI + f * d * both / (4.0 * nl * nv)) * nl
}

/// Linear light as the picture has it.
fn encoded(light: f64) -> u8 {
    let light = light.clamp(0.0, 1.0);
    let encoded = match light <= 0.003_130_8 {
        true => light * 12.92,
        false => 1.055 * light.powf(1.0 / 2.4) - 0.055,
    };
    (encoded * 255.0).round() as u8
}

/// A white box that is as rough as can be.
fn white() -> Vec<u8> {
    let material = json!({ "pbrMetallicRoughness": { "metallicFactor": 0.0 } });
    a_box(&material, WHITE, &[])
}

fn light(kind: LightKind, brightness: f64) -> Light {
    Light {
        id: SetItemId(100),
        name: "Light".to_owned(),
        settings: LightSettings {
            kind,
            color: Color::WHITE,
            brightness: Millionths::new(brightness).unwrap(),
        },
    }
}

fn colored(light: Light, color: Vector) -> Light {
    Light {
        settings: LightSettings {
            color: Color(millionths(color)),
            ..light.settings
        },
        ..light
    }
}

/// From straight before the box towards its right, by so many degrees.
fn from_the_right(degrees: f64) -> Vector {
    let (sin, cos) = degrees.to_radians().sin_cos();
    [sin, 0.0, cos]
}

const FRONT: (usize, f64) = (2, 1.0);
const AHEAD: Vector = [0.0, 0.0, 1.0];

/// What the middle of the front of a white box at [`ASIDE`] looks like from before
/// it.
fn front_in(lights: Vec<Light>) -> Rgb {
    let mut studio = Studio::new();
    studio.place(&white(), ASIDE);
    studio.set.lights = lights;
    studio.filmed(ASIDE, FRONT, 3.0).at(ASIDE)
}

#[test]
fn a_directional_light_shines_the_same_way_everywhere() {
    for degrees in [0.0, 30.0, 60.0, 80.0, 95.0, 180.0] {
        let from = from_the_right(degrees);
        let direction = millionths(from.map(|part| -part));
        let found = front_in(vec![light(LightKind::Directional { direction }, 1.5)]);
        let wanted = encoded(1.5 * given_back(1.0, 1.0, AHEAD, from, AHEAD));
        assert!(
            is_near(found, [wanted; 3], 1),
            "{degrees}: {found:?} for {wanted}"
        );
    }
}

#[test]
fn a_point_light_falls_off_with_the_square_of_how_far_it_is() {
    let [x, y, z] = ASIDE;
    for (away, aside) in [(0.5, 0.0), (1.0, 0.0), (2.0, 0.0), (1.0, 1.0), (1.5, -2.0)] {
        // The front is half a metre before the middle.
        let to_light = [aside, 0.0, away];
        let position = millionths([x + aside, y, z + 0.5 + away]);
        let squared = dot(to_light, to_light);
        let brightness = 1.2 * squared.min(2.0);
        let found = front_in(vec![light(LightKind::Point { position }, brightness)]);
        let given = given_back(1.0, 1.0, AHEAD, to_light, AHEAD);
        let wanted = encoded(brightness / squared * given);
        assert!(
            is_near(found, [wanted; 3], 1),
            "{away}, {aside}: {found:?} for {wanted}"
        );
    }
}

#[test]
fn a_spot_light_is_full_within_its_cone_and_fades_to_its_edge() {
    let [x, y, z] = ASIDE;
    let position = millionths([x, y, z + 2.5]);
    let (inner, outer) = (10.0_f64, 30.0_f64);
    for off in [0.0, 9.0, 15.0, 20.0, 25.0, 31.0, 90.0] {
        // It shines past the middle by that many degrees.
        let (sin, cos) = f64::to_radians(off).sin_cos();
        let kind = LightKind::Spot {
            position,
            direction: millionths([sin, 0.0, -cos]),
            inner: Millionths::new(inner).unwrap(),
            outer: Millionths::new(outer).unwrap(),
        };
        let found = front_in(vec![light(kind, 8.0)]);
        let [full, none] = [inner, outer].map(|angle| angle.to_radians().cos());
        let share = ((cos - none) / (full - none)).clamp(0.0, 1.0).powi(2);
        let given = given_back(1.0, 1.0, AHEAD, AHEAD, AHEAD);
        let wanted = encoded(8.0 / 4.0 * share * given);
        assert!(
            is_near(found, [wanted; 3], 2),
            "{off}: {found:?} for {wanted}"
        );
    }
}

#[test]
fn the_narrowest_spot_light_is_as_bright_as_any() {
    let [x, y, z] = ASIDE;
    // A narrower one is smaller than a pixel here.
    for outer in [1.0, 2.0] {
        let kind = LightKind::Spot {
            position: millionths([x, y, z + 2.5]),
            direction: millionths([0.0, 0.0, -1.0]),
            inner: Millionths::ZERO,
            outer: Millionths::new(outer).unwrap(),
        };
        let found = front_in(vec![light(kind, 8.0)]);
        let wanted = encoded(8.0 / 4.0 * given_back(1.0, 1.0, AHEAD, AHEAD, AHEAD));
        assert!(
            is_near(found, [wanted; 3], 8),
            "{outer}: {found:?} for {wanted}"
        );
    }
}

#[test]
fn lights_add_up_in_their_colours_and_cast_no_shadows() {
    let [x, y, z] = ASIDE;
    let shines = |color| {
        let direction = millionths([0.0, 0.0, -1.0]);
        colored(light(LightKind::Directional { direction }, 1.0), color)
    };
    let given = given_back(1.0, 1.0, AHEAD, AHEAD, AHEAD);
    let found = front_in(vec![
        shines([1.0, 0.25, 0.0]),
        shines([0.0, 0.5, 2.0 / 3.0]),
    ]);
    let wanted = [1.0, 0.75, 2.0 / 3.0].map(|share| encoded(share * given));
    assert!(is_near(found, wanted, 1), "{found:?} for {wanted:?}");

    // Another box is in the way of the light, which counts for nothing.
    let mut studio = Studio::new();
    studio.place(&white(), ASIDE);
    studio.place(&white(), [x, y, z + 20.0]);
    studio.set.lights = vec![shines([1.0; 3])];
    let shown = studio.filmed(ASIDE, FRONT, 3.0);
    assert!(is_near(shown.at(ASIDE), [encoded(given); 3], 1));
    // What no light shines on is black, as there is some.
    let behind = studio.filmed(ASIDE, (2, -1.0), 3.0);
    assert_eq!(behind.at(ASIDE), [0; 3]);
}

/// Bumps lean to where the picture says, whichever way the box stands.
#[test]
fn bumps_face_the_light_they_lean_to() {
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let lean = 218; // half, as a picture of bumps has it
    let pictures = [[lean, 128, lean], [128, lean, lean]].map(|lean| four_by([lean; 4]));
    let material = |picture: usize| {
        json!({
            "pbrMetallicRoughness": { "metallicFactor": 0.0 },
            "normalTexture": { "index": picture },
        })
    };
    let right = [half, 0.0, half];
    let up = [0.0, half, half];
    for tangent in [None, Some([1.0, 0.0, 0.0, 1.0])] {
        for (picture, mirrors, from, normal) in [
            (0, false, right, right),
            (0, false, up, right),
            (1, false, up, up),
            (1, false, right, up),
            // The picture grows to the left there.
            (0, true, right, [-half, 0.0, half]),
            (1, true, up, up),
        ] {
            let mut studio = Studio::new();
            let glb = a_box_along(tangent, &material(picture), WHITE, &pictures);
            let transform = &mut studio.place(&glb, ASIDE).piece.transform;
            if mirrors {
                transform.scale = millionths([-1.0, 1.0, 1.0]);
            }
            let direction = millionths(from.map(|part| -part));
            studio.set.lights = vec![light(LightKind::Directional { direction }, 2.0)];
            let found = studio.filmed(ASIDE, FRONT, 3.0).at(ASIDE);
            let wanted = encoded(2.0 * given_back(1.0, 1.0, normal, from, AHEAD));
            assert!(
                is_near(found, [wanted; 3], 3),
                "{picture} {mirrors} {tangent:?} from {from:?}: {found:?} for {wanted}"
            );
        }
    }
}

fn surrounded(studio: &mut Studio, kind: EnvironmentKind, brightness: f64) {
    studio.set.environment = Some(ResolvedEnvironment {
        environment: Environment {
            kind,
            brightness: Millionths::new(brightness).unwrap(),
        },
        media: None,
    });
}

#[test]
fn a_flat_colour_lights_evenly_and_is_seen_behind_everything() {
    let mut studio = Studio::new();
    studio.place(&white(), ASIDE);
    let color = Color(millionths([0.2, 0.5, 0.8]));
    surrounded(&mut studio, EnvironmentKind::Color(color), 0.5);
    let wanted = [0.1, 0.25, 0.4].map(encoded);
    for side in SIDES {
        let shown = studio.filmed(ASIDE, side, 3.0);
        assert!(is_near(shown.at(ASIDE), wanted, 1), "{:?}", shown.at(ASIDE));
        let corner: Rgb = shown.frame.data[..3].try_into().unwrap();
        assert!(is_near(corner, wanted, 1), "{corner:?} for {wanted:?}");
    }
}

const PIXELS: (u32, u32) = (256, 128);

/// Surrounds the Set with a panorama that has light of `even` from everywhere, and
/// of `light` from a place in its middle, 4 by 4 pixels large.
fn under(studio: &mut Studio, lights: (f32, f32), turn: f64, brightness: f64) {
    under_one_from(PIXELS.1 / 2 - 2, studio, lights, turn, brightness);
}

/// The same, with the place from this row on.
fn under_one_from(
    row: u32,
    studio: &mut Studio,
    (even, light): (f32, f32),
    turn: f64,
    brightness: f64,
) {
    let (width, height) = PIXELS;
    let panorama = Panorama {
        width,
        height,
        even,
        light,
        bright: [[width / 2 - 2, row], [width / 2 + 2, row + 4]],
    };
    let blob = studio.keep(&serde_json::to_vec(&panorama).unwrap());
    let kind = EnvironmentKind::Picture {
        asset: AssetId(9),
        turn: Millionths::new(turn).unwrap(),
    };
    surrounded(studio, kind, brightness);
    studio.set.environment.as_mut().unwrap().media = Some(MediaRef {
        blob,
        spec: MediaSpec::Image(ImageSpec {
            width,
            height,
            codec: "json".to_owned(),
        }),
    });
}

/// Which way the middle of a panorama is once that is turned to the left.
fn middle(turn: f64) -> Vector {
    let (sin, cos) = turn.to_radians().sin_cos();
    [-sin, 0.0, -cos]
}

#[test]
fn a_panorama_is_seen_behind_everything_where_it_is_turned_to() {
    // Each with the side of something from which a camera looks that way.
    let looks = [
        (0.0, (2, 1.0)),
        (10.0, (2, 1.0)),
        (350.0, (2, 1.0)),
        (90.0, (0, 1.0)),
        (180.0, (2, -1.0)),
        (262.0, (0, -1.0)),
    ];
    for (turn, side) in looks {
        let mut studio = Studio::new();
        under(&mut studio, (0.25, 50.0), turn, 0.5);
        let shown = studio.filmed(ASIDE, side, 3.0);
        let towards = |turn| {
            let way = middle(turn);
            [0, 1, 2].map(|i| ASIDE[i] + way[i] * 9000.0)
        };
        assert_eq!(shown.at(towards(turn)), [255; 3], "{turn}");
        for beside in [turn - 5.0, turn + 5.0] {
            let found = shown.at(towards(beside));
            assert!(is_near(found, [encoded(0.125); 3], 1), "{turn}: {found:?}");
        }
    }
}

#[test]
fn a_panorama_lights_each_side_by_what_it_faces() {
    // How large the bright place is, in steradians.
    let side = 4.0 * 2.0 * PI / f64::from(PIXELS.0);
    let place = side * 2.0 * (side / 2.0).sin();
    // As much as this falls on what faces it.
    let fallen = 0.4;
    let light = fallen * PI / place;
    for (turn, facing, brightness) in [
        (180.0, 1.0, 1.0),
        (135.0, 0.5_f64.sqrt(), 4.0),
        // The sun is brighter by far than a picture on the GPU holds.
        (240.0, 0.5, 0.0001),
        (180.0, 1.0, 0.0001),
        (90.0, 0.0, 1000.0),
        (0.0, 0.0, 1.0),
    ] {
        let mut studio = Studio::new();
        studio.place(&white(), ASIDE);
        let lights = [0.1, light].map(|light| (light / brightness) as f32);
        under(&mut studio, lights.into(), turn, brightness);
        let found = studio.filmed(ASIDE, FRONT, 3.0).at(ASIDE);
        let wanted = encoded(0.1 + fallen * facing);
        // The little that it mirrors comes from about where it faces.
        assert!(
            is_near(found, [wanted; 3], 5),
            "{turn}: {found:?} for {wanted}"
        );
    }
}

/// What lies level has as much of a low sun from wherever it shines.
#[test]
fn turning_a_panorama_changes_nothing_for_what_lies_level() {
    let row = 55;
    let down = |rows: u32| PI * f64::from(rows) / f64::from(PIXELS.1);
    let around = 4.0 * 2.0 * PI / f64::from(PIXELS.0);
    let place = around * (down(row).cos() - down(row + 4).cos());
    let (fallen, facing) = (2.0, down(row + 2).cos());
    let lights = (0.05, (fallen * PI / place) as f32);
    let wanted = encoded(0.05 + fallen * facing);
    for turn in [0.0, 45.0, 90.0, 200.0, 300.0] {
        let mut studio = Studio::new();
        studio.place(&white(), ASIDE);
        under_one_from(row, &mut studio, lights, turn, 1.0);
        let found = studio.filmed(ASIDE, (1, 1.0), 3.0).at(ASIDE);
        assert!(
            is_near(found, [wanted; 3], 6),
            "{turn}: {found:?} for {wanted}"
        );
    }
}

#[test]
fn a_smooth_metal_mirrors_a_panorama_and_a_rough_one_blurs_it() {
    let metal = |roughness: f64| {
        let metal = json!({ "metallicFactor": 1.0, "roughnessFactor": roughness });
        a_box(&json!({ "pbrMetallicRoughness": metal }), WHITE, &[])
    };
    let [x, y, z] = ASIDE;
    let lit = |roughness, turn| {
        let mut studio = Studio::new();
        studio.place(&metal(roughness), ASIDE);
        under(&mut studio, (0.25, 50.0), turn, 1.0);
        let shown = studio.filmed(ASIDE, FRONT, 3.0);
        // The front is 2.5 m before the camera.
        move |right: f64| shown.at([x + right, y, z + 0.5])
    };
    // What is straight behind the camera is seen in the middle.
    let smooth = lit(0.0, 180.0);
    assert_eq!(smooth(0.0), [255; 3]);
    for beside in [-0.4, 0.4] {
        let found = smooth(beside);
        assert!(is_near(found, [encoded(0.25); 3], 2), "{found:?}");
    }
    // Turned on to the left by 8 degrees, seen from inside, which is to the right of
    // who looks back at it.
    let right = 2.5 * 8.0_f64.to_radians().tan();
    let turned = lit(0.0, 172.0);
    assert_eq!(turned(-right), [255; 3]);
    assert!(is_near(turned(right), [encoded(0.25); 3], 2));

    // What is rough has some of it everywhere, and nowhere all.
    let rough = lit(0.6, 180.0);
    let [middle, edge] = [rough(0.0)[0], rough(0.4)[0]];
    assert!(
        middle < 255 && middle > edge && edge > encoded(0.25) + 5,
        "{middle} {edge}"
    );
}

#[test]
fn a_panorama_that_cannot_be_read_says_why_and_all_is_lit_evenly() {
    let mut studio = Studio::new();
    studio.place(&white(), ASIDE);
    under(&mut studio, (0.1, 1.0), 0.0, 1.0);
    let blob = studio.keep(b"no panorama");
    let environment = studio.set.environment.as_mut().unwrap();
    environment.media.as_mut().unwrap().blob = blob;
    let shown = studio.filmed(ASIDE, FRONT, 3.0);
    assert!(is_near(shown.at(ASIDE), [255; 3], 1));
    let Some(DrawState::Refused(why)) = studio.renderer.environment() else {
        panic!("it is no picture");
    };
    assert!(why.contains("cannot decode it"), "{why}");
}

/// A Set that nothing lights isn't just black, and one that is lit has nothing else.
#[test]
fn a_set_without_light_is_lit_evenly() {
    assert!(is_near(front_in(vec![]), [255; 3], 1));
    let dark = light(
        LightKind::Point {
            position: millionths(ASIDE),
        },
        0.0,
    );
    assert_eq!(front_in(vec![dark]), [0; 3]);
}

#[test]
fn from_outside_each_light_is_seen_where_it_is_and_where_it_shines() {
    let direction = millionths([0.0, -1.0, 0.0]);
    let position = [1.5, 1.5, 0.5];
    let spot = LightKind::Spot {
        position: millionths(position),
        direction,
        inner: Millionths::ZERO,
        outer: Millionths::new(20.0).unwrap(),
    };
    let point = LightKind::Point {
        position: millionths(position),
    };
    let green = [0.0, 1.0, 0.0];
    let is_green = |[r, g, b]: Rgb| g > 140 && r < 130 && b < 130;
    for (kind, places) in [
        (point, vec![position]),
        (spot, vec![[1.5, 1.1, 0.5], [1.5, 0.8, 0.5]]),
        // It is nowhere, and so it is shown above where the world begins.
        (
            LightKind::Directional { direction },
            vec![[0.0, 2.9, 0.0], [0.0, 2.5, 0.0]],
        ),
    ] {
        let mut studio = Studio::new();
        let orbit = Eye::Outside(Orbit::default());
        let before = studio.shown(orbit);
        studio.set.lights = vec![colored(light(kind, 1.0), green)];
        let after = studio.shown(orbit);
        for place in places {
            let around = (-3..=3).flat_map(|x| (-3..=3).map(move |y| [x, y].map(f64::from)));
            let mut around =
                around.map(|off| (before.beside(place, off), after.beside(place, off)));
            assert!(
                around.any(|(before, after)| is_green(after) && !is_green(before)),
                "{kind:?} at {place:?}"
            );
        }
        // Who looks through the lens doesn't see it.
        let filmed = studio.filmed(position, FRONT, 3.0);
        assert!(
            !filmed
                .frame
                .data
                .chunks(4)
                .any(|p| is_green([p[0], p[1], p[2]]))
        );
    }
}
