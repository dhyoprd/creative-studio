//! Ticket #334: the meshes of a Set are drawn where they stand, as they look, by
//! whatever adapter there is. Every colour here is worked out by hand.

mod common;

use common::framings;
use common::studio::*;
use serde_json::{Value, json};
use studio_core::{BlobHash, Camera, Correction, Millionths, SetItemId, Transform};
use studio_render::{DrawState, Eye, Orbit, shared_device};

#[test]
fn a_box_is_where_it_stands_and_in_its_colours_from_each_side() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    for (side, paint) in SIDES.into_iter().zip(PAINTS) {
        for distance in [2.0, 3.5] {
            let shown = studio.filmed(ASIDE, side, distance);
            assert_eq!(shown.at(ASIDE), paint, "{side:?}");
            shown.is_from_to(side_of(ASIDE, side, [1.0; 3]), paint);
        }
    }
}

/// A box whose front is half as wide and as high as what is filmed, by the table
/// that core's evaluator is tested against, covers half of the picture each way.
#[test]
fn a_box_is_as_large_through_the_lens_as_the_golden_table_says() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    let [x, y, z] = ASIDE;
    let distance = 4.0;
    for framed in framings() {
        let seen = [framed.framing.horizontal_view, framed.framing.vertical_view];
        let [width, height] = seen.map(|angle| (angle.value() / 2.0).to_radians().tan() * distance);
        let piece = &mut studio.set.set_pieces[0].piece;
        piece.transform.scale = millionths([width, height, 1.0]);
        let camera = Camera {
            position: millionths([x, y, z + 0.5 + distance]),
            rotation: millionths([0.0, 0.0, 0.0, 1.0]),
            sensor: framed.sensor,
            focal_length: framed.focal_length,
            ..Camera::default()
        };
        studio.film_with(camera);
        studio.format = framed.format;
        let frame = studio.shown(Eye::Lens).frame;
        let quarters = [SIZE.0 / 4, SIZE.0 * 3 / 4];
        for at in 0..SIZE.0 {
            let is_inside = (quarters[0]..quarters[1]).contains(&at);
            // What an edge cuts through is of both.
            if quarters.iter().any(|edge| at.abs_diff(*edge) < 2) {
                continue;
            }
            for (x, y) in [(at, SIZE.1 / 2), (SIZE.0 / 2, at)] {
                let pixel = ((y * SIZE.0 + x) * 4) as usize;
                let is_box = frame.data[pixel..pixel + 3] == BLUE;
                assert_eq!(is_box, is_inside, "{:?}: {x}, {y}", framed.format);
            }
        }
    }
}

#[test]
fn what_is_nearer_hides_what_is_behind_it_whichever_was_placed_first() {
    let [x, y, z] = ASIDE;
    let front = (2, 1.0);
    for swap in [false, true] {
        let mut studio = Studio::new();
        let near = (plain([1.0, 0.0, 0.0, 1.0], json!({})), [x, y, z]);
        let far = (
            plain([0.0, 0.0, 1.0, 1.0], json!({})),
            [x + 0.5, y, z - 2.0],
        );
        let both = if swap { [far, near] } else { [near, far] };
        for (glb, at) in both {
            studio.place(&glb, at);
        }
        let shown = studio.filmed(ASIDE, front, 4.0);
        assert_eq!(shown.at([x + 0.4, y, z + 0.5]), RED);
        // Beside the near one, with the far one's own edge further out.
        assert_eq!(shown.at([x + 0.95, y, z - 1.5]), BLUE);
        assert_ne!(shown.at([x + 1.1, y, z - 1.5]), BLUE);
    }
}

#[test]
fn a_mirrored_box_is_seen_from_outside_and_turned_about() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE).piece.transform.scale = millionths([-1.0, 1.0, 1.0]);
    for (side, paint) in [((0, 1.0), CYAN), ((0, -1.0), RED), ((2, 1.0), BLUE)] {
        let shown = studio.filmed(ASIDE, side, 3.0);
        shown.is_from_to(side_of(ASIDE, side, [1.0; 3]), paint);
    }
}

