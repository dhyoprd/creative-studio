//! Ticket #245: what M4's clients and engines say about a Shot's Node Graph,
//! Runs and Takes still reads, and is written the same, now that a Cue may
//! own them too. The fixture was taken before that change.
//!
//! Ticket #326: nor does 3D media change what M5's say. Their fixture was taken
//! before it too: a Shot with a directed camera, a Cue, a Voice and a Character
//! are made, compiled, Run and seeded.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use studio_core::api::{Event, Reply, Request};
use studio_core::{Error, ExecutionDag, JobRecord};

const M4: &str = include_str!("fixtures/m4_messages.json");
const M5: &str = include_str!("fixtures/m5_messages.json");

fn read_and_written_alike<T: Serialize + DeserializeOwned>(
    messages: &str,
    of: &str,
    passed_over: fn(&mut Value),
) {
    let all: Value = serde_json::from_str(messages).unwrap();
    let mut changed = Vec::new();
    for message in all[of].as_array().expect("a list").clone() {
        match serde_json::from_value::<T>(message.clone()) {
            Ok(read) => {
                let mut written = serde_json::to_value(&read).unwrap();
                passed_over(&mut written);
                if written != message {
                    changed.push(format!("{message}\nis now written\n{written}"));
                }
            }
            Err(error) => changed.push(format!("{message}\nno longer reads: {error}")),
        }
    }
    assert!(changed.is_empty(), "{}", changed.join("\n\n"));
}

/// A snapshot also lists the Cues since, which no M4 project has. A client that
/// knows none passes over them.
fn without_cues(message: &mut Value) {
    if let Some(project) = message.pointer_mut("/snapshot/project") {
        let cues = project.as_object_mut().unwrap().remove("cues");
        assert_eq!(cues, Some(Value::Array(Vec::new())));
    }
}

#[test]
fn m4_messages_read_and_are_written_as_they_were() {
    read_and_written_alike::<Request>(M4, "requests", without_cues);
    read_and_written_alike::<Event>(M4, "events", without_cues);
    read_and_written_alike::<Reply>(M4, "replies", without_cues);
    read_and_written_alike::<ExecutionDag>(M4, "dags", without_cues);
    read_and_written_alike::<JobRecord>(M4, "jobs", without_cues);
    read_and_written_alike::<Error>(M4, "errors", without_cues);
}

#[test]
fn m5_messages_read_and_are_written_as_they_were() {
    let nothing = |_: &mut Value| {};
    read_and_written_alike::<Request>(M5, "requests", nothing);
    read_and_written_alike::<Event>(M5, "events", nothing);
    read_and_written_alike::<Reply>(M5, "replies", nothing);
    read_and_written_alike::<Error>(M5, "errors", nothing);
}
