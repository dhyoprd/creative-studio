//! The Inspector's account of a Shot's virtual camera: its numbers at the Set
//! Viewport's playhead on a Set source Node, and on a Node that a camera is
//! wired into, what the Endpoint makes of it.

use egui::{Role, Ui, WidgetInfo};
use studio_core::{
    Camera, CameraAngles, CameraKey, CameraPath, CompileWarning, DagNode, EditRate, Millionths,
    Rational, Sensor,
};

use crate::drafts::{Drafts, Entry};
use crate::legible::{self, aside};
use crate::set_viewport::Edit;
use crate::timecode;
use crate::words::sentence;

/// One number of a camera.
struct Field {
    name: &'static str,
    unit: &'static str,
    get: fn(&Camera) -> Option<f64>,
    /// `None` if the number is out of range, or missing where it may not be.
    set: fn(Camera, Option<f64>) -> Option<Camera>,
    note: Option<&'static str>,
}

const FIELDS: [Field; 9] = [
    Field {
        name: "Focal length",
        unit: "mm",
        get: |camera| Some(camera.focal_length.value()),
        set: |camera, to| {
            let focal_length = Millionths::new(to?)?;
            Some(Camera {
                focal_length,
                ..camera
            })
        },
        note: None,
    },
    Field {
        name: "Focus distance",
        unit: "m",
        get: |camera| Some(camera.focus_distance.value()),
        set: |camera, to| {
            let focus_distance = Millionths::new(to?)?;
            Some(Camera {
                focus_distance,
                ..camera
            })
        },
        note: Some(
            "Also the distance to the subject. Some Endpoints scale the camera's move by it, \
             as it is at the first key.",
        ),
    },
    Field {
        name: "F-stop",
        unit: "",
        get: |camera| camera.f_stop.map(Millionths::value),
        set: |camera, to| {
            let f_stop = match to {
                Some(to) => Some(Millionths::new(to)?),
                None => None,
            };
            Some(Camera { f_stop, ..camera })
        },
        note: Some("Without one, everything is sharp."),
    },
    Field {
        name: "Position X",
        unit: "m",
        get: |camera| Some(camera.position[0].value()),
        set: |camera, to| moved(camera, 0, to?),
        note: None,
    },
    Field {
        name: "Position Y",
        unit: "m",
        get: |camera| Some(camera.position[1].value()),
        set: |camera, to| moved(camera, 1, to?),
        note: Some("Y is how high it is."),
    },
    Field {
        name: "Position Z",
        unit: "m",
        get: |camera| Some(camera.position[2].value()),
        set: |camera, to| moved(camera, 2, to?),
        note: None,
    },
    Field {
        name: "Pan",
        unit: "°",
        get: |camera| Some(camera.angles().pan),
        set: |camera, to| {
            let pan = to?;
            Some(camera.turned_to(CameraAngles {
                pan,
                ..camera.angles()
            }))
        },
        note: None,
    },
    Field {
        name: "Tilt",
        unit: "°",
        get: |camera| Some(camera.angles().tilt),
        set: |camera, to| {
            let tilt = to?;
            Some(camera.turned_to(CameraAngles {
                tilt,
                ..camera.angles()
            }))
        },
        note: None,
    },
    Field {
        name: "Roll",
        unit: "°",
        get: |camera| Some(camera.angles().roll),
        set: |camera, to| {
            let roll = to?;
            Some(camera.turned_to(CameraAngles {
                roll,
                ..camera.angles()
            }))
        },
        note: Some("Positive to the right, up and clockwise."),
    },
];

fn moved(mut camera: Camera, axis: usize, to: f64) -> Option<Camera> {
    camera.position[axis] = Millionths::new(to)?;
    Some(camera)
}

/// Sensors by which cameras are commonly known, in millionths of a
/// millimetre.
const SENSORS: [(&str, i64, i64); 5] = [
    ("Full frame", 36_000_000, 24_000_000),
    ("Super 35", 24_890_000, 18_660_000),
    ("APS-C", 23_500_000, 15_600_000),
    ("Micro Four Thirds", 17_300_000, 13_000_000),
    ("Super 16", 12_520_000, 7_410_000),
];

/// What the box shows of a camera without an f-stop.
const NO_F_STOP: &str = "none";

/// `number` as briefly as it is exact to a thousandth.
fn written(number: f64) -> String {
    let rounded = (number * 1_000.0).round() / 1_000.0;
    // Not "-0".
    (rounded + 0.0).to_string()
}

/// The number written in `text`. `None` for none.
fn read(text: &str) -> Result<Option<f64>, String> {
    let text = text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case(NO_F_STOP) {
        return Ok(None);
    }
    let number = text.parse().ok().filter(|number: &f64| number.is_finite());
    let refused = || format!("“{text}” is not a number: write it like 2.8.");
    number.map(Some).ok_or_else(refused)
}

