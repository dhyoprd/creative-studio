//! The params that say what to do with one input of a Node, shown together for
//! each input that something is connected to.

use super::*;

impl InspectorPanel {
    pub(super) fn inputs(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        graph: &NodeGraph,
        (node, declared): (&Node, &NodeTypeDescriptor),
        shown: Shown<'_>,
        out: &mut Outcome,
    ) {
        let with_params = |port: &&PortDecl| !port.params.is_empty();
        let mut inputs = declared.inputs.iter().filter(with_params).peekable();
        if inputs.peek().is_none() {
            return;
        }
        let mut before = None;
        for port in inputs.filter(|port| is_fed(graph, node.id, &port.name)) {
            ui.separator();
            ui.strong(&port.name);
            for name in &port.params {
                let Some(default) = declared.params.get(name) else {
                    continue;
                };
                let range = declared.ranges.get(name);
                self.param(ui, project, node, (name, default, range), shown, out);
                if let ParamValue::Place(place) = node.params.get(name).unwrap_or(default) {
                    follows(ui, *place, before);
                }
            }
            before = Some(port.name.as_str());
        }
        if before.is_none() {
            aside(ui, "Connect an input to set what is done with it");
        }
    }
}

/// Says what a sound placed after the one `before` it follows.
fn follows(ui: &mut Ui, place: Place, before: Option<&str>) {
    if let Place::After(_) = place {
        aside(
            ui,
            match before {
                Some(before) => format!("Follows {before}"),
                None => "Follows nothing, so it counts from the start".to_owned(),
            },
        );
    }
}

/// The place that is the `typed` seconds from what `current` counts from, or
/// why there is none.
pub(super) fn placed(
    current: Place,
    typed: &str,
    range: Option<&ParamRange>,
) -> Result<Place, String> {
    let ParamValue::Rational(seconds) = parse_param(ParamKind::Rational, typed)? else {
        return Ok(current);
    };
    let place = match current {
        Place::At(_) => Place::At(seconds),
        Place::After(_) => Place::After(seconds),
    };
    if place.is_before_the_start() {
        return Err("nothing can be before the start.".to_owned());
    }
    match range.filter(|range| !range.holds(&ParamValue::Place(place))) {
        Some(range) => Err(format!("it is {range}.")),
        None => Ok(place),
    }
}

/// A menu of what a [`Place`] counts from, returning the place if it changes.
pub(super) fn place_menu(ui: &mut Ui, node: NodeId, param: &str, current: Place) -> Option<Place> {
    let seconds = current.seconds();
    // Nothing is before the start.
    let from_start = Place::At(seconds.max(Rational::ZERO));
    let after = Place::After(seconds);
    let title = |place| match place {
        Place::At(_) => "from the start",
        Place::After(_) => "after the input before",
    };
    let mut picked = None;
    let menu = egui::ComboBox::from_id_salt(("place", node, param))
        .selected_text(title(current))
        .show_ui(ui, |ui| {
            for place in [from_start, after] {
                let is_current = title(place) == title(current);
                let item = ui.selectable_label(is_current, title(place));
                let name = format!("Place {}", title(place));
                item.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.clone()));
                if item.clicked() && !is_current {
                    picked = Some(place);
                }
            }
        });
    let label = format!("Param {param} counts");
    menu.response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &label));
    picked
}