#[test]
fn a_box_is_scaled_then_turned_then_moved_after_its_correction() {
    let size = [0.5, 1.5, 1.0];
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE).piece.transform.scale = millionths(size);
    for (side, paint) in SIDES.into_iter().zip(PAINTS) {
        let shown = studio.filmed(ASIDE, side, 3.0);
        shown.is_from_to(side_of(ASIDE, side, size), paint);
    }

    // A quarter turn about y to the left brings the side at x to the back, and
    // the longer x along it.
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let piece = studio.set.set_pieces.last_mut().unwrap();
    piece.piece.transform.rotation = millionths([0.0, half, 0.0, half]);
    let shown = studio.filmed(ASIDE, (2, -1.0), 3.0);
    shown.is_from_to(side_of(ASIDE, (2, -1.0), [1.0, 1.5, 0.5]), RED);

    // The correction comes before: upright first, then as wide as is said.
    let piece = studio.set.set_pieces.last_mut().unwrap();
    piece.piece.transform.rotation = Transform::default().rotation;
    piece.correction = Correction {
        rotation: millionths([half, 0.0, 0.0, half]),
        scale: Millionths::new(0.5).unwrap(),
    };
    let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
    shown.is_from_to(side_of(ASIDE, (2, 1.0), [0.25, 0.75, 0.5]), GREEN);
}

#[test]
fn what_is_behind_shows_through_what_is_see_through() {
    let [x, y, z] = ASIDE;
    let glass = |color: [f32; 3]| {
        let [r, g, b] = color;
        plain([r, g, b, 0.5], json!({ "alphaMode": "BLEND" }))
    };
    let mut studio = Studio::new();
    studio.place(&glass([1.0, 0.0, 0.0]), ASIDE);
    studio.place(&plain([0.0, 1.0, 0.0, 1.0], json!({})), [x, y, z - 2.0]);
    let shown = studio.filmed(ASIDE, (2, 1.0), 4.0);
    // Half of each in linear light, which sRGB writes as 188.
    assert!(is_near(shown.at(ASIDE), [188, 188, 0], 1));

    // Another before it covers half of that again, in whatever order they are.
    studio.place(&glass([0.0, 0.0, 1.0]), [x, y, z + 1.5]);
    for _ in 0..2 {
        let shown = studio.filmed(ASIDE, (2, 1.0), 4.0);
        assert!(is_near(shown.at(ASIDE), [137, 137, 188], 1));
        studio.set.set_pieces.reverse();
    }
}

#[test]
fn holes_and_backs_are_seen_as_the_material_says() {
    let [x, y, z] = ASIDE;
    let front = (2, 1.0);
    let holes = |cutoff: f32| {
        let more = json!({ "alphaMode": "MASK", "alphaCutoff": cutoff });
        plain([1.0, 0.0, 0.0, 0.4], more)
    };
    for (cutoff, seen) in [(0.3, RED), (0.5, GREEN)] {
        let mut studio = Studio::new();
        studio.place(&holes(cutoff), ASIDE);
        studio.place(&plain([0.0, 1.0, 0.0, 1.0], json!({})), [x, y, z - 2.0]);
        assert_eq!(studio.filmed(ASIDE, front, 4.0).at(ASIDE), seen, "{cutoff}");
    }
    // From within, a side that has one face isn't there.
    for (two_sided, is_there) in [(true, true), (false, false)] {
        let mut studio = Studio::new();
        let red = plain([1.0, 0.0, 0.0, 1.0], json!({ "doubleSided": two_sided }));
        studio.place(&red, ASIDE);
        let shown = studio.filmed(ASIDE, front, 0.0);
        assert_eq!(shown.at([x, y, z - 0.5]) == RED, is_there);
    }
}