/// Shows the camera of `path` at `playhead` and lets the user change it there.
/// Returns the change, or why one was refused.
pub(super) fn numbers(
    ui: &mut Ui,
    drafts: &mut Drafts,
    path: &CameraPath,
    playhead: Rational,
    rate: EditRate,
) -> Option<Result<Edit, String>> {
    let camera = path.at(playhead);
    let is_key = path.keys().iter().any(|key| key.time == playhead);
    let at = timecode::format(playhead, rate);
    ui.label(format!("At {at}, the Set Viewport's time"));
    aside(
        ui,
        match is_key {
            true => "There is a key here. Edits change it.",
            false => "There is no key here yet. An edit adds one.",
        },
    );
    let mut change = None;
    for field in &FIELDS {
        let shown = (field.get)(&camera).map_or_else(|| NO_F_STOP.to_owned(), written);
        ui.horizontal(|ui| {
            ui.label(match field.unit {
                "" => field.name.to_owned(),
                unit => format!("{} ({unit})", field.name),
            });
            let id = ui.make_persistent_id(("camera", field.name));
            let label = format!("Camera {}", field.name.to_lowercase());
            if let Some(typed) = drafts.text_box(ui, id, &label, &shown, Entry::Value) {
                let to = put(path, playhead, camera, field, &typed);
                change = Some(to.map_err(|why| format!("{}: {why}", field.name)));
            }
        });
        if let Some(note) = field.note {
            aside(ui, note);
        }
    }
    if let Some(sensor) = sensor_menu(ui, path) {
        let path = path.with_sensor(sensor);
        let to = path.map(|path| Edit::Set(path.keys().to_vec()));
        change = Some(to.map_err(|why| sentence(&why.to_string())));
    }
    change
}

/// `path` with what was `typed` into `field` in its camera at `playhead`.
fn put(
    path: &CameraPath,
    playhead: Rational,
    camera: Camera,
    field: &Field,
    typed: &str,
) -> Result<Edit, String> {
    let camera = (field.set)(camera, read(typed)?)
        .ok_or_else(|| format!("“{}” can't be used here.", typed.trim()))?;
    let key = CameraKey {
        time: playhead,
        camera,
    };
    let path = path.with(key).map_err(|why| sentence(&why.to_string()))?;
    Ok(Edit::Set(path.keys().to_vec()))
}

/// The menu of sensors, one for the whole of `path`. Returns the one picked.
fn sensor_menu(ui: &mut Ui, path: &CameraPath) -> Option<Sensor> {
    let size = |sensor: Sensor| {
        let (width, height) = (sensor.width.value(), sensor.height.value());
        format!("{}×{} mm", written(width), written(height))
    };
    let known = SENSORS.iter().filter_map(|&(name, width, height)| {
        let side = Millionths::from_millionths;
        let (width, height) = (side(width)?, side(height)?);
        Some((name, Sensor { width, height }))
    });
    let known: Vec<_> = known.collect();
    let first = path.keys()[0].camera.sensor;
    let is_one = path.keys().iter().all(|key| key.camera.sensor == first);
    let shown = match known.iter().find(|(_, sensor)| *sensor == first) {
        _ if !is_one => "Not the same at every key".to_owned(),
        Some((name, sensor)) => format!("{name}, {}", size(*sensor)),
        None => size(first),
    };
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.label("Sensor");
        let menu = egui::ComboBox::from_id_salt("camera sensor")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for (name, sensor) in known {
                    let is_it = is_one && sensor == first;
                    let text = format!("{name}, {}", size(sensor));
                    if ui.selectable_label(is_it, text).clicked() && !is_it {
                        picked = Some(sensor);
                    }
                }
            });
        menu.response
            .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Camera sensor"));
    });
    aside(ui, "One for the whole path.");
    picked
}

/// The form in which the Endpoint chosen takes the camera wired into its Node,
/// and what it loses of it.
pub(super) fn taken(ui: &mut Ui, routed: &DagNode) {
    let Some(form) = &routed.camera else {
        aside(ui, "The camera stands still, which any Endpoint can do.");
        return;
    };
    ui.label(format!("The Endpoint takes {form}."));
    let mut is_whole = true;
    for warning in &routed.warnings {
        if let CompileWarning::CameraLoss { loss } = warning {
            ui.colored_label(legible::warning(ui.visuals()), format!("Lost: {loss}"));
            is_whole = false;
        }
    }
    if is_whole {
        aside(ui, "Nothing of it is lost.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_shown_to_a_thousandth_and_none_is_none() {
        assert_eq!(written(35.0), "35");
        assert_eq!(written(-0.000_4), "0");
        assert_eq!(written(24.891), "24.891");
        assert_eq!(read(" 2.8 "), Ok(Some(2.8)));
        assert_eq!(read(""), Ok(None));
        assert_eq!(read("None"), Ok(None));
        for text in ["wide", "inf", "NaN", "1,5"] {
            assert!(read(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_field_changes_its_own_number_only() {
        let camera = Camera::default();
        for field in &FIELDS {
            let changed = (field.set)(camera, Some(7.0)).unwrap();
            for other in &FIELDS {
                let to = match other.name == field.name {
                    true => Some(7.0),
                    false => (other.get)(&camera),
                };
                let is = (other.get)(&changed);
                let off = is.unwrap_or(-1.0) - to.unwrap_or(-1.0);
                assert!(off.abs() < 1e-3, "{} by {}", other.name, field.name);
            }
        }
    }
}
