//! Ticket #187: the cache keys of the graphs M1 to M3 made stay as they were,
//! so that no upgrade makes anybody pay again. Their list was taken before
//! any Node type gained an optional input.
//!
//! Ticket #245: nor do those of M4's, with a directed camera, Control Maps and
//! Characters. Their list was taken before a Cue could own a graph too.
//!
//! Ticket #326: nor those of M5's, with speech, sound and lip-sync. Their list
//! was taken before there was 3D media.
//!
//! Ticket #374: nor those of M6's, which film a Set and make shapes. Their list was
//! taken before there were Masks.

mod common;

use std::collections::BTreeMap;

use common::TestRoot;
use common::spoken::{half_seconds, recording};
use studio_core::api::{Command, Reply};
use studio_core::{
    CameraFit, CameraForm, CameraMove, Capability, CharacterLimits, CharacterReference,
    Circumstances, ControlKind, ControlLimits, Crop, Date, DrivingAudio, EndpointDescriptor,
    Machine, Millionths, MoveDirection, NodeId, NodeRegistry, ParamValue, PortDecl, PortType,
    ProjectId, ProviderId, ProviderVoice, Rational, Resolution, ResolutionChoice, SetHolder, Share,
    ShotId, SimpleShape, Strength, StrengthRange, ThreeDKind, ThreeDLimits, Transform, VoiceChoice,
    VoiceReference, VoiceSet, compile,
};

/// An Endpoint for every Capability of M1 to M3, each with the id and the
/// hash that the keys below hold.
fn endpoints() -> Vec<EndpointDescriptor> {
    let every = [
        ("text-to-video", Capability::TextToVideo),
        ("text-to-image", Capability::TextToImage),
        ("image-to-video", Capability::ImageToVideo),
        ("sound-effect", Capability::TextToSoundEffect),
        ("depth", Capability::DepthEstimation),
        ("poses", Capability::PoseEstimation),
    ];
    let endpoint = |(id, capability)| {
        EndpointDescriptor::new(&format!("golden/{id}"), "golden", id, "1", &[capability])
    };
    every.map(endpoint).into()
}

fn circumstances() -> Circumstances {
    Circumstances {
        accounts: Default::default(),
        today: Date::new(2026, 12, 31).unwrap(),
        machine: Machine::default(),
        without_key: BTreeMap::new(),
        weights: Vec::new(),
        downloads_weights: false,
    }
}