#[test]
fn a_picture_covers_a_side_upright() {
    let png = four_by([RED, GREEN, BLUE, YELLOW]);
    let mut webp = std::io::Cursor::new(Vec::new());
    let same = image::load_from_memory(&png).unwrap();
    same.write_to(&mut webp, image::ImageFormat::WebP).unwrap();
    let webp = webp.into_inner();
    let covered = |info: Value, picture: &Vec<u8>| {
        let mut material = unlit(json!({}));
        material["pbrMetallicRoughness"] = json!({ "baseColorTexture": info });
        a_box(&material, WHITE, std::slice::from_ref(picture))
    };
    let quarters = |studio: &mut Studio| {
        let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
        let [x, y, z] = ASIDE;
        [(-0.25, 0.25), (0.25, 0.25), (-0.25, -0.25), (0.25, -0.25)]
            .map(|(right, up)| shown.at([x + right, y + up, z + 0.5]))
    };
    for picture in [&png, &webp] {
        let mut studio = Studio::new();
        studio.place(&covered(json!({ "index": 0 }), picture), ASIDE);
        assert_eq!(quarters(&mut studio), [RED, GREEN, BLUE, YELLOW]);
    }

    // Moved by half a picture, which repeats.
    let moved = json!({ "offset": [0.5, 0.0] });
    let moved = json!({ "index": 0, "extensions": { "KHR_texture_transform": moved } });
    let mut studio = Studio::new();
    studio.place(&covered(moved, &png), ASIDE);
    assert_eq!(quarters(&mut studio), [GREEN, RED, YELLOW, BLUE]);
}

/// Without lights, everything is lit by white from all sides.
#[test]
fn what_is_lit_evenly_gives_back_its_own_share() {
    let lit = |color: f32, metallic: f32, roughness: f32| {
        let material = json!({ "pbrMetallicRoughness": {
            "baseColorFactor": [color, color, color, 1.0],
            "metallicFactor": metallic,
            "roughnessFactor": roughness,
        }});
        let mut studio = Studio::new();
        studio.place(&a_box(&material, WHITE, &[]), ASIDE);
        studio.filmed(ASIDE, (2, 1.0), 3.0).at(ASIDE)
    };
    // What is white gives all of it back, whatever it is made of.
    for (metallic, roughness) in [(0.0, 1.0), (0.0, 0.2), (1.0, 1.0), (1.0, 0.3)] {
        let found = lit(1.0, metallic, roughness);
        assert!(
            is_near(found, [255; 3], 1),
            "{metallic} {roughness}: {found:?}"
        );
    }
    // Half, and the little that isn't metal mirrors: 0.508, which is 188.9.
    let found = lit(0.5, 0.0, 1.0);
    assert!(is_near(found, [189; 3], 1), "{found:?}");
    // A metal mirrors its own colour, and more than once in what is rough.
    let found = lit(0.5, 1.0, 0.0);
    assert!(is_near(found, [188; 3], 3), "{found:?}");
}

#[test]
fn a_box_stands_in_for_what_is_read_or_cannot_be() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    studio.filmed(ASIDE, (2, 1.0), 3.0);
    // Nobody has said yet where it is.
    let files = std::mem::take(&mut studio.files);
    let view = studio.view(Eye::Lens);
    studio.draw(&view);
    assert_eq!(studio.state(), DrawState::Waiting);
    let camera = studio.as_drawn(&view);
    let corner = [ASIDE[0] + 0.5, ASIDE[1] + 0.5, ASIDE[2] + 0.5];
    let waiting = camera.at(corner);
    assert!(waiting[2] > waiting[0] && waiting[2] > 80, "{waiting:?}");
    assert_ne!(camera.at(ASIDE), BLUE);

    // Nor will anybody.
    let view = studio.view(Eye::Lens);
    let nobody = |_: &BlobHash| Some(Err("it isn't there".to_owned()));
    studio.renderer.draw(&view, SIZE, nobody).unwrap();
    let why = DrawState::Refused("it isn't there".to_owned());
    assert_eq!(studio.state(), why);

    studio.files = files;
    let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
    assert_eq!(shown.at(ASIDE), BLUE);
    assert_eq!(studio.state(), DrawState::Drawn);

    studio.set.set_pieces.clear();
    studio.place(b"glTF, or so it says", ASIDE);
    let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
    let refused = shown.at(corner);
    assert!(
        refused[0] > 120 && refused[0] > refused[2] + 40,
        "{refused:?}"
    );
    let DrawState::Refused(why) = studio.state() else {
        panic!("it is no glTF");
    };
    assert!(why.contains("glTF"), "{why}");
}

