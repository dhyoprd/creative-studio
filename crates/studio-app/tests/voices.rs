//! Ticket #265: a project's Voices through the Command/Event API, in process and
//! over JSON-RPC. Nothing speaks yet.

mod common;

use std::path::{Path, PathBuf};

use common::film::Film;
use common::sounds::{RATE, in_process, over_json_rpc, write};
use common::studio::Studio;
use studio_core::api::{Command, Mutation, Reply};
use studio_core::{
    AssetId, CharacterId, Error, Project, ProviderId, ProviderVoice, Rational, SoundLayout,
    SpokenVoice, TimeRange, Voice, VoiceBinding, VoiceId, VoiceMade, VoiceProblem, VoiceReference,
};

/// A sound of two seconds.
fn recording(bundles: &Path) -> PathBuf {
    let file = bundles.join("mara.wav");
    write(&file, SoundLayout::Mono, &vec![0.25; RATE as usize * 2]);
    file
}

fn still() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png")
}

fn half(count: i64) -> Rational {
    Rational::new(count, 2).unwrap()
}

fn range(start: i64, end: i64) -> Option<TimeRange> {
    let (start, end) = (half(start), half(end));
    Some(TimeRange { start, end })
}

fn elevenlabs(voice_id: &str) -> ProviderVoice {
    ProviderVoice {
        provider: ProviderId("elevenlabs".to_owned()),
        set: None,
        voice_id: voice_id.to_owned(),
    }
}

fn ready_made(voice: ProviderVoice) -> VoiceBinding {
    VoiceBinding {
        voice,
        made: VoiceMade::ReadyMade,
    }
}

fn named(id: VoiceId, name: &str) -> Voice {
    Voice {
        id,
        name: name.to_owned(),
        description: None,
        references: Vec::new(),
        bindings: Vec::new(),
    }
}

fn create(film: &mut Film<'_>, name: &str) -> VoiceId {
    let (project, name) = (film.project, name.to_owned());
    match film.in_one_step(Command::CreateVoice { project, name }) {
        Reply::VoiceCreated { voice, .. } => voice,
        other => panic!("expected VoiceCreated, got {other:?}"),
    }
}

fn listed(film: &mut Film<'_>) -> Vec<SpokenVoice> {
    let project = film.project;
    match film.send(Command::ListVoices { project }) {
        Reply::Voices { voices, .. } => voices,
        other => panic!("expected Voices, got {other:?}"),
    }
}

fn project(film: &mut Film<'_>) -> Project {
    film.snapshot().project
}

/// The names of the Characters that have a Voice, and which it is.
fn speakers(film: &mut Film<'_>) -> Vec<(CharacterId, VoiceId)> {
    let cast = project(film).characters.into_iter();
    cast.filter_map(|c| Some((c.id, c.voice?))).collect()
}

