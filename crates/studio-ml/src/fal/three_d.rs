//! The Models on fal that make 3D media from pictures of a thing.
//!
//! What else they could be told is fixed here, such as how many triangles or
//! how large a texture, so what each makes of a request has one price. Textures
//! are always asked for, and the materials that go with them where a Model makes
//! any: that costs nothing more, and those without them have the light of the
//! picture painted on. Skeletons, animations and other kinds of files never are.
//!
//! Left out on 2027-01-02, though they do the same:
//!
//! - Hunyuan3D v3 and v3.6, which cost more with several views than with one. An
//!   Endpoint here has one price for both.
//! - Tripo H3.5 from several views: of a list without all of them nobody can say
//!   which is missing.
//! - Meshy 7.5, which at $1.20 does no more than Rodin 2.5.
//! - SAM 3D Objects, $0.02 "per unit", as no page says what a unit is.
//!
//! No page says which way a thing faces that is made from its front. What is said
//! of that here is how the file stands that fal's page of the Model shows as its
//! example. Nor does a page say whose left "left" is, which only a real Job shows.

use serde_json::{Value, json};
use studio_core::{
    Aspect, Capability, Date, EndpointDescriptor, JobRequest, Limits, OutputRights, PictureLimits,
    Price, PriceUnit, ProviderError, ShapeRange, SideRange, SideView, ThreeDKind, ThreeDLimits,
    UsageTerms, Usd,
};

use super::Output;
use super::models::not_offered;
use super::storage::VIEW_TERMS;
use crate::FAL;

/// The day the pages of these Models were read.
const CHECKED: Date = Date::new(2027, 1, 2).expect("a day in January");

/// As much as the reader of 3D media opens, which is `MAX_FILE` in studio-render.
const LARGEST: u64 = 1 << 30;

const fn file_at(at: &'static str) -> Output {
    Output {
        at,
        largest: LARGEST,
        is_picture: false,
    }
}

/// Where Rodin and Seed3D say what they made. What else Rodin has is in
/// `model_meshes`.
pub(super) const MESH: [Output; 1] = [file_at("/model_mesh/url")];

/// Where Trellis does.
pub(super) const TRELLIS_MESH: [Output; 1] = [file_at("/model_glb/url")];

/// Where Tripo does: the "PBR-textured model", and the "GLB format 3D model", which
/// are one file in fal's example. Its `model_mesh` "may be GLB or FBX", and is no
/// other than these if it can be read.
pub(super) const TRIPO_MESH: [Output; 2] = [
    file_at("/model_urls/pbr_model/url"),
    file_at("/model_urls/glb/url"),
];

/// Where Idol does, which calls its `.ply` a `model_mesh`. Its `model_glb` is
/// only a "colored point-cloud preview", and never taken.
pub(super) const IDOL_SPLAT: [Output; 2] =
    [file_at("/model_splat_glb/url"), file_at("/model_mesh/url")];

/// An Endpoint that makes one kind of 3D media for `nanos` billionths of a
/// dollar.
fn endpoint(
    id: &str,
    (model, version): (&str, &str),
    nanos: u64,
    three_d: ThreeDLimits,
) -> EndpointDescriptor {
    EndpointDescriptor {
        est_cost_usd: nanos as f32 / 1e9,
        price: Some(Price::new(Usd::from_nanos(nanos), PriceUnit::Job, CHECKED)),
        limits: Limits {
            three_d,
            ..Limits::default()
        },
        // fal's registry has all of them as "commercial".
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        media_terms: Some(VIEW_TERMS.to_owned()),
        ..EndpointDescriptor::new(id, FAL, model, version, &[Capability::ImageTo3D])
    }
}

fn meshes(views: &[SideView]) -> ThreeDLimits {
    ThreeDLimits {
        kinds: vec![ThreeDKind::Mesh],
        views: views.to_vec(),
        pbr_materials: true,
    }
}

/// The seed of `request`, which takes one of the first `seeds`.
fn seed(request: &JobRequest, seeds: u64) -> Result<u64, ProviderError> {
    match request {
        JobRequest::ImageTo3D { seed, .. } => Ok(seed % seeds),
        _ => Err(not_offered(request)),
    }
}