/// Whoever shows it may ask for it as often as the window is drawn.
#[test]
fn it_is_drawn_again_only_when_something_changed() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    let first = studio.filmed(ASIDE, (2, 1.0), 3.0);
    let mut view = studio.view(Eye::Lens);
    // Whatever is drawn now covers this.
    let texture = studio.draw(&view);
    let gpu = shared_device().unwrap();
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &texture.create_view(&Default::default()),
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    gpu.queue.submit([encoder.finish()]);

    studio.draw(&view);
    let same = studio.renderer.read_back().unwrap();
    assert!(same.data.iter().all(|byte| *byte == 255));

    let piece = &mut view.set.set_pieces[0].piece;
    piece.transform.position[0] = Millionths::new(ASIDE[0] + 0.01).unwrap();
    studio.draw(&view);
    let moved = studio.renderer.read_back().unwrap();
    assert!(moved.data != same.data && moved.data != first.frame.data);
}

#[test]
fn meshes_are_seen_from_outside_too() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    let orbit = Orbit {
        target: ASIDE,
        distance: 5.0,
        around: 0.0,
        above: 0.0,
    };
    let shown = studio.shown(Eye::Outside(orbit));
    assert_eq!(shown.at(ASIDE), BLUE);
    shown.is_from_to(side_of(ASIDE, (2, 1.0), [1.0; 3]), BLUE);
}

/// The ground lies where a floor does, and is seen on it unbroken.
#[test]
fn the_grid_is_seen_on_a_floor() {
    let mut studio = Studio::new();
    let floor = studio.place(&plain([1.0, 0.0, 0.0, 1.0], json!({})), [0.0, -0.5, 0.0]);
    floor.piece.transform.scale = millionths([60.0, 1.0, 60.0]);
    for (around, above) in [(0.9, 0.35), (0.3, 0.1), (-0.6, 0.8)] {
        let orbit = Orbit {
            around,
            above,
            ..Orbit::default()
        };
        let shown = studio.shown(Eye::Outside(orbit));
        let mut seen = 0;
        for step in 0..200 {
            let at = [-5.0 + f64::from(step) / 20.0, 0.0, -3.0];
            let is_in = |at: [f64; 2]| at.iter().all(|x| x.abs() < 0.98);
            if shown.view.seen(at).is_some_and(is_in) {
                assert_ne!(shown.at(at), RED, "{at:?} from {around}, {above}");
                seen += 1;
            }
        }
        assert!(seen > 30, "{seen}");
        // And between its lines there is the floor.
        assert_eq!(shown.at([0.5, 0.0, -2.5]), RED);
    }
}