/// Every command is one step that undo takes back, and what they leave is there
/// again when the project is reopened.
fn a_client_manages_the_voices(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let project_id = film.project;
    assert_eq!(listed(film), []);
    let asset = film.import(&recording(bundles));

    let mara = create(film, "  Mara ");
    film.await_change(Mutation::CreateVoice);
    let bo = create(film, "Bo");
    assert_eq!([mara, bo], [1, 2].map(VoiceId));

    let references = vec![
        VoiceReference {
            asset,
            range: range(1, 3),
        },
        VoiceReference { asset, range: None },
    ];
    let (first, second) = (elevenlabs("first"), elevenlabs("second"));
    let elsewhere = ProviderVoice {
        set: Some("cloning".to_owned()),
        ..first.clone()
    };
    let bind = |of: &ProviderVoice| Command::AddVoiceBinding {
        project: project_id,
        voice: mara,
        of: of.clone(),
    };
    for (command, mutation) in [
        (
            Command::SetVoiceDescription {
                project: project_id,
                voice: mara,
                description: Some("Low and dry".to_owned()),
            },
            Mutation::SetVoiceDescription,
        ),
        (
            Command::SetVoiceReferences {
                project: project_id,
                voice: mara,
                references: references.clone(),
            },
            Mutation::SetVoiceReferences,
        ),
        (bind(&first), Mutation::AddVoiceBinding),
        (bind(&elsewhere), Mutation::AddVoiceBinding),
        (
            Command::RenameVoice {
                project: project_id,
                voice: bo,
                name: "Rex".to_owned(),
            },
            Mutation::RenameVoice,
        ),
    ] {
        film.in_one_step(command);
        film.await_change(mutation);
    }

    let mut expected = Voice {
        description: Some("Low and dry".to_owned()),
        references,
        bindings: vec![ready_made(first), ready_made(elsewhere.clone())],
        ..named(mara, "Mara")
    };
    let rex = named(bo, "Rex");
    assert_eq!(project(film).voices, [expected.clone(), rex.clone()]);

    // Another from the same set takes the place of the one that was there.
    film.in_one_step(bind(&second));
    expected.bindings[0] = ready_made(second.clone());
    assert_eq!(project(film).voices[0], expected);
    film.in_one_step(Command::RemoveVoiceBinding {
        project: project_id,
        voice: mara,
        of: second,
    });
    film.await_change(Mutation::RemoveVoiceBinding);
    expected.bindings.remove(0);
    assert_eq!(project(film).voices[0], expected);

    let kept = project(film);
    let path = bundles.join("Lighthouse.studio");
    film.send(Command::CloseProject {
        project: project_id,
    });
    let Reply::Opened { project: again, .. } = film.send(Command::OpenProject { path }) else {
        panic!("expected Opened");
    };
    film.project = again;
    film.studio.watch(again);
    assert_eq!(project(film), kept);
    film.in_one_step(Command::DeleteVoice {
        project: again,
        voice: bo,
    });
    film.await_change(Mutation::DeleteVoice);
    assert_eq!(create(film, "Rex"), VoiceId(3), "no id is given out twice");
}

/// It can't be taken away from under the Voice.
fn a_sound_stays_while_a_voice_refers_to_it(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let project_id = film.project;
    let mara = create(film, "Mara");
    let asset = film.import(&recording(bundles));
    let refer = Command::SetVoiceReferences {
        project: project_id,
        voice: mara,
        references: vec![VoiceReference { asset, range: None }],
    };
    film.in_one_step(refer);
    let before = project(film);

    for (assets, references) in [(1, 0), (0, 0)] {
        film.send(Command::Undo {
            project: project_id,
        });
        let now = project(film);
        let left = (now.assets.len(), now.voices[0].references.len());
        assert_eq!(left, (assets, references));
    }
    for _ in 0..2 {
        film.send(Command::Redo {
            project: project_id,
        });
    }
    assert_eq!(project(film), before);
}

#[test]
fn a_sound_stays_while_a_voice_refers_to_it_in_process() {
    in_process(a_sound_stays_while_a_voice_refers_to_it);
}

#[test]
fn a_sound_stays_while_a_voice_refers_to_it_over_json_rpc() {
    over_json_rpc(a_sound_stays_while_a_voice_refers_to_it);
}

/// Two Characters speak in one Voice until it is deleted, and again after undo.
fn characters_own_voices(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let project_id = film.project;
    let [ana, bo, cy] = ["Ana", "Bo", "Cy"].map(|name| film.create_character(name));
    let [low, high] = ["Low", "High"].map(|name| create(film, name));
    let speak = |character, voice| Command::SetCharacterVoice {
        project: project_id,
        character,
        voice,
    };

    for (character, voice) in [(ana, high), (bo, low), (cy, low), (ana, low), (ana, high)] {
        film.in_one_step(speak(character, Some(voice)));
        film.await_change(Mutation::SetCharacterVoice);
    }
    assert_eq!(speakers(film), [(ana, high), (bo, low), (cy, low)]);
    let owned = |voice, name, characters: &[CharacterId]| SpokenVoice {
        voice: named(voice, name),
        characters: characters.to_vec(),
    };
    let both = [owned(low, "Low", &[bo, cy]), owned(high, "High", &[ana])];
    assert_eq!(listed(film), both);

    // In one step, and undo gives it back to them.
    film.in_one_step(Command::DeleteVoice {
        project: project_id,
        voice: low,
    });
    assert_eq!(speakers(film), [(ana, high)]);
    film.send(Command::Undo {
        project: project_id,
    });
    assert_eq!(listed(film), both);
    film.in_one_step(speak(ana, None));
    assert_eq!(speakers(film), [(bo, low), (cy, low)]);

    // A Character that is brought back speaks as before.
    film.in_one_step(Command::DeleteCharacter {
        project: project_id,
        character: bo,
    });
    assert_eq!(listed(film)[0].characters, [cy]);
}

