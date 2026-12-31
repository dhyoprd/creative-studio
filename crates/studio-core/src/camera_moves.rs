//! Camera Moves in both directions: written into a Camera Path as keys, and
//! read back from one. A Move is never stored (ADR-0010).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::camera::{
    Camera, CameraKey, CameraPath, CameraProblem, MOST_KEYS, Millionths, followed, length, rounded,
    seconds, turned, undone,
};
use crate::time::Rational;

/// Which way a camera moves. All are the camera's own directions, as seen by
/// whoever stands behind it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MoveDirection {
    /// It turns to its left where it stands.
    PanLeft,
    PanRight,
    /// It turns to look further up.
    TiltUp,
    TiltDown,
    /// It turns about where it looks. The picture seems to turn the other way.
    RollClockwise,
    RollCounterclockwise,
    /// It goes where it looks.
    DollyIn,
    DollyOut,
    /// It goes to its left without turning.
    TruckLeft,
    TruckRight,
    /// It rises without turning.
    PedestalUp,
    PedestalDown,
    /// Its focal length grows. It stays where it is.
    ZoomIn,
    ZoomOut,
}

/// What a Move changes of the camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    /// It turns by degrees about the axis.
    Rotation,
    /// It goes by metres along the axis.
    Position,
    /// Its focal length is multiplied.
    Lens,
}

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

impl MoveDirection {
    /// Every direction, each beside its opposite.
    pub const ALL: [MoveDirection; 14] = [
        MoveDirection::PanLeft,
        MoveDirection::PanRight,
        MoveDirection::TiltUp,
        MoveDirection::TiltDown,
        MoveDirection::RollClockwise,
        MoveDirection::RollCounterclockwise,
        MoveDirection::DollyIn,
        MoveDirection::DollyOut,
        MoveDirection::TruckLeft,
        MoveDirection::TruckRight,
        MoveDirection::PedestalUp,
        MoveDirection::PedestalDown,
        MoveDirection::ZoomIn,
        MoveDirection::ZoomOut,
    ];

    /// What it changes, and by which axis of the camera: a turn is by the
    /// right hand about it. The camera's right is X, its up is Y, and it
    /// looks down −Z.
    fn change(self) -> (Channel, [f64; 3]) {
        use Channel::{Lens, Position, Rotation};
        let against = |axis: [f64; 3]| axis.map(|x| -x);
        match self {
            MoveDirection::PanLeft => (Rotation, Y),
            MoveDirection::PanRight => (Rotation, against(Y)),
            MoveDirection::TiltUp => (Rotation, X),
            MoveDirection::TiltDown => (Rotation, against(X)),
            MoveDirection::RollClockwise => (Rotation, against(Z)),
            MoveDirection::RollCounterclockwise => (Rotation, Z),
            MoveDirection::DollyIn => (Position, against(Z)),
            MoveDirection::DollyOut => (Position, Z),
            MoveDirection::TruckLeft => (Position, against(X)),
            MoveDirection::TruckRight => (Position, X),
            MoveDirection::PedestalUp => (Position, Y),
            MoveDirection::PedestalDown => (Position, against(Y)),
            MoveDirection::ZoomIn => (Lens, X),
            MoveDirection::ZoomOut => (Lens, against(X)),
        }
    }

    /// The direction that changes `channel` by `axis` of the camera, or
    /// against it if `amount` is negative.
    fn of(channel: Channel, axis: [f64; 3], amount: f64) -> MoveDirection {
        let axis = axis.map(|x| if amount < 0.0 { -x } else { x });
        let mut all = MoveDirection::ALL.into_iter();
        all.find(|direction| direction.change() == (channel, axis))
            .expect("there is a direction either way along every axis")
    }
}

/// A named camera movement over a span of a Shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct CameraMove {
    pub direction: MoveDirection,
    /// How far, always positive: a pan, tilt or roll in degrees, a dolly,
    /// truck or pedestal in metres. A zoom's is how many times longer or
    /// shorter the focal length gets, which is more than 1.
    pub amount: Millionths,
    /// When it starts and ends, in seconds from the start of the Shot.
    pub start: Rational,
    pub end: Rational,
}

/// The largest turn between two keys, in degrees. Beyond twice that, the
/// shorter way from one to the other is the wrong one.
const LARGEST_TURN: f64 = 90.0;