/// No page says how large a seed may be, and this is small enough everywhere.
const SEEDS: u64 = 1 << 31;

/// Puts the front where most of these Models take their one picture.
pub(super) fn place_front(_: &JobRequest, links: Vec<String>, input: &mut Value) {
    input["image_url"] = links.into_iter().next().into();
}

// Nobody rates these Models against each other, so how good each of them is
// says only which to prefer. Seed3D is told which view is which, and Rodin has to
// find that out. Tripo is the only one that makes a thing as large as it is.
// Trellis is older than all of them.

/// Trellis 2 by Microsoft.
///
/// - Price: <https://fal.ai/models/fal-ai/trellis-2> says "$0.30 for 1024p
///   resolution".
/// - Materials: "Base Color, Roughness, Metallic, and Opacity", and a "PBR-ready
///   3D asset in GLB format", <https://github.com/microsoft/TRELLIS.2>.
/// - It takes one picture, and a seed for "reproducibility". Nobody says that the
///   same one gives the same mesh.
/// - Its textures are WebP, and the front of a thing is to the front.
pub(super) fn trellis_2() -> EndpointDescriptor {
    EndpointDescriptor {
        quality: 0.4,
        takes_seed: true,
        ..endpoint(
            "fal-ai/trellis-2",
            ("trellis-2", "2"),
            300_000_000,
            meshes(&[]),
        )
    }
}

/// <https://fal.ai/models/fal-ai/trellis-2/api>.
pub(super) fn trellis_2_input(request: &JobRequest) -> Result<Value, ProviderError> {
    Ok(json!({
        "resolution": 1024,
        "decimation_target": 500_000,
        "texture_size": 2048,
        "seed": seed(request, SEEDS)?,
    }))
}

/// Tripo H3.5, which makes a thing as large as it is in the world.
///
/// - Price: <https://fal.ai/models/tripo3d/h3.5/image-to-3d> says "$0.40 with
///   standard textures", and names nothing that its materials or its size add.
/// - It takes a seed for the shape and one for the textures, for
///   "reproducibility".
/// - The front of a thing is to its left, so whoever keeps one turns it once.
pub(super) fn tripo() -> EndpointDescriptor {
    EndpointDescriptor {
        quality: 0.55,
        takes_seed: true,
        ..endpoint(
            "tripo3d/h3.5/image-to-3d",
            ("tripo-h3.5", "3.5"),
            400_000_000,
            meshes(&[]),
        )
    }
}

/// <https://fal.ai/models/tripo3d/h3.5/image-to-3d/api>. `auto_size` is "to
/// real-world dimensions (meters)". Without a `face_limit` the Model chooses, and
/// fal's example has five million triangles in 162 MB. The `orientation` is that of
/// the example, so that it is known.
pub(super) fn tripo_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let seed = seed(request, SEEDS)?;
    Ok(json!({
        "texture": true,
        "pbr": true,
        "texture_quality": "standard",
        "geometry_quality": "standard",
        "face_limit": 500_000,
        "auto_size": true,
        "orientation": "default",
        "model_seed": seed,
        "texture_seed": seed,
    }))
}

/// Rodin Gen-2.5 by Hyper3D.
///
/// - Price: <https://fal.ai/models/fal-ai/hyper3d/rodin/v2.5> says "$0.4 per
///   generation", whatever its tier.
/// - It takes one to five pictures, the front first: "The first image is used for
///   material generation", <https://docs.hyper3d.ai/en/api-specification/rodin-gen2-5>.
///   Of the others it may be told there which view each is, or that this is
///   unknown. fal has no field for that, so it is unknown.
/// - Seed: "ranging from 0 to 65535".
/// - The front of a thing is to the front.
pub(super) fn rodin() -> EndpointDescriptor {
    EndpointDescriptor {
        quality: 0.45,
        takes_seed: true,
        ..endpoint(
            "fal-ai/hyper3d/rodin/v2.5",
            ("rodin-2.5", "2.5"),
            400_000_000,
            meshes(&SideView::ALL),
        )
    }
}

