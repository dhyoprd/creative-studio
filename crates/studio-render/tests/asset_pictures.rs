//! Ticket #338: the pictures that 3D Assets are told apart by, and by which one sees
//! how large they are.

mod common;

use std::time::Duration;

use common::splats::{Ball, ply};
use common::studio::{
    BLUE, CYAN, GREEN, PINK, RED, Rgb, Studio, YELLOW, is_near, millionths, painted,
};
use studio_core::{Asset, AssetId, Correction, MediaRef, Millionths};
use studio_render::{AssetPicture, DrawState, Eye, Orbit, Pictured};

const SIZE: u32 = 96;

/// The box with painted sides, which `studio` has the bytes of.
fn painted_box(studio: &mut Studio) -> Asset {
    let piece = studio.place(&painted(), [0.0; 3]).clone();
    studio.set.set_pieces.clear();
    an_asset(piece.media)
}

fn an_asset(media: MediaRef) -> Asset {
    Asset {
        id: AssetId(1),
        name: "Box".to_owned(),
        blob: media.blob,
        spec: media.spec,
        user_media: true,
        made_with: Vec::new(),
        correction: Correction::NONE,
    }
}

fn pictured(studio: &Studio, of: &AssetPicture, asset: &Asset) -> Pictured<wgpu::Texture> {
    let file = studio.files.get(&asset.blob).cloned().map(Ok);
    let found = studio.renderer.picture_asset(of, (SIZE, SIZE), file);
    found.unwrap()
}

/// The colours of its pixels, row by row from the top.
fn pixels(studio: &Studio, of: &AssetPicture, asset: &Asset) -> Vec<Rgb> {
    let texture = loop {
        match pictured(studio, of, asset) {
            Pictured::Drawn(texture) => break texture,
            Pictured::Waiting => studio.woken.recv_timeout(Duration::from_secs(60)).unwrap(),
            Pictured::Refused(why) => panic!("{why}"),
        }
    };
    let data = studio.renderer.read(&texture).unwrap().data;
    let pixels = data.chunks_exact(4);
    pixels.map(|pixel| [pixel[0], pixel[1], pixel[2]]).collect()
}

fn count(pixels: &[Rgb], color: Rgb) -> usize {
    pixels.iter().filter(|pixel| **pixel == color).count()
}

/// Its front, its left side and its top are seen, whole and as large as there is room,
/// and turned as it is corrected.
#[test]
fn an_asset_is_pictured_as_it_is_corrected() {
    let mut studio = Studio::new();
    let mut asset = painted_box(&mut studio);
    let upright = pixels(&studio, &AssetPicture::alone(&asset), &asset);
    for side in [BLUE, RED, GREEN] {
        assert!(count(&upright, side) > 300, "{side:?}");
    }
    for side in [YELLOW, CYAN, PINK] {
        assert_eq!(count(&upright, side), 0, "{side:?}");
    }
    let edge = (0..SIZE).flat_map(|n| [n, (SIZE - 1) * SIZE + n, n * SIZE, n * SIZE + SIZE - 1]);
    for at in edge {
        let pixel = upright[at as usize];
        assert!(![BLUE, RED, GREEN].contains(&pixel), "it is cut off");
    }

    // On its head, and facing the other way.
    asset.correction.rotation = millionths([1.0, 0.0, 0.0, 0.0]);
    let turned = pixels(&studio, &AssetPicture::alone(&asset), &asset);
    for side in [YELLOW, RED, PINK] {
        assert!(count(&turned, side) > 300, "{side:?}");
    }
    assert_eq!(count(&turned, GREEN), 0);

    let before = AssetPicture::alone(&asset);
    asset.correction.scale = Millionths::whole(3);
    assert_eq!(
        AssetPicture::alone(&asset),
        before,
        "it is as large in the picture"
    );
}

#[test]
fn a_person_shows_how_large_an_asset_is() {
    let mut studio = Studio::new();
    let mut asset = painted_box(&mut studio);
    let mut fronts = Vec::new();
    for scale in [0.5, 1.0, 4.0] {
        asset.correction.scale = Millionths::new(scale).unwrap();
        let seen = pixels(&studio, &AssetPicture::beside_a_person(&asset), &asset);
        let (left, right): (Vec<_>, Vec<_>) = {
            let halves = seen.chunks_exact(SIZE as usize);
            halves.map(|row| row.split_at(SIZE as usize / 2)).unzip()
        };
        let [left, right] = [left.concat(), right.concat()];
        assert!(
            count(&left, BLUE) > count(&right, BLUE),
            "the person is to its right"
        );
        fronts.push(count(&seen, BLUE));
    }
    assert!(fronts[0] < fronts[1] && fronts[1] < fronts[2], "{fronts:?}");
}

