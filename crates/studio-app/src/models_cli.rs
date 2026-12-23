//! `studio-app models`: lists, downloads, checks and deletes the weights of
//! local Models without an engine (ADR-0035). It works on the store itself, so
//! it can run beside engines that use the same one.
//!
//! Results go to stdout. Progress and errors go to stderr.

use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::ExitCode;

use studio_core::{
    EndpointId, ModelState, ModelStatus, WeightError, WeightFailure, WeightManifest,
    WeightProgress, WeightStore, WeightWatch,
};
use studio_ml::ProvidersConfig;
use studio_ml::weights::{Store, StoreConfig, catalog};

use crate::config;

const HELP: &str = "\
Downloads and keeps the weights of local Models. Engines may be running.

Usage:
  studio-app models list                              how every Model stands
  studio-app models pull <endpoint> [--accept-license]
                                                      download one, or carry on
  studio-app models verify [<endpoint>...]            compare the files with their
                                                      SHA-256 and delete damaged ones;
                                                      all downloaded Models by default
  studio-app models rm <endpoint>                     delete one

Options:
  --accept-license        accept the licence of a Model that asks for it; it is
                          remembered for this user
  --models-dir <path>     the folder of the weights, if not this user's own
  --licenses-file <path>  the file that remembers accepted licences

An interrupted download keeps what it has, and the next one carries on.

Exit codes:
  0  done
  1  it failed for another reason, such as the network
  2  the command line is wrong
  3  there is no such Model, or it isn't downloaded
  4  its licence must be accepted first
  5  it is in use or being downloaded
  6  a file has the wrong SHA-256, size or format, and was deleted
  7  the disk has too little space
";

const FAILED: u8 = 1;
const USAGE: u8 = 2;
const NOT_THERE: u8 = 3;
const LICENCE: u8 = 4;
const BUSY: u8 = 5;
const UNSOUND: u8 = 6;
const NO_SPACE: u8 = 7;

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    List,
    Pull {
        endpoint: EndpointId,
        accept_licences: bool,
    },
    Verify(Vec<EndpointId>),
    Remove(EndpointId),
}

/// Why a command didn't do as asked: the exit code, and what to say.
type Failure = (u8, String);

/// Runs what `args`, those after `models`, ask for.
pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let ran = match parse(args) {
        Ok((Action::Help, ..)) => {
            say(HELP.trim_end());
            Ok(())
        }
        Ok((action, config, providers)) => {
            carry_out(&action, &Store::new(config, catalog(), &providers))
        }
        Err(error) => Err((
            USAGE,
            format!("{error}\nstudio-app models --help says what there is"),
        )),
    };
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            complain(&message);
            ExitCode::from(code)
        }
    }
}

fn parse(
    args: impl IntoIterator<Item = OsString>,
) -> Result<(Action, StoreConfig, ProvidersConfig), String> {
    let (mut help, mut accept_licences) = (false, false);
    let (mut models_dir, mut licences_file) = (None, None);
    let mut providers = ProvidersConfig::default();
    let mut words = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| args.next().ok_or_else(|| format!("{flag} needs a value"));
        match arg.to_str() {
            Some("--help" | "-h") => help = true,
            Some("--accept-license") => accept_licences = true,
            Some(flag @ "--models-dir") => models_dir = Some(PathBuf::from(value(flag)?)),
            Some(flag @ "--licenses-file") => licences_file = Some(PathBuf::from(value(flag)?)),
            Some(flag @ "--test-loopback-port") => {
                config::require_test_build(flag)?;
                let port = config::number(flag, value(flag)?, "a port number")?;
                providers.loopback_port = Some(port);
            }
            Some(word) if !word.starts_with('-') => words.push(word.to_owned()),
            _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
        }
    }
    let mut words = words.into_iter();
    let command = words.next();
    let mut endpoints: Vec<_> = words.map(EndpointId).collect();
    let action = match command.as_deref() {
        _ if help => Action::Help,
        None => return Err("models needs a command".to_owned()),
        Some("list") if endpoints.is_empty() => Action::List,
        Some("list") => return Err("models list takes no Endpoint".to_owned()),
        Some("verify") => Action::Verify(endpoints),
        Some(command @ ("pull" | "rm")) => {
            let (Some(endpoint), true) = (endpoints.pop(), endpoints.is_empty()) else {
                return Err(format!("models {command} needs one Endpoint"));
            };
            match command {
                "pull" => Action::Pull {
                    endpoint,
                    accept_licences,
                },
                _ => Action::Remove(endpoint),
            }
        }
        Some(other) => return Err(format!("models has no command {other}")),
    };
    if accept_licences && !matches!(action, Action::Pull { .. } | Action::Help) {
        return Err("--accept-license is for models pull".to_owned());
    }
    if action == Action::Help {
        // It needs no store, so it works where none can be found.
        let nowhere = StoreConfig {
            dir: PathBuf::new(),
            licences_file: PathBuf::new(),
        };
        return Ok((action, nowhere, providers));
    }
    Ok((
        action,
        config::weight_store(models_dir, licences_file)?,
        providers,
    ))
}