impl CameraMove {
    /// Refuses a Move that no camera can make.
    fn check(&self) -> Result<(), CameraProblem> {
        let CameraMove {
            direction,
            amount,
            start,
            end,
        } = *self;
        if start < Rational::ZERO {
            return Err(CameraProblem::BeforeStart { time: start });
        }
        if end <= start {
            return Err(CameraProblem::EmptySpan { start, end });
        }
        let least = match direction.change().0 {
            Channel::Lens => Millionths::ONE,
            Channel::Rotation | Channel::Position => Millionths::ZERO,
        };
        if amount <= least {
            return Err(CameraProblem::AmountTooSmall { direction, amount });
        }
        Ok(())
    }

    /// How much of its change is made at `time`, from 0 to 1.
    fn share(&self, time: Rational) -> f64 {
        let (start, end) = (seconds(self.start), seconds(self.end));
        ((seconds(time) - start) / (end - start)).clamp(0.0, 1.0)
    }

    /// How far it turns the camera between two times, in degrees.
    fn turn_between(&self, from: Rational, to: Rational) -> f64 {
        match self.direction.change().0 {
            Channel::Rotation => self.amount.value() * (self.share(to) - self.share(from)),
            Channel::Position | Channel::Lens => 0.0,
        }
    }

    /// Adds its change to each of `keys`, one of which is where it starts.
    fn add_to(&self, keys: &mut [CameraKey]) -> Result<(), CameraProblem> {
        let (channel, own_axis) = self.direction.change();
        let amount = self.amount.value();
        let started = keys.iter().find(|key| key.time == self.start);
        let axis = started.map_or(own_axis, |key| turned(own_axis, key.camera.unit_rotation()));
        for CameraKey { time, camera } in keys {
            let share = self.share(*time);
            if share == 0.0 {
                continue;
            }
            let out_of_range = CameraProblem::OutOfRange { time: *time };
            match channel {
                Channel::Rotation => {
                    let turn = about(axis, (amount * share).to_radians());
                    camera.rotation = rounded(followed(camera.unit_rotation(), turn));
                }
                Channel::Position => {
                    let moved: [f64; 3] = std::array::from_fn(|i| {
                        camera.position[i].value() + axis[i] * amount * share
                    });
                    let [Some(x), Some(y), Some(z)] = moved.map(Millionths::new) else {
                        return Err(out_of_range);
                    };
                    camera.position = [x, y, z];
                }
                Channel::Lens => {
                    let times = amount.powf(share * own_axis[0]);
                    camera.focal_length = Millionths::new(camera.focal_length.value() * times)
                        .filter(|length| *length > Millionths::ZERO)
                        .ok_or(out_of_range)?;
                }
            }
        }
        Ok(())
    }
}

impl CameraPath {
    /// The path with `moves` added to it, in order. Each leaves the keys
    /// before its span as they are. Over its span its change grows evenly
    /// from key to key, and all of it stays afterwards, so the later keys are
    /// carried along. Its direction is the camera's own where its span
    /// starts, as the Moves before it in the list left it.
    pub fn with_moves(&self, moves: &[CameraMove]) -> Result<CameraPath, CameraProblem> {
        moves.iter().try_for_each(CameraMove::check)?;
        // Every key there will be, before any Move is added: so the Moves add
        // up in whatever order they are, and none bends another's.
        let key = |time| CameraKey {
            time,
            camera: self.at(time),
        };
        let mut keys: Vec<CameraKey> = self.times_with(moves)?.into_iter().map(key).collect();
        for change in moves {
            change.add_to(&mut keys)?;
        }
        CameraPath::new(keys)
    }

    /// The times of the path's keys, and of those that `moves` add: where each
    /// starts and ends, and between them as many as it takes for no two next
    /// to each other to be more than [`LARGEST_TURN`] apart.
    fn times_with(&self, moves: &[CameraMove]) -> Result<Vec<Rational>, CameraProblem> {
        let mut times: Vec<Rational> = self.keys().iter().map(|key| key.time).collect();
        times.extend(moves.iter().flat_map(|change| [change.start, change.end]));
        times.sort();
        times.dedup();
        let mut splits = Vec::new();
        for two in times.windows(2) {
            let (from, to) = (two[0], two[1]);
            let turn: f64 = moves.iter().map(|m| m.turn_between(from, to)).sum();
            if turn == 0.0 {
                continue;
            }
            let (a, b) = (self.at(from), self.at(to));
            let anyway = angle(a.unit_rotation(), b.unit_rotation());
            // A turn of exactly the largest needs no key more.
            let parts = ((turn + anyway) / LARGEST_TURN - 1e-6).ceil() as usize;
            if splits.len() + parts > MOST_KEYS {
                let most = MOST_KEYS as u32;
                return Err(CameraProblem::TooManyKeys { most });
            }
            splits.extend((1..parts).map(|part| between(from, to, part, parts)));
        }
        times.extend(splits);
        times.sort();
        times.dedup();
        Ok(times)
    }

