//! The Models that stay loaded on a device, so that the next Job needn't load
//! them again, within the memory it has.
//!
//! A Model is loaded in parts, such as its text encoder, and each stays or
//! goes by itself. A part is known by the files it came from, so two builds
//! that share one share it here too.

use std::any::Any;
use std::sync::{Arc, Mutex, MutexGuard};

use studio_core::WeightHash;

/// Which part of which weights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PartKey {
    pub part: &'static str,
    pub files: Vec<WeightHash>,
}

/// The loaded parts on one device.
pub(super) struct Residents {
    /// The bytes that all of them and the work on them may take. `None` on a
    /// device where nothing stays: a CPU has memory for much else to do.
    budget: Option<u64>,
    /// The least recently used is the first.
    held: Mutex<Vec<Resident>>,
}

struct Resident {
    key: PartKey,
    bytes: u64,
    part: Arc<dyn Any + Send + Sync>,
}

/// What a Job works with doesn't fit, even with nothing else loaded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "the Model needs {:.1} GiB of the device's memory at once, and it has {:.1} GiB",
    gib(*needs),
    gib(*budget)
)]
pub(super) struct TooLarge {
    pub needs: u64,
    pub budget: u64,
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

impl Residents {
    pub fn new(budget: Option<u64>) -> Residents {
        Residents {
            budget,
            held: Mutex::default(),
        }
    }

    /// The part `key` of `bytes`, loaded with `load` unless it is there.
    /// `working` more bytes are then free to compute with. For both, others
    /// that nobody uses go, the least recently used first, and `freed` is
    /// called once they have, before anything is loaded.
    ///
    /// Only the Job that has its turn on the device may call this.
    pub fn get<T, E>(
        &self,
        key: &PartKey,
        bytes: u64,
        working: u64,
        freed: impl FnOnce() -> Result<(), E>,
        load: impl FnOnce() -> Result<T, E>,
    ) -> Result<Arc<T>, E>
    where
        T: Send + Sync + 'static,
        E: From<TooLarge>,
    {
        let Some(budget) = self.budget else {
            return load().map(Arc::new);
        };
        // Out of the list while others go, so that it isn't one of them.
        let there = self.take(key);
        let room = self.make_room(budget, bytes + working);
        let part = match (there, room) {
            (Some(part), Ok(went)) => {
                if went {
                    freed()?;
                }
                part
            }
            (None, Ok(went)) => {
                if went {
                    freed()?;
                }
                Arc::new(load()?)
            }
            (_, Err(too_large)) => return Err(too_large.into()),
        };
        self.held().push(Resident {
            key: key.clone(),
            bytes,
            part: part.clone(),
        });
        Ok(part)
    }

    fn take<T: Send + Sync + 'static>(&self, key: &PartKey) -> Option<Arc<T>> {
        let mut held = self.held();
        let at = held.iter().position(|resident| resident.key == *key)?;
        held.remove(at).part.downcast().ok()
    }

    /// Lets go of parts until `bytes` more fit, and says whether any went.
    fn make_room(&self, budget: u64, bytes: u64) -> Result<bool, TooLarge> {
        let mut held = self.held();
        let is_used = |resident: &Resident| Arc::strong_count(&resident.part) > 1;
        let sum = |held: &[Resident]| held.iter().map(|resident| resident.bytes).sum::<u64>();
        let used = held.iter().filter(|r| is_used(r)).map(|r| r.bytes);
        let needs = used.sum::<u64>() + bytes;
        if needs > budget {
            return Err(TooLarge { needs, budget });
        }
        let mut went = false;
        while sum(&held) + bytes > budget {
            let idle = held.iter().position(|resident| !is_used(resident));
            // There is one, or what is used would be too much by itself.
            held.remove(idle.expect("an idle part"));
            went = true;
        }
        Ok(went)
    }

    /// Lets go of everything nobody uses, such as after the device ran out of
    /// memory all the same.
    pub fn clear(&self) {
        self.held()
            .retain(|resident| Arc::strong_count(&resident.part) > 1);
    }

    fn held(&self) -> MutexGuard<'_, Vec<Resident>> {
        // Every change is whole before anything can panic.
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn key(part: &'static str) -> PartKey {
        PartKey {
            part,
            files: vec![WeightHash::new([1; 32])],
        }
    }