/// <https://fal.ai/models/fal-ai/hyper3d/rodin/v2.5/api>. With "All" materials
/// there would be a second mesh, and "500K Triangle" is what its tier is advised
/// to have.
pub(super) fn rodin_input(request: &JobRequest) -> Result<Value, ProviderError> {
    Ok(json!({
        "tier": "Gen-2.5-High",
        "quality_mesh_option": "500K Triangle",
        "material": "PBR",
        "geometry_file_format": "glb",
        "seed": seed(request, 1 << 16)?,
    }))
}

pub(super) fn place_all(_: &JobRequest, links: Vec<String>, input: &mut Value) {
    input["image_urls"] = links.into();
}

/// Seed3D 3.0 by ByteDance.
///
/// - Price: <https://fal.ai/models/bytedance/seed3d/v3> says "Geometry costs
///   $0.216 (medium)", and that "textures add $0.288 at 4K".
/// - It has a field for each view, and takes pictures of "300-6000 px per side,
///   aspect ratio 0.4-2.5, under 30 MB".
/// - It takes no seed.
/// - The front of a thing is to the front.
pub(super) fn seed3d() -> EndpointDescriptor {
    let made = endpoint(
        "bytedance/seed3d/v3",
        ("seed3d-3.0", "3.0"),
        504_000_000,
        meshes(&SideView::ALL),
    );
    let shape = |width, height| Aspect::new(width, height).expect("no side is 0");
    EndpointDescriptor {
        quality: 0.6,
        limits: Limits {
            picture: PictureLimits {
                shapes: Some(ShapeRange {
                    narrowest: shape(2, 5),
                    widest: shape(5, 2),
                }),
                sides: Some(SideRange {
                    fewest: 300,
                    most: 6000,
                }),
                ..PictureLimits::default()
            },
            ..made.limits
        },
        ..made
    }
}

/// The largest picture that Seed3D takes, in bytes.
pub(super) const SEED3D_PICTURE: u64 = 30_000_000;

/// <https://fal.ai/models/bytedance/seed3d/v3/api>.
pub(super) fn seed3d_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::ImageTo3D { .. } = request else {
        return Err(not_offered(request));
    };
    Ok(json!({
        "texture": true,
        "geometry_quality": "medium",
        "texture_resolution": "4k",
        "output_format": "glb",
    }))
}

/// Puts each view in the field that is named after it.
pub(super) fn place_by_name(request: &JobRequest, links: Vec<String>, input: &mut Value) {
    let mut links = links.into_iter();
    input["image_url"] = links.next().into();
    let views = request.three_d().into_iter().flat_map(|wish| wish.views);
    for (view, link) in views.zip(links) {
        input[format!("{view}_image_url")] = link.into();
    }
}

/// Idol by Sperid Labs, which makes splats.
///
/// - Price: fal lists "$0.1" for "generations",
///   <https://fal.ai/models/speridlabs/idol>, however many Gaussians there are.
/// - It takes a seed for "reproducibility".
/// - Which way is up: its `.glb` is glTF with `KHR_gaussian_splatting`, where y
///   is. Its `.ply`, which is there if the other should be missing, is that of
///   the Model it is made from, whose writer turns up to -y:
///   <https://github.com/VAST-AI-Research/TripoSplat/blob/main/triposplat.py>.
///   That is how every `.ply` of a splat is read here, and how the one in fal's
///   example stands upright. What should be in front is at the back of it.
pub(super) fn idol() -> EndpointDescriptor {
    EndpointDescriptor {
        quality: 0.5,
        takes_seed: true,
        ..endpoint(
            "speridlabs/idol",
            ("idol", "1"),
            100_000_000,
            ThreeDLimits {
                kinds: vec![ThreeDKind::Splat],
                ..ThreeDLimits::default()
            },
        )
    }
}

/// <https://fal.ai/models/speridlabs/idol/api>. Whether the picture is a photo
/// isn't known, so that it is none stays fal's default.
pub(super) fn idol_input(request: &JobRequest) -> Result<Value, ProviderError> {
    Ok(json!({
        "enable_splat_glb": true,
        "num_gaussians": 262_144,
        "seed": seed(request, SEEDS)?,
    }))
}

