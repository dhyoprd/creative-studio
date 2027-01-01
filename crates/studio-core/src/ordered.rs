//! The rules every list of named things in a project keeps, such as its Scenes
//! and its Cues.

use crate::error::Error;

/// Whatever has a name needs one that isn't blank: `kind` is "a Shot", say.
pub(crate) fn check_name(kind: &str, name: &str) -> Result<(), Error> {
    if name.trim().is_empty() {
        return Err(Error::InvalidArgument {
            reason: format!("{kind} needs a name that isn't blank"),
        });
    }
    Ok(())
}

/// Why something can't be named as asked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NameProblem<Id> {
    Blank,
    Taken { name: String, by: Id },
}

/// `name` as it is kept, which is the same words on one line, if the one that is
/// `id`, or a new one, can have it beside `others`.
pub(crate) fn unique_name<'a, Id: PartialEq>(
    mut others: impl Iterator<Item = (Id, &'a str)>,
    id: Option<Id>,
    name: &str,
) -> Result<String, NameProblem<Id>> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(NameProblem::Blank);
    }
    match others.find(|(other, taken)| id.as_ref() != Some(other) && *taken == name) {
        Some((by, _)) => Err(NameProblem::Taken { name, by }),
        None => Ok(name),
    }
}

/// Puts `item` at `index`, where it was before, or after the last.
pub(crate) fn put_back<T>(items: &mut Vec<T>, item: T, index: Option<usize>) {
    let index = index.unwrap_or(items.len()).min(items.len());
    items.insert(index, item);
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