fn carry_out(action: &Action, store: &Store) -> Result<(), Failure> {
    match action {
        Action::Help => Ok(()),
        Action::List => list(store),
        Action::Pull {
            endpoint,
            accept_licences,
        } => pull(store, find(store, endpoint)?, *accept_licences),
        Action::Verify(endpoints) => verify(store, endpoints),
        Action::Remove(endpoint) => remove(store, find(store, endpoint)?),
    }
}

fn find<'a>(store: &'a Store, endpoint: &EndpointId) -> Result<&'a WeightManifest, Failure> {
    let mut manifests = store.manifests().iter();
    manifests
        .find(|manifest| manifest.endpoint == *endpoint)
        .ok_or_else(|| {
            let message = format!(
                "there is no local Model {endpoint}; `studio-app models list` names them all"
            );
            (NOT_THERE, message)
        })
}

fn list(store: &Store) -> Result<(), Failure> {
    if store.manifests().is_empty() {
        complain("this version has no local Models");
        return Ok(());
    }
    let mut rows = vec![["ENDPOINT", "STATE", "SIZE", "ON DISK", "LICENCE"].map(str::to_owned)];
    let mut unreadable = None;
    for manifest in store.manifests() {
        let status = store.status(manifest);
        rows.push([
            manifest.endpoint.to_string(),
            state(&status),
            size(manifest.size()),
            size(status.disk_use),
            licences(&status),
        ]);
        unreadable = unreadable.or(status.last_failure);
    }
    let width = |column: usize| rows.iter().map(|row| row[column].len()).max().unwrap_or(0);
    let widths: [usize; 5] = std::array::from_fn(width);
    for row in &rows {
        let cells = row.iter().zip(widths);
        let line: Vec<_> = cells
            .map(|(cell, width)| format!("{cell:width$}"))
            .collect();
        say(line.join("  ").trim_end());
    }
    match unreadable {
        Some(failure) => Err((FAILED, failure.to_string())),
        None => Ok(()),
    }
}

fn state(status: &ModelStatus) -> String {
    match status.state {
        ModelState::Downloaded if status.in_use => "in use".to_owned(),
        ModelState::Downloaded => "downloaded".to_owned(),
        ModelState::Downloading { received, total } => {
            format!("downloading, {} %", percent(received, total))
        }
        ModelState::Verifying { checked, total } => {
            format!("verifying, {} %", percent(checked, total))
        }
        ModelState::NotDownloaded if status.disk_use > 0 => "partly downloaded".to_owned(),
        ModelState::NotDownloaded => "not downloaded".to_owned(),
    }
}

