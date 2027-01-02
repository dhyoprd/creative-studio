//! Image to 3D: which 3D media a Node asks for, from which views of a thing,
//! and what of that an Endpoint makes and takes.

use std::collections::BTreeMap;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::fitting::{LimitUnmet, list};
use crate::graph::ParamValue;
use crate::media::MediaKind;

/// The input with the picture that an Image to 3D Node always has.
pub const FRONT_INPUT: &str = "front";
/// The param of an Image to 3D Node with the [`ThreeDKind`] it is to make.
pub const KIND_PARAM: &str = "kind";
/// Its param for whether what it makes needs physically based materials.
pub const PBR_MATERIALS_PARAM: &str = "pbr_materials";

/// A kind of 3D media that can be made from images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThreeDKind {
    #[default]
    Mesh,
    Splat,
}

impl ThreeDKind {
    /// Each of them, the default first.
    pub const ALL: [ThreeDKind; 2] = [ThreeDKind::Mesh, ThreeDKind::Splat];

    /// What media of it is.
    pub const fn media(self) -> MediaKind {
        match self {
            ThreeDKind::Mesh => MediaKind::Mesh,
            ThreeDKind::Splat => MediaKind::Splat,
        }
    }
}

impl fmt::Display for ThreeDKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ThreeDKind::Mesh => "mesh",
            ThreeDKind::Splat => "splat",
        })
    }
}

/// A side that a thing may be shown from beside its front. `Left` is the
/// thing's own left, as a person's is.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SideView {
    Left,
    Back,
    Right,
}

impl SideView {
    pub const ALL: [SideView; 3] = [SideView::Left, SideView::Back, SideView::Right];

    /// The input of an Image to 3D Node that has it.
    pub const fn input(self) -> &'static str {
        match self {
            SideView::Left => "left",
            SideView::Back => "back",
            SideView::Right => "right",
        }
    }

    /// The one on the input `port`.
    pub(crate) fn of_input(port: &str) -> Option<SideView> {
        SideView::ALL.into_iter().find(|view| view.input() == port)
    }
}

impl fmt::Display for SideView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.input())
    }
}

/// What an Endpoint makes in 3D, and from what. Nothing unless it says
/// otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ThreeDLimits {
    /// The kinds it makes.
    pub kinds: Vec<ThreeDKind>,
    /// The views it takes beside the front.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<SideView>,
    /// Whether it makes physically based materials.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pbr_materials: bool,
}

impl ThreeDLimits {
    pub(crate) fn is_nothing(&self) -> bool {
        *self == ThreeDLimits::default()
    }

    /// Whether an Endpoint with these limits makes what is `wished` for.
    pub fn take(&self, wished: &ThreeDWish) -> Result<(), LimitUnmet> {
        if !self.kinds.contains(&wished.kind) {
            return Err(LimitUnmet::ThreeDKind {
                asked: wished.kind,
                offered: self.kinds.clone(),
            });
        }
        let is_refused = |view: &SideView| !self.views.contains(view);
        let refused: Vec<SideView> = wished.views.iter().copied().filter(is_refused).collect();
        if !refused.is_empty() {
            return Err(LimitUnmet::Views {
                refused,
                taken: self.views.clone(),
            });
        }
        if wished.pbr_materials && !self.pbr_materials {
            return Err(LimitUnmet::PbrMaterials);
        }
        Ok(())
    }
}

/// What an Image to 3D Node asks of whichever Endpoint takes its Job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreeDWish {
    pub kind: ThreeDKind,
    /// The views it has beside the front.
    pub views: Vec<SideView>,
    pub pbr_materials: bool,
}

impl ThreeDWish {
    /// What a Node with these `params` asks for of its front and `views`. It is
    /// the one place that reads them, so that the Job asks for what was routed.
    pub fn of(params: &BTreeMap<String, ParamValue>, views: Vec<SideView>) -> ThreeDWish {
        ThreeDWish {
            kind: match params.get(KIND_PARAM) {
                Some(ParamValue::ThreeDKind(kind)) => *kind,
                _ => ThreeDKind::default(),
            },
            views,
            pbr_materials: params.get(PBR_MATERIALS_PARAM) == Some(&ParamValue::Bool(true)),
        }
    }
}