/// A project whose one Shot has a Node of every type of M1 to M3, some with
/// params set and some as they come, and the names its Nodes have here.
fn graph(root: &TestRoot) -> (ProjectId, ShotId, Vec<(&'static str, NodeId)>) {
    let (project, _, _) = root.create("Golden", "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let still =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");
    let asset = root.import(project, still);
    let text = |text: &str| ("text", ParamValue::Text(text.to_owned()));
    let seconds = |seconds| ("duration", ParamValue::Rational(Rational::whole(seconds)));
    let named = ResolutionChoice::Named(Resolution::new(720).unwrap());
    let at_720p = ("resolution", ParamValue::Resolution(named));

    let prompt = root.add_node(project, shot, "prompt", [text("A lighthouse at dusk")]);
    let silent = root.add_node(project, shot, "prompt", []);
    let source = root.add_node(
        project,
        shot,
        "asset_source",
        [("asset", ParamValue::Asset(asset))],
    );
    let video = root.add_node(project, shot, "text_to_video", []);
    let long_video = root.add_node(
        project,
        shot,
        "text_to_video",
        [seconds(8), at_720p.clone()],
    );
    let still = root.add_node(project, shot, "text_to_image", []);
    let fine_still = root.add_node(project, shot, "text_to_image", [at_720p.clone()]);
    let animated = root.add_node(project, shot, "image_to_video", []);
    let imported = root.add_node(project, shot, "image_to_video", [seconds(2), at_720p]);
    let depth = root.add_node(project, shot, "depth_map", []);
    let film_depth = root.add_node(project, shot, "depth_map", []);
    let poses = root.add_node(project, shot, "pose", []);
    let sound = root.add_node(project, shot, "sound_effect", []);
    let tint = root.add_node(project, shot, "test_tint", []);
    for (from, to) in [
        ((prompt, "text"), (video, "prompt")),
        ((silent, "text"), (long_video, "prompt")),
        ((prompt, "text"), (still, "prompt")),
        ((prompt, "text"), (fine_still, "prompt")),
        ((still, "image"), (animated, "first_image")),
        ((prompt, "text"), (animated, "prompt")),
        ((source, "media"), (imported, "first_image")),
        ((prompt, "text"), (imported, "prompt")),
        ((source, "media"), (depth, "media")),
        ((animated, "video"), (film_depth, "media")),
        ((source, "media"), (poses, "media")),
        ((prompt, "text"), (sound, "prompt")),
        ((video, "video"), (tint, "frames")),
    ] {
        root.connect(project, shot, from, to);
    }
    let nodes = vec![
        ("prompt", prompt),
        ("silent prompt", silent),
        ("asset source", source),
        ("text to video", video),
        ("long text to video", long_video),
        ("text to image", still),
        ("fine text to image", fine_still),
        ("image to video", animated),
        ("image to video of an import", imported),
        ("depth of an import", depth),
        ("depth of a video", film_depth),
        ("poses", poses),
        ("sound effect", sound),
        ("tint", tint),
    ];
    (project, shot, nodes)
}

/// The key of each of the graph's Nodes, compiled with `node_types`.
fn keys(root: &TestRoot, node_types: &NodeRegistry) -> Vec<(&'static str, String)> {
    keys_of(root, graph(root), node_types, &endpoints())
}

fn keys_of(
    root: &TestRoot,
    (project, shot, nodes): (ProjectId, ShotId, Vec<(&'static str, NodeId)>),
    node_types: &NodeRegistry,
    endpoints: &[EndpointDescriptor],
) -> Vec<(&'static str, String)> {
    let snapshot = root.snapshot(project);
    let dag = compile(
        &snapshot.project,
        shot.into(),
        snapshot.revision,
        node_types,
        endpoints,
        &circumstances(),
    )
    .unwrap();
    let key = |id| dag.nodes.iter().find(|node| node.id == id).unwrap().key;
    let named = nodes.into_iter().map(|(name, id)| (name, key(id)));
    named.map(|(name, key)| (name, key.to_string())).collect()
}

/// As they were before the change.
const GOLDEN: [(&str, &str); 14] = [
    (
        "prompt",
        "b53502a7006a0193eea405da2f4f44bb93971b2b9aaff36d1897f941425c210e",
    ),
    (
        "silent prompt",
        "3b825992c2e9977d93770e59bd1a3fbf8deadd1d4e31b6a8e7ddca6c86a2106a",
    ),
    (
        "asset source",
        "169374f0eaa530646f88361bc24d807e4dfd84368be329b0879ebeee4659e25d",
    ),
    (
        "text to video",
        "73c9982a35013a83f5810608034c77368cfa2351bf53042d43752ad43ee4fb66",
    ),
    (
        "long text to video",
        "d07692f441b0c96e9706afb73400d785a5f5ee0a0e5bb59fba72ba89050211f9",
    ),
    (
        "text to image",
        "e8e6e643e635aa3faf20f16837c8a0b4f80036532a080da589c72a85281a2366",
    ),
    (
        "fine text to image",
        "cbb1f79f13b833f4620890e893f91392f3127676e65fdbcdfec0f286495949cf",
    ),
    (
        "image to video",
        "e97f381f132e649165194cb8b61b5f3af91d9d4e7c5ec7f68d00ab49258248ec",
    ),
    (
        "image to video of an import",
        "09dc68d74034677e0ed4a5b8004614968778ad22ab92717636c82d35bd4d02a1",
    ),
    (
        "depth of an import",
        "a5a79c11cfc29ee26e9bc204ec642a6a6f330c40882b1ff2bd14647a4575c020",
    ),
    (
        "depth of a video",
        "7d77da4f3d46b66befcbd63ec181660672d08082b95b393bc4f075d6c0cd2b18",
    ),
    (
        "poses",
        "5851751ee8a7139f90f69ce7156a18d4d31fdd848ed3fcd9594da17c04084fbc",
    ),
    (
        "sound effect",
        "3b91e55e92ddb295292acea3d0e0001b1e544d6c413d1a3513144ce0762a9c4f",
    ),
    (
        "tint",
        "ba78cb98e6dcd2e94d4c6e99a1042f66639ea110641f3a725f0b758f31fc016d",
    ),
];

/// Every Endpoint above, able to take all that M4 has to send.
fn endpoints_of_m4() -> Vec<EndpointDescriptor> {
    let every = endpoints().into_iter().map(|mut endpoint| {
        endpoint.limits.camera = CameraForm::Path { lens: true };
        endpoint.limits.characters = CharacterLimits {
            most: 2,
            images_each: 2,
            images: 4,
            fewest_each: 1,
            ..CharacterLimits::default()
        };
        endpoint.limits.controls = ControlLimits {
            images: ControlKind::ALL.into(),
            videos: ControlKind::ALL.into(),
            most: 3,
            strength: Some(StrengthRange {
                min: Millionths::new(0.0).unwrap(),
                max: Millionths::new(1.0).unwrap(),
                auto: Millionths::new(0.6).unwrap(),
            }),
            ..ControlLimits::default()
        };
        endpoint
    });
    every.collect()
}

/// Adds a Node, and then sets its params one by one.
fn add_with(
    root: &TestRoot,
    project: ProjectId,
    shot: ShotId,
    node_type: &str,
    params: Vec<(&str, ParamValue)>,
) -> NodeId {
    let node = root.add_node(project, shot, node_type, []);
    for (name, value) in params {
        root.send(Command::SetParam {
            project,
            owner: shot.into(),
            node,
            name: name.to_owned(),
            value: Some(value),
        })
        .unwrap();
    }
    node
}

/// A project whose one Shot has a camera that moves and zooms, and Nodes that
/// use all that M4 added, and the names they have here.
fn graph_of_m4(root: &TestRoot) -> (ProjectId, ShotId, Vec<(&'static str, NodeId)>) {
    let (project, _, _) = root.create("Golden M4", "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let still =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");
    let asset = root.import(project, still);
    let moves = [
        (MoveDirection::DollyIn, 2.5, 2),
        (MoveDirection::ZoomIn, 1.5, 3),
    ];
    let moves = moves.map(|(direction, amount, end)| CameraMove {
        direction,
        amount: Millionths::new(amount).unwrap(),
        start: Rational::ZERO,
        end: Rational::whole(end),
    });
    root.send(Command::ApplyCameraMoves {
        project,
        shot,
        moves: moves.into(),
    })
    .unwrap();
    let created = root.send(Command::CreateCharacter {
        project,
        name: "Mara".to_owned(),
    });
    let Ok(Reply::CharacterCreated { character, .. }) = created else {
        panic!("expected CharacterCreated, got {created:?}");
    };
    let crop = Crop {
        x: 100,
        y: 60,
        width: 600,
        height: 600,
    };
    let references = [Some(crop), None].map(|crop| CharacterReference { asset, crop });
    root.send(Command::SetCharacterReferences {
        project,
        character,
        references: references.into(),
    })
    .unwrap();

    let mara = || ("characters", ParamValue::Characters(vec![character]));
    let half = ParamValue::Strength(Strength::Share(Share::new(0.5).unwrap()));
    let exact = ("camera_fit", ParamValue::CameraFit(CameraFit::Exact));
    let add = |node_type, params| add_with(root, project, shot, node_type, params);
    let text = ParamValue::Text("Mara climbs the stairs".to_owned());
    let prompt = add("prompt", vec![("text", text)]);
    let source = add("asset_source", vec![("asset", ParamValue::Asset(asset))]);
    let set = add("set_source", vec![]);
    let depth = add("depth_map", vec![]);
    let poses = add("pose", vec![]);
    let edges = add("edges", vec![]);
    let cast = add("text_to_image", vec![mara()]);
    let steered = add("text_to_image", vec![("depth_strength", half)]);
    let directed = add("text_to_video", vec![exact]);
    let cast_and_directed = add("text_to_video", vec![mara()]);
    let animated = add("image_to_video", vec![]);
    for (from, to) in [
        ((source, "media"), (depth, "media")),
        ((source, "media"), (poses, "media")),
        ((source, "media"), (edges, "media")),
        ((prompt, "text"), (cast, "prompt")),
        ((prompt, "text"), (steered, "prompt")),
        ((depth, "depth"), (steered, "depth")),
        ((edges, "edges"), (steered, "edges")),
        ((prompt, "text"), (directed, "prompt")),
        ((set, "camera"), (directed, "camera")),
        ((prompt, "text"), (cast_and_directed, "prompt")),
        ((set, "camera"), (cast_and_directed, "camera")),
        ((prompt, "text"), (animated, "prompt")),
        ((steered, "image"), (animated, "first_image")),
        ((set, "camera"), (animated, "camera")),
    ] {
        root.connect(project, shot, from, to);
    }
    let nodes = vec![
        ("set source", set),
        ("edges", edges),
        ("text to image with a Character", cast),
        ("text to image by depth and edges", steered),
        ("text to video with a camera", directed),
        (
            "text to video with a camera and a Character",
            cast_and_directed,
        ),
        ("image to video with a camera", animated),
    ];
    (project, shot, nodes)
}

const GOLDEN_OF_M4: [(&str, &str); 7] = [
    (
        "set source",
        "80e43de3cfc4e08e6bc80764d93dfe5ec700d1b90d2a1ba742613867d07fb013",
    ),
    (
        "edges",
        "031d55dec1ba2525b4dcb4a0c88e1cfc064744ebc5ae3038e3e49e231b46a280",
    ),
    (
        "text to image with a Character",
        "98a917bc367f95d9e21708b6f2c4f7cb1467a5217c93896200eeb702527fa4d4",
    ),
    (
        "text to image by depth and edges",
        "b1054b8216ada1a67079242f6ab1a19b82d6c46bcec728516d7a81214fcfe5cc",
    ),
    (
        "text to video with a camera",
        "665e3c2ab44165c5a7c537dd5e31055d178875fba3e5d9fed4404002736d35cf",
    ),
    (
        "text to video with a camera and a Character",
        "8ded1e6d72f6db93c6f7ad699162e86233fc522adea7b35a24586241f786ed72",
    ),
    (
        "image to video with a camera",
        "8271e95bf9f456b2a634e52a13759dc1e21ad88724bd22dd63489ab8f0a50327",
    ),
];

/// An Endpoint for every Capability that M5's graph asks for, the one of speech
/// able to go by a recording.
fn endpoints_of_m5() -> Vec<EndpointDescriptor> {
    let every = [
        ("speech", Capability::TextToSpeech),
        ("alignment", Capability::Alignment),
        ("lip-sync", Capability::LipSync),
        ("talking", Capability::TalkingVideo),
        ("foley", Capability::VideoToAudio),
        ("music", Capability::TextToMusic),
    ];
    let added = every.map(|(id, capability)| {
        let mut endpoint =
            EndpointDescriptor::new(&format!("golden/{id}"), "golden", id, "1", &[capability]);
        endpoint.limits.speech.references = 2;
        endpoint.limits.speech.own_voices = Some(VoiceSet { name: None });
        endpoint
    });
    let mut all = endpoints_of_m4();
    all.extend(added);
    for endpoint in &mut all {
        if endpoint.capabilities.contains(&Capability::TextToVideo) {
            endpoint.limits.driving_audio = DrivingAudio::Optional;
        }
    }
    all
}

/// A project whose one Shot has a directed camera and Nodes of every type of
/// M5, and the names they have here.
fn graph_of_m5(root: &TestRoot) -> (ProjectId, ShotId, Vec<(&'static str, NodeId)>) {
    let (project, _, _) = root.create("Golden M5", "");
    let scene = root.create_scene(project, "Shore").unwrap();
    let shot = root
        .create_shot(project, Some(scene), "Lighthouse")
        .unwrap();
    let still =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");
    let still = root.import(project, still);
    let recording = root.import(project, recording(root.bundles()));
    root.send(Command::ApplyCameraMoves {
        project,
        shot,
        moves: vec![CameraMove {
            direction: MoveDirection::PanLeft,
            amount: Millionths::new(20.0).unwrap(),
            start: Rational::ZERO,
            end: Rational::whole(2),
        }],
    })
    .unwrap();
    let create_voice = |name: &str| {
        let created = root.send(Command::CreateVoice {
            project,
            name: name.to_owned(),
        });
        let Ok(Reply::VoiceCreated { voice, .. }) = created else {
            panic!("expected VoiceCreated, got {created:?}");
        };
        voice
    };
    let voice = create_voice("Mara");
    let bound = create_voice("Ilse");
    root.send(Command::AddVoiceBinding {
        project,
        voice: bound,
        of: ProviderVoice {
            provider: ProviderId("golden".to_owned()),
            set: None,
            voice_id: "calm".to_owned(),
        },
    })
    .unwrap();
    root.send(Command::SetVoiceReferences {
        project,
        voice,
        references: vec![VoiceReference {
            asset: recording,
            range: half_seconds([0, 3]),
        }],
    })
    .unwrap();

    let add = |node_type, params| add_with(root, project, shot, node_type, params);
    let text = ParamValue::Text("The light is out".to_owned());
    let prompt = add("prompt", vec![("text", text)]);
    let picture = add("asset_source", vec![("asset", ParamValue::Asset(still))]);
    let set = add("set_source", vec![]);
    let voice = ParamValue::Voice(Some(VoiceChoice::Voice(voice)));
    let speech = add("text_to_speech", vec![("voice", voice)]);
    let bound = ParamValue::Voice(Some(VoiceChoice::Voice(bound)));
    let bound_speech = add("text_to_speech", vec![("voice", bound)]);
    let driven = add("text_to_video", vec![]);
    let alignment = add("alignment", vec![]);
    let gain = add("gain", vec![]);
    let fade = add("fade", vec![]);
    let trim = add("trim_pad_offset", vec![]);
    let loudness = add("loudness_normalize", vec![]);
    let silence = add("silence_trim", vec![]);
    let music = add("text_to_music", vec![]);
    let mix = add("mix", vec![]);
    let directed = add("text_to_video", vec![]);
    let foley = add("video_to_audio", vec![]);
    let lips = add("lip_sync", vec![]);
    let talking = add("talking_video", vec![]);
    for (from, to) in [
        ((prompt, "text"), (speech, "text")),
        ((prompt, "text"), (bound_speech, "text")),
        ((prompt, "text"), (driven, "prompt")),
        ((bound_speech, "audio"), (driven, "audio")),
        ((speech, "audio"), (alignment, "audio")),
        ((prompt, "text"), (alignment, "text")),
        ((speech, "audio"), (gain, "audio")),
        ((gain, "audio"), (fade, "audio")),
        ((fade, "audio"), (trim, "audio")),
        ((trim, "audio"), (loudness, "audio")),
        ((loudness, "audio"), (silence, "audio")),
        ((prompt, "text"), (music, "prompt")),
        ((silence, "audio"), (mix, "audio_1")),
        ((music, "audio"), (mix, "audio_2")),
        ((prompt, "text"), (directed, "prompt")),
        ((set, "camera"), (directed, "camera")),
        ((directed, "video"), (foley, "video")),
        ((directed, "video"), (lips, "video")),
        ((speech, "audio"), (lips, "audio")),
        ((picture, "media"), (talking, "image")),
        ((speech, "audio"), (talking, "audio")),
    ] {
        root.connect(project, shot, from, to);
    }
    let nodes = vec![
        ("set source", set),
        ("speech by a recording", speech),
        ("speech by a Provider's voice", bound_speech),
        ("text to video led by a sound", driven),
        ("alignment", alignment),
        ("gain", gain),
        ("fade", fade),
        ("trim, pad and offset", trim),
        ("loudness", loudness),
        ("silence trim", silence),
        ("music", music),
        ("mix", mix),
        ("text to video with a camera", directed),
        ("foley", foley),
        ("lip-sync", lips),
        ("talking video", talking),
    ];
    (project, shot, nodes)
}

const GOLDEN_OF_M5: [(&str, &str); 16] = [
    (
        "set source",
        "096a5ea2cf0b963af116067a6e3a959ebf706469d0b0eafa6ca3c7b77a1a0f54",
    ),
    (
        "speech by a recording",
        "6a44c8bb4ef5a15e5c14779e000d44601469bd57fb3e2f5d324930833237aa55",
    ),
    (
        "speech by a Provider's voice",
        "c098856a7d61182c44d642c27ff4437d4a4576a899f2f3d7e3257507767a8fe1",
    ),
    (
        "text to video led by a sound",
        "6d921cbc0ad3364a2ee575762a9f5a579eee641707c9d8d74b68ef5f4a0ba724",
    ),
    (
        "alignment",
        "0c48ec69306320ad3f8c6a3600c26cfc0c247e40ea4b8e0ac5ab3b5d4e0049b6",
    ),
    (
        "gain",
        "1fcfac16debd263276be0bfca6decae39450a7402fed7d0fe1b253560b1414f8",
    ),
    (
        "fade",
        "013a2d16f4f23cbedcbf3345a5ef58b91c684861018b92f8df165130016fbd44",
    ),
    (
        "trim, pad and offset",
        "03603c38ece34e7da597b170f95c1ca48ca037e2f3b57cb64649105c60aba05f",
    ),
    (
        "loudness",
        "80979808bf20e2062e9dc15a8ec2c703b8706d9091526af4718114f295edba03",
    ),
    (
        "silence trim",
        "96920b0f731f34578a65aad35579c7d3e4c488a9279104db6b802e2d0d30e139",
    ),
    (
        "music",
        "13e9d86edb99942387926b95629b9e8b0328173d3aaae9cf8479bf7ee365c881",
    ),
    (
        "mix",
        "9249e4b3ab46f89519d67d9bc896ae0d63a933e592c0e06b635ba81d1784a5c8",
    ),
    (
        "text to video with a camera",
        "02ab69c9d424895e21078149c2a166aadbfba2a7990933a77c8ce6a17d41cf1b",
    ),
    (
        "foley",
        "f73bcd21d3a7757601dbe8da60a4f9178a8673e694401f252277bc05ccc456b3",
    ),
    (
        "lip-sync",
        "1e712fa3507207011ac1fbc2f7e8cee6f15a0852d6b147ba8eaed84c47db5854",
    ),
    (
        "talking video",
        "71944322790854c99b45bbfb445f79fec0544a1aea788325a8f21156f0388c16",
    ),
];

/// An Endpoint for every Capability that M6's graph asks for.
fn endpoints_of_m6() -> Vec<EndpointDescriptor> {
    let mut all = endpoints_of_m5();
    let three_d = [Capability::ImageTo3D];
    let mut shape = EndpointDescriptor::new("golden/shape", "golden", "shape", "1", &three_d);
    shape.limits.three_d = ThreeDLimits {
        kinds: vec![ThreeDKind::Mesh],
        ..ThreeDLimits::default()
    };
    all.push(shape);
    all
}

/// A project whose one Shot has a Set with a box in it, and Nodes of every type of
/// M6, and the names they have here.
fn graph_of_m6(root: &TestRoot) -> (ProjectId, ShotId, Vec<(&'static str, NodeId)>) {
    let (project, _, _) = root.create("Golden M6", "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let still =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");
    let asset = root.import(project, still);
    let added = root.send(Command::AddSimpleShape {
        project,
        shape: SimpleShape::Box,
    });
    let Ok(Reply::AssetKept { asset: block, .. }) = added else {
        panic!("expected AssetKept, got {added:?}");
    };
    root.send(Command::PlaceSetPiece {
        project,
        holder: SetHolder::Shot(shot),
        asset: block,
        name: Some("Block".to_owned()),
        transform: Transform::default(),
    })
    .unwrap();

    let add = |node_type, params| add_with(root, project, shot, node_type, params);
    let source = add("asset_source", vec![("asset", ParamValue::Asset(asset))]);
    let set = add("set_source", vec![]);
    let filmed = add("render_set", vec![]);
    let still = add("render_set_still", vec![]);
    let depth = add("depth_map", vec![]);
    let lifted = add("depth_to_mesh", vec![]);
    let shape = add("image_to_3d", vec![]);
    let steered = add("image_to_video", vec![]);
    let prompt = add("prompt", vec![]);
    for (from, to) in [
        ((set, "set"), (filmed, "set")),
        ((set, "set"), (still, "set")),
        ((still, "guide"), (depth, "media")),
        ((still, "guide"), (lifted, "image")),
        ((still, "depth"), (lifted, "depth")),
        ((source, "media"), (shape, "front")),
        ((prompt, "text"), (steered, "prompt")),
        ((still, "guide"), (steered, "first_image")),
        ((filmed, "depth"), (steered, "depth")),
    ] {
        root.connect(project, shot, from, to);
    }
    let nodes = vec![
        ("set source", set),
        ("render set", filmed),
        ("render set still", still),
        ("depth of a still of the Set", depth),
        ("depth to mesh", lifted),
        ("image to 3D", shape),
        ("image to video by the Set's depth", steered),
    ];
    (project, shot, nodes)
}

const GOLDEN_OF_M6: [(&str, &str); 7] = [
    (
        "set source",
        "ee7f02b8eb2699cf46c323ed30cecd39ec016101701f89a4c260bdecc6744c44",
    ),
    (
        "render set",
        "b12ab768a7424632dc123dc4b969c9c8f4a8a88954db2950bc0a26bbe1aec850",
    ),
    (
        "render set still",
        "bd978b587c7cac9a784f48a692a0a356b11fb67b08c6a5d4691aa4baf7136bd8",
    ),
    (
        "depth of a still of the Set",
        "6463a8725a0a798d96c3781c9c6310396bf4927c9fe86e63d693e0f06b6a3546",
    ),
    (
        "depth to mesh",
        "6c56c2d52432fc0687d6ad5a3b97e9d4e6e34797bdfd8309f2001dbe8e17e57d",
    ),
    (
        "image to 3D",
        "9c2c8f9a5902b02dee73a82fff14b71d3b3855b6be9a6c30fc16158627e47fde",
    ),
    (
        "image to video by the Set's depth",
        "744d06b1b067e2a481e7a5769cd3915084effd7153fb21c641786ec72c34cfde",
    ),
];

fn golden() -> Vec<(&'static str, String)> {
    GOLDEN.map(|(name, key)| (name, key.to_owned())).into()
}

#[test]
fn every_key_of_the_graphs_of_m1_to_m3_is_as_it_was() {
    let root = TestRoot::new();

    assert_eq!(keys(&root, &studio_app::nodes::node_types()), golden());
}

#[test]
fn every_key_of_a_graph_of_m4_is_as_it_was() {
    let root = TestRoot::new();
    let node_types = studio_app::nodes::node_types();

    let keys = keys_of(&root, graph_of_m4(&root), &node_types, &endpoints_of_m4());

    let golden = GOLDEN_OF_M4.map(|(name, key)| (name, key.to_owned()));
    assert_eq!(keys, golden);
}

#[test]
fn every_key_of_a_graph_of_m5_is_as_it_was() {
    let root = TestRoot::new();
    let node_types = studio_app::nodes::node_types();

    let keys = keys_of(&root, graph_of_m5(&root), &node_types, &endpoints_of_m5());

    let golden = GOLDEN_OF_M5.map(|(name, key)| (name, key.to_owned()));
    assert_eq!(keys, golden);
}

#[test]
fn every_key_of_a_graph_of_m6_is_as_it_was() {
    let root = TestRoot::new();
    let node_types = studio_app::nodes::node_types();

    let keys = keys_of(&root, graph_of_m6(&root), &node_types, &endpoints_of_m6());

    let golden = GOLDEN_OF_M6.map(|(name, key)| (name, key.to_owned()));
    assert_eq!(keys, golden);
}

#[test]
fn a_node_type_that_gains_a_param_and_an_optional_input_keeps_its_keys() {
    let root = TestRoot::new();
    let mut gained = NodeRegistry::default();
    let every = studio_app::nodes::node_types();
    for descriptor in every.descriptors() {
        let executor = every.executor(&descriptor.id).unwrap().clone();
        let mut descriptor = descriptor.clone();
        if descriptor.id.0 == "text_to_video" {
            let grain = ("grain".to_owned(), ParamValue::Integer(0));
            descriptor.params.extend([grain]);
            descriptor.added_params.insert("grain".to_owned());
            let style = PortDecl::optional("style", PortType::Text);
            descriptor.inputs.insert(0, style);
        }
        gained.register(descriptor, executor).unwrap();
    }

    assert_eq!(keys(&root, &gained), golden());
}
