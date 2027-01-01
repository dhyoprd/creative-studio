//! What there is in the Set of a Shot, by what is selected of it: who holds it, and
//! who it is for when it is changed.

use studio_core::{
    Asset, Color, Environment, EnvironmentKind, Light, Millionths, Project, Scene, SetHolder,
    SetItems, SetPiece, Shot, ShotId,
};

use crate::selection::SetPart;

/// Something in the Set of a Shot, and who holds it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Held<'a> {
    pub(crate) holder: SetHolder,
    pub(crate) thing: Thing<'a>,
}

impl Held<'_> {
    /// Whether it can be changed while changes are for `scope`. What is a Shot's own
    /// is for no other.
    pub(crate) fn is_open(self, scope: SetHolder) -> bool {
        matches!(self.holder, SetHolder::Shot(_)) || self.holder == scope
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Thing<'a> {
    SetPiece(&'a SetPiece),
    Light(&'a Light),
    Environment(&'a Environment),
}

impl<'a> Thing<'a> {
    pub(crate) fn part(self) -> SetPart {
        match self {
            Thing::SetPiece(piece) => SetPart::Item(piece.id),
            Thing::Light(light) => SetPart::Item(light.id),
            Thing::Environment(_) => SetPart::Environment,
        }
    }

    pub(crate) fn name(self) -> &'a str {
        match self {
            Thing::SetPiece(piece) => &piece.name,
            Thing::Light(light) => &light.name,
            Thing::Environment(_) => "Environment",
        }
    }

    /// What it is, or how it looks if there is one of its kind only.
    pub(crate) fn about(self, project: &Project) -> String {
        match self {
            Thing::SetPiece(_) => "Set Piece".to_owned(),
            Thing::Light(light) => light.settings.kind.name().to_owned(),
            Thing::Environment(environment) => look(project, &environment.kind).to_owned(),
        }
    }
}

/// The Asset that `part` of the Set of `shot` shows, if it is a Set Piece.
pub(crate) fn asset_of(project: &Project, shot: ShotId, part: SetPart) -> Option<&Asset> {
    match find(project, shot, part)?.thing {
        Thing::SetPiece(piece) => project.asset(piece.asset).ok(),
        Thing::Light(_) | Thing::Environment(_) => None,
    }
}

/// What an environment that is no picture is called.
pub(crate) const ONE_COLOUR: &str = "One colour";

/// What an environment is made of.
pub(crate) fn look<'a>(project: &'a Project, kind: &EnvironmentKind) -> &'a str {
    match kind {
        EnvironmentKind::Color(_) => ONE_COLOUR,
        EnvironmentKind::Picture { asset, .. } => {
            (project.asset(*asset)).map_or("A picture", |asset| &asset.name)
        }
    }
}

/// The colour an environment has at first: a grey, which leaves room for lights.
pub(crate) fn first_colour() -> EnvironmentKind {
    let grey = Millionths::from_millionths(300_000).unwrap_or(Millionths::ONE);
    EnvironmentKind::Color(Color([grey; 3]))
}

/// What the Location of `scene` has, its environment last.
pub(crate) fn of_location(scene: &Scene) -> impl Iterator<Item = Thing<'_>> {
    let environment = scene.location.environment.iter().map(Thing::Environment);
    of_items(&scene.location.items).chain(environment)
}

/// What `shot` has of its own.
pub(crate) fn of_shot(shot: &Shot) -> impl Iterator<Item = Thing<'_>> {
    of_items(&shot.set.items)
}

fn of_items(items: &SetItems) -> impl Iterator<Item = Thing<'_>> {
    let pieces = items.set_pieces.iter().map(Thing::SetPiece);
    pieces.chain(items.lights.iter().map(Thing::Light))
}

/// `part` of the Set of `shot`, whether or not the Shot hides it.
pub(crate) fn find(project: &Project, shot: ShotId, part: SetPart) -> Option<Held<'_>> {
    let storyboard = &project.storyboard;
    let scene = storyboard.scene_of(shot);
    let shared = scene.into_iter().flat_map(|scene| {
        let holder = SetHolder::Scene(scene.id);
        of_location(scene).map(move |thing| Held { holder, thing })
    });
    let own = of_shot(storyboard.shot(shot)?).map(|thing| Held {
        holder: SetHolder::Shot(shot),
        thing,
    });
    shared.chain(own).find(|held| held.thing.part() == part)
}

/// Whether `shot` hides `part` of its Location.
pub(crate) fn is_hidden(shot: &Shot, part: SetPart) -> bool {
    match part {
        SetPart::Item(item) => shot.set.hidden.contains(&item),
        SetPart::Environment => shot.set.hides_environment,
    }
}

/// How many Shots share the Location of `scene`, in words.
pub(crate) fn shared_by(scene: &Scene) -> String {
    match scene.shots.len() {
        1 => "1 Shot".to_owned(),
        many => format!("{many} Shots"),
    }
}

/// `numbers` as a Set keeps them, as far as they go there.
pub(crate) fn kept<const N: usize>(numbers: [f64; N]) -> [Millionths; N] {
    let most = Millionths::MAX.value();
    let kept = |number: f64| Millionths::new(number.clamp(-most, most));
    numbers.map(|number| kept(number).unwrap_or(Millionths::ZERO))
}

/// `angle` to a thousandth of a degree, where half a turn is one to the left.
pub(crate) fn rounded(angle: f64) -> f64 {
    let angle = (angle * 1_000.0).round() / 1_000.0;
    if angle <= -180.0 { 180.0 } else { angle }
}

/// How far `direction` is turned to the left and up from -z, in degrees as
/// [`rounded`] has them.
pub(crate) fn aim(direction: [Millionths; 3]) -> [f64; 2] {
    let [x, y, z] = direction.map(Millionths::value);
    let turn = match x.hypot(z) > 1e-6 {
        true => (-x).atan2(-z).to_degrees(),
        false => 0.0,
    };
    [turn, y.atan2(x.hypot(z)).to_degrees()].map(rounded)
}

/// The direction that [`aim`] has those angles of.
pub(crate) fn direction([turn, tilt]: [f64; 2]) -> Option<[Millionths; 3]> {
    let (sin, cos) = turn.to_radians().sin_cos();
    let (high, flat) = tilt.to_radians().sin_cos();
    let [x, y, z] = [-sin * flat, high, -cos * flat].map(Millionths::new);
    Some([x?, y?, z?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_is_aimed_by_two_angles() {
        for (angles, towards) in [
            ([0.0, 0.0], [0.0, 0.0, -1.0]),
            ([90.0, 0.0], [-1.0, 0.0, 0.0]),
            ([0.0, -90.0], [0.0, -1.0, 0.0]),
            ([180.0, 45.0], [0.0, 0.5_f64.sqrt(), 0.5_f64.sqrt()]),
        ] {
            let found = direction(angles).unwrap();
            let is_near =
                |(found, wanted): (Millionths, f64)| (found.value() - wanted).abs() < 2e-6;
            assert!(found.into_iter().zip(towards).all(is_near), "{found:?}");
            let again = aim(found);
            let is_same = |(a, b): (f64, f64)| (a - b).abs() < 1e-3;
            assert!(again.into_iter().zip(angles).all(is_same), "{again:?}");
        }
    }
}