/// Each thing that can't be is refused with its own reason, and changes nothing.
fn what_cannot_be_is_refused(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let project = film.project;
    let sound = film.import(&recording(bundles));
    let picture = film.import(&still());
    let mara = create(film, "Mara");
    let bo = create(film, "Bo");
    let ana = film.create_character("Ana");
    let before = film.snapshot();

    let name_taken = VoiceProblem::NameTaken {
        name: "Mara".to_owned(),
        voice: mara,
    };
    let rename = |voice, name: &str| Command::RenameVoice {
        project,
        voice,
        name: name.to_owned(),
    };
    let refer = |asset, range| Command::SetVoiceReferences {
        project,
        voice: mara,
        references: vec![VoiceReference { asset, range }],
    };
    let of = elevenlabs("abc");
    let unknown = AssetId(99);
    let (nothing, outside) = (range(2, 2), range(3, 5));
    for (command, problem) in [
        (
            Command::CreateVoice {
                project,
                name: " Mara".to_owned(),
            },
            name_taken.clone(),
        ),
        (rename(bo, "Mara"), name_taken),
        (rename(bo, " "), VoiceProblem::BlankName),
        (
            refer(unknown, None),
            VoiceProblem::UnknownAsset { asset: unknown },
        ),
        (
            refer(picture, None),
            VoiceProblem::NotAudio { asset: picture },
        ),
        (
            refer(sound, nothing),
            VoiceProblem::EmptyRange {
                asset: sound,
                range: nothing.unwrap(),
            },
        ),
        (
            refer(sound, outside),
            VoiceProblem::RangeOutside {
                asset: sound,
                range: outside.unwrap(),
                duration: half(4),
            },
        ),
        (
            Command::AddVoiceBinding {
                project,
                voice: mara,
                of: elevenlabs(" "),
            },
            VoiceProblem::BlankBinding,
        ),
        (
            Command::RemoveVoiceBinding {
                project,
                voice: mara,
                of: of.clone(),
            },
            VoiceProblem::NotBound { voice: of.clone() },
        ),
    ] {
        assert_eq!(film.refusal(command), Error::VoiceRefused { problem });
    }

    let missing = VoiceId(9);
    for command in [
        rename(missing, "Cy"),
        Command::DeleteVoice {
            project,
            voice: missing,
        },
        Command::SetVoiceDescription {
            project,
            voice: missing,
            description: None,
        },
        Command::SetVoiceReferences {
            project,
            voice: missing,
            references: Vec::new(),
        },
        Command::AddVoiceBinding {
            project,
            voice: missing,
            of: of.clone(),
        },
        Command::RemoveVoiceBinding {
            project,
            voice: missing,
            of,
        },
        Command::SetCharacterVoice {
            project,
            character: ana,
            voice: Some(missing),
        },
    ] {
        let refused = film.refusal(command);
        assert_eq!(refused, Error::VoiceNotFound { voice: missing });
    }
    let nobody = CharacterId(9);
    let refused = film.refusal(Command::SetCharacterVoice {
        project,
        character: nobody,
        voice: Some(mara),
    });
    assert_eq!(refused, Error::CharacterNotFound { character: nobody });
    assert_eq!(film.snapshot(), before);
}

#[test]
fn a_client_manages_the_voices_in_process() {
    in_process(a_client_manages_the_voices);
}

#[test]
fn a_client_manages_the_voices_over_json_rpc() {
    over_json_rpc(a_client_manages_the_voices);
}

#[test]
fn characters_own_voices_in_process() {
    in_process(characters_own_voices);
}

#[test]
fn characters_own_voices_over_json_rpc() {
    over_json_rpc(characters_own_voices);
}

#[test]
fn what_cannot_be_is_refused_in_process() {
    in_process(what_cannot_be_is_refused);
}

#[test]
fn what_cannot_be_is_refused_over_json_rpc() {
    over_json_rpc(what_cannot_be_is_refused);
}
