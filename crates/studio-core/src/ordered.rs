//! The rules every list of named things in a project keeps, such as its Scenes
//! and its Cues.

use crate::error::Error;

/// A Scene, Shot or Cue needs a name that isn't blank.
pub(crate) fn check_name(kind: &str, name: &str) -> Result<(), Error> {
    if name.trim().is_empty() {
        return Err(Error::InvalidArgument {
            reason: format!("a {kind} needs a name that isn't blank"),
        });
    }
    Ok(())
}

/// The position to insert at among `len` items: `index`, or the end.
pub(crate) fn insertion(index: Option<usize>, len: usize, kind: &str) -> Result<usize, Error> {
    match index {
        None => Ok(len),
        Some(index) if index <= len => Ok(index),
        Some(index) => Err(out_of_range(kind, index, len)),
    }
}

/// Moves the item at `from` to `index` among the others.
pub(crate) fn reorder<T>(
    items: &mut Vec<T>,
    from: usize,
    index: usize,
    kind: &str,
) -> Result<(), Error> {
    if index >= items.len() {
        return Err(out_of_range(kind, index, items.len() - 1));
    }
    let moved = items.remove(from);
    items.insert(index, moved);
    Ok(())
}

/// The error for a position past `last`.
fn out_of_range(kind: &str, index: usize, last: usize) -> Error {
    Error::InvalidArgument {
        reason: format!("{kind} position {index} is out of range: the last position is {last}"),
    }
}