#[cfg(test)]
mod tests {
    use studio_core::{BlobHash, ImageSpec, MediaRef, MediaSpec, SideImage};

    use super::super::models::{MODELS, Takes};
    use super::*;

    fn picture(of: &str) -> MediaRef {
        MediaRef {
            blob: BlobHash::of(of.as_bytes()),
            spec: MediaSpec::Image(ImageSpec {
                width: 1024,
                height: 1024,
                codec: "png".to_owned(),
            }),
        }
    }

    fn request(views: &[SideView], seed: u64) -> JobRequest {
        let side = |view: &SideView| SideImage {
            view: *view,
            image: picture(view.input()),
        };
        JobRequest::ImageTo3D {
            front: picture("front"),
            sides: views.iter().map(side).collect(),
            kind: ThreeDKind::Mesh,
            pbr_materials: false,
            seed,
        }
    }

    /// What the Endpoint `id` is sent for the front and `views`, each of which has
    /// a link of its own name.
    fn sent(id: &str, views: &[SideView], seed: u64) -> Value {
        let model = MODELS.iter().find(|model| model.id() == id).unwrap();
        let request = request(views, seed);
        let mut input = (model.input)(&request).unwrap();
        let Takes::Several { place, .. } = model.takes else {
            panic!("{id} takes pictures");
        };
        let named = ["front"].into_iter();
        let links = named.chain(views.iter().map(|view| view.input()));
        place(&request, links.map(str::to_owned).collect(), &mut input);
        input
    }

    #[test]
    fn each_view_goes_where_the_endpoint_looks_for_it() {
        use SideView::{Back, Right};

        assert_eq!(
            sent("bytedance/seed3d/v3", &SideView::ALL, 7),
            json!({
                "texture": true,
                "geometry_quality": "medium",
                "texture_resolution": "4k",
                "output_format": "glb",
                "image_url": "front",
                "left_image_url": "left",
                "back_image_url": "back",
                "right_image_url": "right",
            })
        );
        let some = sent("bytedance/seed3d/v3", &[Back, Right], 7);
        assert_eq!(some.get("left_image_url"), None);
        assert_eq!(some["back_image_url"], "back");
        assert_eq!(some["right_image_url"], "right");
        let listed = sent("fal-ai/hyper3d/rodin/v2.5", &SideView::ALL, 7);
        assert_eq!(
            listed["image_urls"],
            json!(["front", "left", "back", "right"])
        );
        assert_eq!(listed["material"], "PBR");
        for alone in ["fal-ai/trellis-2", "tripo3d/h3.5/image-to-3d"] {
            assert_eq!(sent(alone, &[], 7)["image_url"], "front");
        }
        let splat = sent("speridlabs/idol", &[], 7);
        assert_eq!(splat["enable_splat_glb"], true);
        assert_eq!(splat["image_url"], "front");
    }

    #[test]
    fn a_seed_is_one_that_the_endpoint_takes() {
        let (large, rodin) = (u64::MAX - 5, "fal-ai/hyper3d/rodin/v2.5");

        assert_eq!(sent(rodin, &[], large)["seed"], 65530);
        let tripo = sent("tripo3d/h3.5/image-to-3d", &[], large);
        assert_eq!(tripo["model_seed"], i32::MAX - 5);
        assert_eq!(tripo["texture_seed"], i32::MAX - 5);
    }

    #[test]
    fn each_endpoint_makes_one_kind_and_something_else_is_refused() {
        let text = JobRequest::TextToSoundEffect {
            prompt: "waves".to_owned(),
            duration: None,
            seed: 1,
        };
        let of_ours = MODELS
            .iter()
            .filter(|model| (model.endpoint)().offers(Capability::ImageTo3D));
        assert_eq!(of_ours.clone().count(), 5);
        for model in of_ours {
            assert!((model.input)(&text).is_err(), "{}", model.id());
            assert_eq!((model.endpoint)().limits.three_d.kinds.len(), 1);
        }
    }
}
