//! Ticket #245: what M4's clients and engines say about a Shot's Node Graph,
//! Runs and Takes still reads, and is written the same, now that a Cue may
//! own them too. The fixture was taken before that change.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use studio_core::api::{Event, Reply, Request};
use studio_core::{Error, ExecutionDag, JobRecord};

fn fixture(of: &str) -> Vec<Value> {
    let all: Value = serde_json::from_str(include_str!("fixtures/m4_messages.json")).unwrap();
    all[of].as_array().expect("a list").clone()
}

fn read_and_written_alike<T: Serialize + DeserializeOwned>(of: &str) {
    let mut changed = Vec::new();
    for message in fixture(of) {
        match serde_json::from_value::<T>(message.clone()) {
            Ok(read) => {
                let written = serde_json::to_value(&read).unwrap();
                if written != message {
                    changed.push(format!("{message}\nis now written\n{written}"));
                }
            }
            Err(error) => changed.push(format!("{message}\nno longer reads: {error}")),
        }
    }
    assert!(changed.is_empty(), "{}", changed.join("\n\n"));
}

#[test]
fn m4_messages_read_and_are_written_as_they_were() {
    read_and_written_alike::<Request>("requests");
    read_and_written_alike::<Event>("events");
    read_and_written_alike::<Reply>("replies");
    read_and_written_alike::<ExecutionDag>("dags");
    read_and_written_alike::<JobRecord>("jobs");
    read_and_written_alike::<Error>("errors");
}