#[test]
fn pictures_say_what_shines_and_what_is_in_the_shade() {
    let pictures = [
        four_by([RED, GREEN, BLUE, YELLOW]),
        // Of which only the first counts.
        four_by([[0, 255, 255], [255, 0, 0], [128, 0, 0], [255, 255, 255]]),
    ];
    let corners = |material: Value| {
        let mut studio = Studio::new();
        studio.place(&a_box(&material, WHITE, &pictures), ASIDE);
        let shown = studio.filmed(ASIDE, (2, 1.0), 3.0);
        let [x, y, z] = ASIDE;
        [(-0.25, 0.25), (0.25, 0.25), (-0.25, -0.25), (0.25, -0.25)]
            .map(|(right, up)| shown.at([x + right, y + up, z + 0.5]))
    };
    let black = json!({ "baseColorFactor": [0.0, 0.0, 0.0, 1.0], "metallicFactor": 1.0 });
    let shines = corners(json!({
        "pbrMetallicRoughness": black,
        "emissiveFactor": [1.0, 1.0, 1.0],
        "emissiveTexture": { "index": 0 },
    }));
    for (found, wanted) in shines.into_iter().zip([RED, GREEN, BLUE, YELLOW]) {
        assert!(is_near(found, wanted, 2), "{found:?} for {wanted:?}");
    }
    // Half of the light there is, which sRGB writes as 188.
    let shaded = corners(json!({ "occlusionTexture": { "index": 1 } }));
    for (found, wanted) in shaded.into_iter().zip([0, 255, 188, 255]) {
        assert!(is_near(found, [wanted; 3], 2), "{found:?} for {wanted}");
    }
}

/// A file may say of the way its pictures grow that there is none, or that it is
/// straight up from the surface.
#[test]
fn bumps_without_a_way_to_lie_leave_a_surface_as_it_is() {
    let level = four_by([[128, 128, 255]; 4]);
    let material = json!({ "normalTexture": { "index": 0 } });
    for tangent in [[0.0; 4], [0.0, 0.0, 1.0, 1.0], [1.0, 0.0, 0.0, 0.0]] {
        let mut studio = Studio::new();
        let pictures = std::slice::from_ref(&level);
        let glb = a_box_along(Some(tangent), &material, WHITE, pictures);
        studio.place(&glb, ASIDE);
        let found = studio.filmed(ASIDE, (2, 1.0), 3.0).at(ASIDE);
        assert!(is_near(found, [255; 3], 1), "{tangent:?}: {found:?}");
    }
}

/// Whoever shows it may go away, and comes back to the same picture.
#[test]
fn a_cleared_picture_is_drawn_again() {
    let mut studio = Studio::new();
    studio.place(&painted(), ASIDE);
    let before = studio.filmed(ASIDE, (2, 1.0), 3.0);
    studio.renderer.clear();
    assert_eq!(studio.renderer.drawn().count(), 0);
    assert!(studio.renderer.read_back().is_none());
    let after = studio.filmed(ASIDE, (2, 1.0), 3.0);
    assert!(after.frame.data == before.frame.data);
}

/// Ticket #336: what is selected has a box around it in either view, and nothing
/// else has.
#[test]
fn what_is_selected_is_marked() {
    let mut studio = Studio::new();
    let grey = a_box(&unlit(json!({})), [[0.2, 0.2, 0.2, 1.0]; 6], &[]);
    studio.place(&grey, ASIDE);
    studio.place(&grey, [ASIDE[0] - 2.0, ASIDE[1], ASIDE[2]]);
    let [x, y, z] = ASIDE;
    // The middle of the upper edge that is nearest to who looks.
    let edges = [0.0, 2.0].map(|aside| [x - aside, y + 0.5, z + 0.5]);
    let is_marked = |[r, g, b]: Rgb| r > 180 && g > 170 && b < 190 && r > b + 40;
    let orbit = Orbit {
        target: ASIDE,
        distance: 9.0,
        around: 0.0,
        above: 0.2,
    };
    for eye in [Eye::Outside(orbit), Eye::Lens] {
        for selected in [None, Some(1), Some(2)] {
            studio.selected = selected.map(SetItemId);
            let shown = match eye {
                Eye::Lens => studio.filmed(ASIDE, (2, 1.0), 6.0),
                _ => studio.shown(eye),
            };
            for (edge, id) in edges.into_iter().zip([1, 2]) {
                let around = (-2..=2).flat_map(|x| (-2..=2).map(move |y| [x, y].map(f64::from)));
                let found = around.map(|off| shown.beside(edge, off)).any(is_marked);
                assert_eq!(
                    found,
                    selected == Some(id),
                    "{id} for {selected:?} from {eye:?}"
                );
            }
        }
    }
}