    /// The path as Camera Moves in order of their start, and what they leave
    /// out. Added to a camera that stands where the path starts, they make
    /// the path again but for that.
    pub fn as_moves(&self) -> CameraReading {
        let moves = self.moves();
        let unexpressed = self.unexpressed(&moves);
        CameraReading { moves, unexpressed }
    }

    /// The moves of [`CameraPath::as_moves`] alone, which is far less work for
    /// a path of many keys.
    pub(crate) fn moves(&self) -> Vec<CameraMove> {
        let mut reader = Reader::new(&self.keys()[0]);
        for two in self.keys().windows(2) {
            reader.read(&two[0], &two[1]);
        }
        reader.moves()
    }

    /// What of the path is lost if `moves` are all that is known of it.
    fn unexpressed(&self, moves: &[CameraMove]) -> Vec<Unexpressed> {
        let first = self.keys()[0];
        let differs = |of: fn(&Camera) -> Option<Millionths>| {
            self.keys()
                .iter()
                .any(|key| of(&key.camera) != of(&first.camera))
        };
        let is_other_sensor = |key: &CameraKey| key.camera.sensor != first.camera.sensor;
        let still = CameraPath::new(vec![first]);
        let again = still.and_then(|path| path.with_moves(moves));
        // At every key, and halfway to the next.
        let halfway = |two: &[CameraKey]| between(two[0].time, two[1].time, 1, 2);
        let mut times: Vec<Rational> = self.keys().iter().map(|key| key.time).collect();
        times.extend(self.keys().windows(2).map(halfway));
        let is_same = |time| match &again {
            Ok(again) => looks_alike(&self.at(time), &again.at(time)),
            Err(_) => false,
        };
        let motion = !times.into_iter().all(is_same);
        let found = [
            (motion, Unexpressed::Motion),
            (
                differs(|camera| Some(camera.focus_distance)),
                Unexpressed::FocusDistance,
            ),
            (differs(|camera| camera.f_stop), Unexpressed::FStop),
            (self.keys().iter().any(is_other_sensor), Unexpressed::Sensor),
        ];
        let left_out = found.into_iter().filter(|(is_left_out, _)| *is_left_out);
        left_out.map(|(_, what)| what).collect()
    }
}

/// A Camera Path as Camera Moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CameraReading {
    /// In order of their start. There is none if the camera only rests.
    pub moves: Vec<CameraMove>,
    /// What the Moves leave out of the path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unexpressed: Vec<Unexpressed>,
}

/// What Camera Moves can't say of a Camera Path.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Unexpressed {
    /// How it goes from key to key: the Moves lead to the same places, by a
    /// way that differs visibly.
    Motion,
    /// That the focus distance changes.
    FocusDistance,
    /// That the f-stop changes.
    FStop,
    /// That the sensor changes.
    Sensor,
}

/// A change that goes on over one or more segments of a path at one speed.
#[derive(Debug, Clone, Copy)]
struct Strand {
    channel: Channel,
    /// The camera's own axis it is along where it starts, and the same axis
    /// in the world.
    own_axis: [f64; 3],
    axis: [f64; 3],
    /// In degrees, metres or the logarithm of the focal lengths' ratio. It is
    /// against the axis if it is negative.
    amount: f64,
    start: Rational,
    end: Rational,
}

impl Strand {
    /// Its amount if it went on until `time`.
    fn until(&self, time: Rational) -> f64 {
        self.amount * self.stretch(time)
    }

    /// How many times longer it is if it goes on until `time`.
    fn stretch(&self, time: Rational) -> f64 {
        let start = seconds(self.start);
        (seconds(time) - start) / (seconds(self.end) - start)
    }
}

/// Reads a path from its start, segment by segment.
struct Reader {
    rotation: Reading,
    position: Reading,
    lens: Reading,
}

/// What is read so far of one channel.
struct Reading {
    channel: Channel,
    /// Every strand, in the order they start, which is that they are to be
    /// applied in.
    strands: Vec<Strand>,
    /// How many of the first of them are over, and so stay as they are.
    settled: usize,
    /// Where those bring the camera the path starts at.
    reached: Reached,
}

/// Where strands bring a camera, in the channel they are of.
#[derive(Debug, Clone, Copy)]
struct Reached {
    rotation: [f64; 4],
    position: [f64; 3],
    /// The logarithm of the focal length.
    lens: f64,
}