/// The licences of its files, each once.
fn licences(status: &ModelStatus) -> String {
    let mut names: Vec<String> = Vec::new();
    for file in &status.manifest.files {
        let mut name = file.licence.id.clone();
        if status.licences_to_accept.contains(&file.licence) {
            name += " (not accepted)";
        }
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

fn pull(store: &Store, manifest: &WeightManifest, accept_licences: bool) -> Result<(), Failure> {
    let endpoint = &manifest.endpoint;
    if accept_licences {
        let accepted = store.accept_licences(manifest);
        accepted.map_err(|error| failure(endpoint, &error))?;
    }
    watching("downloading", endpoint, |watch| {
        store.download(manifest, watch)
    })?;
    say(&format!("{endpoint} is downloaded"));
    Ok(())
}

fn verify(store: &Store, endpoints: &[EndpointId]) -> Result<(), Failure> {
    let mut manifests = Vec::new();
    for endpoint in endpoints {
        manifests.push(find(store, endpoint)?);
    }
    if endpoints.is_empty() {
        let all = store.manifests().iter();
        manifests = all
            .filter(|manifest| store.status(manifest).state == ModelState::Downloaded)
            .collect();
        if manifests.is_empty() {
            complain("no Model is downloaded");
        }
    }
    // One bad Model doesn't keep the others from being checked.
    let mut first = None;
    for manifest in manifests {
        let endpoint = &manifest.endpoint;
        let verified = watching("verifying", endpoint, |watch| store.verify(manifest, watch));
        match verified {
            Ok(()) => say(&format!("{endpoint} is sound")),
            Err(failure) if first.is_none() => first = Some(failure),
            Err((_, message)) => complain(&message),
        }
    }
    first.map_or(Ok(()), Err)
}

fn remove(store: &Store, manifest: &WeightManifest) -> Result<(), Failure> {
    let endpoint = &manifest.endpoint;
    let before = store.status(manifest).disk_use;
    let deleted = store.delete(manifest);
    deleted.map_err(|error| failure(endpoint, &error))?;
    let freed = before.saturating_sub(store.status(manifest).disk_use);
    say(&match (before, freed) {
        (0, _) => format!("{endpoint} was not downloaded"),
        (_, 0) => format!("{endpoint} shares its files with other Models, so they stay"),
        _ => format!("{endpoint} is deleted, which frees {}", size(freed)),
    });
    Ok(())
}

/// Does `work` while showing how far it is.
fn watching(
    doing: &str,
    endpoint: &EndpointId,
    work: impl FnOnce(&mut WeightWatch<'_>) -> Result<(), WeightError>,
) -> Result<(), Failure> {
    let stderr = std::io::stderr();
    let mut meter = Meter {
        terminal: stderr.is_terminal(),
        out: stderr,
        what: format!("{doing} {endpoint}"),
        shown: None,
    };
    let done = work(&mut |progress| {
        meter.show(progress);
        ControlFlow::Continue(())
    });
    meter.end();
    done.map_err(|error| failure(endpoint, &error))
}

/// Shows progress: on a terminal as one line that changes, and elsewhere,
/// such as in a log, as a line for every tenth of the way.
struct Meter<W> {
    terminal: bool,
    out: W,
    what: String,
    shown: Option<String>,
}

impl<W: Write> Meter<W> {
    fn show(&mut self, WeightProgress { done, total }: WeightProgress) {
        let percent = percent(done, total);
        let line = if self.terminal {
            let (done, total) = (size(done), size(total));
            format!("{}: {percent} %, {done} of {total}", self.what)
        } else {
            let (tenth, total) = (percent / 10 * 10, size(total));
            format!("{}: {tenth} % of {total}", self.what)
        };
        if self.shown.as_ref() == Some(&line) {
            return;
        }
        // Nobody may be listening, which is no reason to stop.
        let _ = if self.terminal {
            // Spaces cover what a longer line left.
            let before = self.shown.as_ref().map_or(0, String::len);
            write!(self.out, "\r{line:before$}")
        } else {
            writeln!(self.out, "{line}")
        };
        let _ = self.out.flush();
        self.shown = Some(line);
    }

    /// Leaves the cursor on a line of its own.
    fn end(&mut self) {
        if self.terminal && self.shown.is_some() {
            let _ = writeln!(self.out);
        }
    }
}

fn failure(endpoint: &EndpointId, error: &WeightError) -> Failure {
    let code = match error {
        WeightError::LicenceNotAccepted { .. } => LICENCE,
        WeightError::NotDownloaded { .. } => NOT_THERE,
        WeightError::InUse | WeightError::Busy => BUSY,
        WeightError::Failed(
            WeightFailure::HashMismatch { .. }
            | WeightFailure::WrongSize { .. }
            | WeightFailure::WrongFormat { .. },
        ) => UNSOUND,
        WeightError::Failed(WeightFailure::NoSpace { .. }) => NO_SPACE,
        WeightError::Cancelled
        | WeightError::Failed(WeightFailure::Source { .. } | WeightFailure::Store { .. }) => FAILED,
    };
    let mut message = format!("{endpoint}: {error}");
    if let WeightError::LicenceNotAccepted { licences } = error {
        for licence in licences {
            message += &format!("\n  {}: {}", licence.name, licence.url);
        }
        message += "\nread it, and pass --accept-license if you accept it";
    }
    (code, message)
}

fn percent(done: u64, total: u64) -> u64 {
    match total {
        0 => 100,
        _ => (u128::from(done) * 100 / u128::from(total)) as u64,
    }
}

/// `bytes` as people read it, in powers of ten as disks are sold.
fn size(bytes: u64) -> String {
    let mut rest = bytes as f64;
    for unit in ["B", "kB", "MB"] {
        if rest < 999.5 {
            return match unit {
                "B" => format!("{bytes} B"),
                _ => format!("{rest:.0} {unit}"),
            };
        }
        rest /= 1000.0;
    }
    format!("{rest:.1} GB")
}

/// Prints to stdout. Unlike `println!` it doesn't panic if that is closed.
fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

fn complain(line: &str) {
    let _ = writeln!(std::io::stderr(), "studio-app: {line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(args: &[&str]) -> Result<Action, String> {
        let places = ["--models-dir", "/tmp/m", "--licenses-file", "/tmp/l"];
        let args = args.iter().chain(&places).map(OsString::from);
        parse(args).map(|(action, config, _)| {
            if action != Action::Help {
                assert_eq!(config.dir, PathBuf::from("/tmp/m"));
                assert_eq!(config.licences_file, PathBuf::from("/tmp/l"));
            }
            action
        })
    }

    fn endpoint(id: &str) -> EndpointId {
        EndpointId(id.to_owned())
    }

    #[test]
    fn each_command_takes_the_endpoints_it_needs() {
        assert_eq!(action(&["list"]), Ok(Action::List));
        assert_eq!(action(&["verify"]), Ok(Action::Verify(vec![])));
        let two = vec![endpoint("a/b"), endpoint("c/d")];
        assert_eq!(action(&["verify", "a/b", "c/d"]), Ok(Action::Verify(two)));
        assert_eq!(action(&["rm", "a/b"]), Ok(Action::Remove(endpoint("a/b"))));
        for (args, accept_licences) in [
            (&["pull", "a/b"][..], false),
            (&["pull", "--accept-license", "a/b"], true),
            (&["pull", "a/b", "--accept-license"], true),
        ] {
            let pull = Action::Pull {
                endpoint: endpoint("a/b"),
                accept_licences,
            };
            assert_eq!(action(args), Ok(pull));
        }
        for help in [&["--help"][..], &["pull", "-h"], &["-h", "nonsense"]] {
            assert_eq!(action(help), Ok(Action::Help));
        }
    }

    #[test]
    fn a_wrong_command_line_is_refused() {
        for args in [
            &[][..],
            &["list", "a/b"],
            &["pull"],
            &["pull", "a/b", "c/d"],
            &["rm"],
            &["rm", "a/b", "--accept-license"],
            &["remove", "a/b"],
            &["pull", "a/b", "--force"],
        ] {
            assert!(action(args).is_err(), "{args:?}");
        }
    }

    fn shown(terminal: bool, done: &[u64]) -> String {
        let mut out = Vec::new();
        let mut meter = Meter {
            terminal,
            out: &mut out,
            what: "downloading a/b".to_owned(),
            shown: None,
        };
        for done in done {
            let total = 2_000_000_000;
            meter.show(WeightProgress { done: *done, total });
        }
        meter.end();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_terminal_gets_one_line_that_changes() {
        assert_eq!(
            shown(true, &[999_000_000, 999_000_000, 1_000_000_000]),
            "\rdownloading a/b: 49 %, 999 MB of 2.0 GB\
             \rdownloading a/b: 50 %, 1.0 GB of 2.0 GB\n"
        );
        assert!(shown(true, &[999_000_000, 5]).ends_with(": 0 %, 5 B of 2.0 GB    \n"));
    }

    #[test]
    fn a_pipe_gets_a_line_for_every_tenth() {
        assert_eq!(
            shown(false, &[0, 1, 150_000_000, 210_000_000, 2_000_000_000]),
            "downloading a/b: 0 % of 2.0 GB\n\
             downloading a/b: 10 % of 2.0 GB\n\
             downloading a/b: 100 % of 2.0 GB\n"
        );
    }

    #[test]
    fn sizes_are_short() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (300_070, "300 kB"),
            (999_999, "1 MB"),
            (12_345_678_901, "12.3 GB"),
        ] {
            assert_eq!(size(bytes), text);
        }
    }
}