    /// A device with room for 10, and what happened on it.
    struct Bench {
        residents: Residents,
        log: RefCell<Vec<String>>,
    }

    impl Bench {
        fn new(budget: Option<u64>) -> Bench {
            Bench {
                residents: Residents::new(budget),
                log: RefCell::default(),
            }
        }

        fn get(
            &self,
            part: &'static str,
            bytes: u64,
            working: u64,
        ) -> Result<Arc<String>, TooLarge> {
            let say = |what: String| self.log.borrow_mut().push(what);
            self.residents.get(
                &key(part),
                bytes,
                working,
                || {
                    say("freed".to_owned());
                    Ok(())
                },
                || {
                    say(format!("load {part}"));
                    Ok(part.to_owned())
                },
            )
        }

        fn held(&self) -> Vec<&'static str> {
            self.residents.held().iter().map(|r| r.key.part).collect()
        }

        fn log(&self) -> Vec<String> {
            self.log.take()
        }
    }

    #[test]
    fn a_part_is_loaded_once_and_the_least_recently_used_goes_first() {
        let bench = Bench::new(Some(10));
        for (part, bytes) in [("a", 3), ("b", 3), ("c", 3), ("a", 3)] {
            bench.get(part, bytes, 0).unwrap();
        }
        assert_eq!(bench.log(), ["load a", "load b", "load c"]);
        assert_eq!(bench.held(), ["b", "c", "a"]);

        bench.get("d", 3, 0).unwrap();

        assert_eq!(bench.log(), ["freed", "load d"], "in that order");
        assert_eq!(bench.held(), ["c", "a", "d"]);
    }

    #[test]
    fn what_a_job_computes_with_needs_room_too_even_beside_what_is_there() {
        let bench = Bench::new(Some(10));
        bench.get("a", 3, 0).unwrap();
        bench.get("b", 3, 4).unwrap();
        assert_eq!(bench.held(), ["a", "b"]);
        bench.log();

        bench.get("b", 3, 5).unwrap();

        assert_eq!(bench.log(), ["freed"], "b itself stayed");
        assert_eq!(bench.held(), ["b"]);
    }

    #[test]
    fn a_part_in_use_never_goes_and_what_can_not_fit_beside_it_is_refused() {
        let bench = Bench::new(Some(10));
        let a = bench.get("a", 6, 0).unwrap();
        bench.get("b", 3, 0).unwrap();

        let refused = bench.get("c", 5, 0);

        let (needs, budget) = (11, 10);
        assert_eq!(refused, Err(TooLarge { needs, budget }));
        assert_eq!(bench.held(), ["a", "b"], "nothing went for nothing");
        bench.get("c", 4, 0).unwrap();
        assert_eq!(bench.held(), ["a", "c"], "b was used later, but a still is");

        drop(a);
        bench.get("d", 10, 0).unwrap();
        assert_eq!(bench.held(), ["d"]);
        bench.residents.clear();
        assert_eq!(bench.held(), [""; 0]);
    }

    #[test]
    fn a_part_that_could_not_be_loaded_is_not_there() {
        let residents = Residents::new(Some(10));
        let failed = residents.get::<(), _>(
            &key("a"),
            3,
            0,
            || Ok(()),
            || {
                Err(TooLarge {
                    needs: 1,
                    budget: 0,
                })
            },
        );
        assert!(failed.is_err());
        assert!(residents.held().is_empty());
    }

    #[test]
    fn nothing_stays_on_a_cpu_and_nothing_is_too_large_for_it() {
        let bench = Bench::new(None);
        bench.get("a", u64::MAX / 2, 1).unwrap();
        bench.get("a", 1, 1).unwrap();
        assert_eq!(bench.log(), ["load a", "load a"]);
        assert_eq!(bench.held(), [""; 0]);
    }

    #[test]
    fn too_large_is_said_in_numbers() {
        let said = TooLarge {
            needs: 25 << 29,
            budget: 8 << 30,
        };
        assert_eq!(
            said.to_string(),
            "the Model needs 12.5 GiB of the device's memory at once, and it has 8.0 GiB"
        );
    }
}