impl Reached {
    fn after(mut self, strand: &Strand) -> Reached {
        match strand.channel {
            Channel::Rotation => {
                let turn = about(strand.axis, strand.amount.to_radians());
                self.rotation = followed(self.rotation, turn);
            }
            Channel::Position => {
                for (at, axis) in self.position.iter_mut().zip(strand.axis) {
                    *at += axis * strand.amount;
                }
            }
            Channel::Lens => self.lens += strand.amount,
        }
        self
    }
}

/// How far apart two numbers may be only because each was rounded to
/// millionths, and a bit: in degrees, metres or a logarithm.
fn rounding(channel: Channel) -> f64 {
    match channel {
        Channel::Rotation => 5e-4,
        Channel::Position => 5e-6,
        Channel::Lens => 1e-6,
    }
}

impl Reader {
    fn new(first: &CameraKey) -> Reader {
        let of = |channel| Reading {
            channel,
            strands: Vec::new(),
            settled: 0,
            reached: Reached {
                rotation: first.camera.unit_rotation(),
                position: first.camera.position.map(Millionths::value),
                lens: first.camera.focal_length.value().ln(),
            },
        };
        Reader {
            rotation: of(Channel::Rotation),
            position: of(Channel::Position),
            lens: of(Channel::Lens),
        }
    }

    /// Reads the segment between two neighbouring keys.
    fn read(&mut self, from: &CameraKey, to: &CameraKey) {
        for reading in [&mut self.rotation, &mut self.position, &mut self.lens] {
            reading.read(from, to);
        }
    }

    fn moves(self) -> Vec<CameraMove> {
        let mut strands = self.rotation.strands;
        strands.extend(self.position.strands);
        strands.extend(self.lens.strands);
        // Those that start together stay in that order.
        strands.sort_by_key(|strand| strand.start);
        let moves = strands.into_iter().filter_map(|strand| {
            // To what the keys are exact to, so that a Move reads as it was
            // written and not as what rounding made of it.
            let to_nearest = |value: f64, parts: f64| (value * parts).round() / parts;
            let amount = match strand.channel {
                Channel::Rotation => to_nearest(strand.amount.abs(), 1e3),
                Channel::Position => to_nearest(strand.amount.abs(), 1e5),
                Channel::Lens => to_nearest(strand.amount.abs().exp(), 1e5),
            };
            let direction = MoveDirection::of(strand.channel, strand.own_axis, strand.amount);
            Some(CameraMove {
                direction,
                amount: Millionths::new(amount).filter(|amount| *amount > Millionths::ZERO)?,
                start: strand.start,
                end: strand.end,
            })
        });
        moves.collect()
    }
}

impl Reading {
    /// Reads the segment between two neighbouring keys. As few Moves as
    /// possible start there: those that ended at `from` go on if that explains
    /// it.
    fn read(&mut self, from: &CameraKey, to: &CameraKey) {
        while let Some(first) = self.strands.get(self.settled)
            && first.end < from.time
        {
            self.reached = self.reached.after(first);
            self.settled += 1;
        }
        let live = self.strands.split_off(self.settled);
        let ending: Vec<usize> = (0..live.len())
            .filter(|i| live[*i].end == from.time)
            .collect();
        let mut best: Option<Vec<Strand>> = None;
        // Every choice of them, those of fewer first.
        let mut choices: Vec<u32> = (0..1 << ending.len()).collect();
        choices.sort_by_key(|choice| choice.count_ones());
        for choice in choices {
            let chosen = |place: usize| choice >> place & 1 == 1;
            let going: Vec<usize> = ending
                .iter()
                .enumerate()
                .filter(|(place, _)| chosen(*place))
                .map(|(_, i)| *i)
                .collect();
            let strands = self.explained(live.clone(), &going, from, to);
            if best.as_ref().is_none_or(|best| strands.len() < best.len()) {
                best = Some(strands);
            }
        }
        let best = best.expect("choosing none is always a choice");
        self.strands.extend(best);
    }

    /// `strands` if those of `going` go on until `to`, with the new ones that
    /// it takes besides.
    fn explained(
        &self,
        mut strands: Vec<Strand>,
        going: &[usize],
        from: &CameraKey,
        to: &CameraKey,
    ) -> Vec<Strand> {
        // What was measured over a short span is less exact over a long one.
        let mut slack = 1.0;
        for i in going {
            let strand = &mut strands[*i];
            slack += strand.stretch(to.time);
            strand.amount = strand.until(to.time);
            strand.end = to.time;
        }
        let left = self.left(&strands, &from.camera, &to.camera);
        let tolerance = rounding(self.channel) * slack;
        for (own_axis, amount) in left.into_iter().filter(|(_, x)| x.abs() > tolerance) {
            strands.push(Strand {
                channel: self.channel,
                own_axis,
                axis: turned(own_axis, from.camera.unit_rotation()),
                amount,
                start: from.time,
                end: to.time,
            });
        }
        strands
    }