/// A Set that is shown meanwhile isn't drawn again for it.
#[test]
fn a_picture_of_an_asset_leaves_the_last_picture_of_a_set_alone() {
    let mut studio = Studio::new();
    let asset = painted_box(&mut studio);
    studio.place(&painted(), [0.0; 3]);
    let set = studio.shown(Eye::Outside(Orbit::default()));
    pixels(&studio, &AssetPicture::alone(&asset), &asset);
    assert!(studio.renderer.read_back().unwrap().data == set.frame.data);
    assert_eq!(studio.state(), DrawState::Drawn);
}

#[test]
fn what_cannot_be_pictured_says_why() {
    let mut studio = Studio::new();
    let mut asset = painted_box(&mut studio);
    let picture = AssetPicture::alone(&asset);
    let refused = |why: &str| Ok(Pictured::Refused(why.to_owned()));
    let size = (SIZE, SIZE);
    let gone = Some(Err("it is gone".to_owned()));
    let found = studio.renderer.picture_asset(&picture, size, gone);
    assert_eq!(found.map_err(|e| e.to_string()), refused("it is gone"));
    let found = studio.renderer.picture_asset(&picture, size, None);
    assert_eq!(found.map_err(|e| e.to_string()), Ok(Pictured::Waiting));

    asset.blob = studio.keep(b"ply, or so it says");
    let found = loop {
        match pictured(&studio, &AssetPicture::alone(&asset), &asset) {
            Pictured::Waiting => studio.woken.recv_timeout(Duration::from_secs(60)).unwrap(),
            found => break found,
        }
    };
    assert!(matches!(found, Pictured::Refused(_)), "{found:?}");
}

/// In its own colours, and upright as it is corrected.
#[test]
fn a_splat_is_pictured_too() {
    let ball = |y: f32, colour| Ball {
        at: [0.0, y, 0.0],
        scale: [0.12; 3],
        colour,
        ..Ball::default()
    };
    let green_on_red = ply(&[ball(0.3, [0.0, 1.0, 0.0]), ball(-0.3, [1.0, 0.0, 0.0])]);
    let mut studio = Studio::new();
    let piece = studio.place_splat(&green_on_red, [0.0; 3]).clone();
    studio.set.set_pieces.clear();
    let mut asset = an_asset(piece.media);
    for (rotation, above) in [([0.0, 0.0, 0.0, 1.0], GREEN), ([1.0, 0.0, 0.0, 0.0], RED)] {
        asset.correction.rotation = millionths(rotation);
        let seen = pixels(&studio, &AssetPicture::alone(&asset), &asset);
        let (top, bottom) = seen.split_at(seen.len() / 2);
        let strongest = |part: &[Rgb], of: Rgb| {
            let is_it = |pixel: &&Rgb| is_near(**pixel, of, 60);
            part.iter().filter(is_it).count()
        };
        assert!(strongest(top, above) > 50, "{rotation:?}");
        assert_eq!(strongest(bottom, above), 0, "{rotation:?}");
    }
}

/// Captures have some that training left far away.
#[test]
fn what_is_far_from_all_else_does_not_make_a_splat_small() {
    let red = |at| Ball {
        at,
        scale: [0.1; 3],
        colour: [1.0, 0.0, 0.0],
        ..Ball::default()
    };
    let mut balls = vec![red([0.0; 3]); 200];
    balls[7] = red([300.0, 40.0, -500.0]);
    let mut studio = Studio::new();
    let piece = studio.place_splat(&ply(&balls), [0.0; 3]).clone();
    studio.set.set_pieces.clear();
    let asset = an_asset(piece.media);
    let seen = pixels(&studio, &AssetPicture::alone(&asset), &asset);
    let red = seen
        .iter()
        .filter(|pixel| is_near(**pixel, RED, 60))
        .count();
    let share = red as f64 / seen.len() as f64;
    assert!((0.1..0.9).contains(&share), "{share}");
}