/// Why an Endpoint that makes the kinds `offered` doesn't make `asked`.
pub(crate) fn makes_no(asked: ThreeDKind, offered: &[ThreeDKind]) -> String {
    match offered {
        [] => format!("it makes no {asked}"),
        [first, ..] => format!("it makes no {asked}, only a {first}"),
    }
}

/// Why an Endpoint that takes the views `taken` doesn't take `refused`.
pub(crate) fn takes_no(refused: &[SideView], taken: &[SideView]) -> String {
    let refused = Vec::from_iter(refused.iter().map(ToString::to_string)).join(" or ");
    match taken {
        [] => format!("it takes the front alone, and no {refused} view"),
        taken => format!(
            "it takes no {refused} view, only the front, {}",
            list(taken)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fitting::{Limits, Wishes};

    fn wish(kind: ThreeDKind, views: &[SideView], pbr_materials: bool) -> Wishes {
        Wishes {
            three_d: Some(ThreeDWish {
                kind,
                views: views.to_vec(),
                pbr_materials,
            }),
            ..Wishes::default()
        }
    }

    fn limits(kinds: &[ThreeDKind], views: &[SideView], pbr_materials: bool) -> Limits {
        Limits {
            three_d: ThreeDLimits {
                kinds: kinds.to_vec(),
                views: views.to_vec(),
                pbr_materials,
            },
            ..Limits::default()
        }
    }

    #[track_caller]
    fn unmet(limits: &Limits, wishes: &Wishes) -> (LimitUnmet, String) {
        let unmet = limits.fit(wishes).unwrap_err();
        let said = unmet.to_string();
        (unmet, said)
    }

    #[test]
    fn an_endpoint_makes_the_kinds_it_declares_and_no_other() {
        use ThreeDKind::{Mesh, Splat};
        let meshes = limits(&[Mesh], &[], false);
        let both = limits(&[Mesh, Splat], &[], false);

        assert!(meshes.fit(&wish(Mesh, &[], false)).is_ok());
        assert!(both.fit(&wish(Splat, &[], false)).is_ok());
        let (reason, said) = unmet(&meshes, &wish(Splat, &[], false));
        let (asked, offered) = (Splat, vec![Mesh]);
        assert_eq!(reason, LimitUnmet::ThreeDKind { asked, offered });
        assert_eq!(said, "it makes no splat, only a mesh");
        let (_, said) = unmet(&Limits::default(), &wish(Mesh, &[], false));
        assert_eq!(said, "it makes no mesh");
    }

    #[test]
    fn a_view_that_an_endpoint_does_not_take_rules_it_out() {
        use SideView::{Back, Left, Right};
        let some = limits(&ThreeDKind::ALL, &[Left, Back], false);
        let none = limits(&ThreeDKind::ALL, &[], false);
        let asked = wish(ThreeDKind::Mesh, &[Left, Right], false);

        assert!(
            some.fit(&wish(ThreeDKind::Mesh, &[Left, Back], false))
                .is_ok()
        );
        let (reason, said) = unmet(&some, &asked);
        let refused = vec![Right];
        let taken = vec![Left, Back];
        assert_eq!(reason, LimitUnmet::Views { refused, taken });
        assert_eq!(said, "it takes no right view, only the front, left, back");
        let (_, said) = unmet(&none, &asked);
        assert_eq!(said, "it takes the front alone, and no left or right view");
    }

    #[test]
    fn physically_based_materials_are_had_where_they_are_made() {
        let plain = limits(&ThreeDKind::ALL, &[], false);
        let pbr = limits(&ThreeDKind::ALL, &[], true);
        let needed = wish(ThreeDKind::Mesh, &[], true);

        assert!(pbr.fit(&needed).is_ok());
        assert!(pbr.fit(&wish(ThreeDKind::Mesh, &[], false)).is_ok());
        let (reason, said) = unmet(&plain, &needed);
        assert_eq!(reason, LimitUnmet::PbrMaterials);
        assert_eq!(said, "it makes no physically based materials");
    }
}