    /// What the settled strands and then `strands` don't explain of the way to
    /// the camera `to`, by the own axes of the camera `from`.
    fn left(&self, strands: &[Strand], from: &Camera, to: &Camera) -> Vec<([f64; 3], f64)> {
        let reached = strands.iter().fold(self.reached, Reached::after);
        let own = from.unit_rotation();
        match self.channel {
            Channel::Lens => vec![(X, to.focal_length.value().ln() - reached.lens)],
            Channel::Position => {
                let left: [f64; 3] =
                    std::array::from_fn(|i| to.position[i].value() - reached.position[i]);
                let [x, y, z] = turned(left, undone(own));
                vec![(Z, z), (X, x), (Y, y)]
            }
            Channel::Rotation => {
                let left = followed(undone(reached.rotation), to.unit_rotation());
                // By the camera's own axes, not the world's.
                turns(followed(followed(own, left), undone(own)))
            }
        }
    }
}

/// The turn `rotation`, of less than a full circle, as a pan, then a tilt,
/// then a roll, in degrees by the right hand about the camera's axes.
fn turns(rotation: [f64; 4]) -> Vec<([f64; 3], f64)> {
    let [x, y, z, w] = if rotation[3] < 0.0 {
        rotation.map(|x| -x)
    } else {
        rotation
    };
    let half = length([x, y, z]);
    // One about a single axis is only that, however far it goes.
    let single = [Y, X, Z].into_iter().find_map(|axis| {
        let along = x * axis[0] + y * axis[1] + z * axis[2];
        let is_all = (half - along.abs()) * 2.0 < rounding(Channel::Rotation).to_radians();
        is_all.then(|| (axis, 2.0 * along.atan2(w).to_degrees()))
    });
    if let Some(single) = single {
        return vec![single];
    }
    // The rotation is Rz(roll) Rx(tilt) Ry(pan).
    let sine = (2.0 * (y * z + x * w)).clamp(-1.0, 1.0);
    let tilt = sine.asin();
    let (pan, roll) = if sine.abs() > 1.0 - 1e-12 {
        // Straight up or down, a pan and a roll are the same.
        (2.0 * y.atan2(w), 0.0)
    } else {
        (
            (2.0 * (y * w - x * z)).atan2(1.0 - 2.0 * (x * x + y * y)),
            (2.0 * (z * w - x * y)).atan2(1.0 - 2.0 * (x * x + z * z)),
        )
    };
    vec![
        (Y, pan.to_degrees()),
        (X, tilt.to_degrees()),
        (Z, roll.to_degrees()),
    ]
}

/// Whether nobody would tell a picture by the one from one by the other: they
/// are within a centimetre, a twentieth of a degree and a thousandth of the
/// focal length.
fn looks_alike(a: &Camera, b: &Camera) -> bool {
    let away: [f64; 3] = std::array::from_fn(|i| a.position[i].value() - b.position[i].value());
    let lens = a.focal_length.value() / b.focal_length.value();
    length(away) < 0.01
        && angle(a.unit_rotation(), b.unit_rotation()) < 0.05
        && (lens - 1.0).abs() < 1e-3
}

/// The turn by `radians` about `axis`, by the right hand.
fn about(axis: [f64; 3], radians: f64) -> [f64; 4] {
    let (sine, cosine) = (radians / 2.0).sin_cos();
    let [x, y, z] = axis.map(|x| x * sine / length(axis));
    [x, y, z, cosine]
}

/// How far the rotations `a` and `b` are apart, in degrees.
fn angle(a: [f64; 4], b: [f64; 4]) -> f64 {
    let [x, y, z, w] = followed(undone(a), b);
    (2.0 * length([x, y, z]).atan2(w.abs())).to_degrees()
}

/// `part` of `parts` of the way from `from` to `to`, or if no fraction can
/// say that, within a microsecond of it.
fn between(from: Rational, to: Rational, part: usize, parts: usize) -> Rational {
    let exact = || {
        let (part, parts) = (i64::try_from(part).ok()?, u32::try_from(parts).ok()?);
        let share = Rational::new(part, parts).ok()?;
        from.checked_add(to.checked_sub(from)?.checked_mul(share)?)
    };
    exact().unwrap_or_else(|| {
        let share = part as f64 / parts as f64;
        let time = seconds(from) + (seconds(to) - seconds(from)) * share;
        Rational::new((time * 1e6).round() as i64, 1_000_000).unwrap_or(from)
    })
}
