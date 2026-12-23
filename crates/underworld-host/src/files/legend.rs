//! The control legend as a gizmo: it has nothing to connect or to run, only something to show.

use std::sync::Arc;

use super::gizmo::{Ask, Design, Maker, Say};
use super::{Files, Stuff};
use crate::legend::Sheet;

pub const LEGEND: &str = "underworld.legend";

/// Makes the legend. It works by itself, so there is nothing to ask.
pub struct Legends;

impl Maker for Legends {
    fn designs(&self) -> Vec<Design> {
        vec![Design { id: LEGEND.into(), label: "Controls".into(), icon: "file:legend".into(), inputs: Vec::new(), output: false, run: None, menu: Vec::new() }]
    }

    fn ask(&mut self, _: Ask) {}

    fn poll(&mut self) -> Option<Say> {
        None
    }
}

impl Files {
    pub fn has_legend(&self) -> bool {
        self.objects.values().any(|o| matches!(&o.stuff, Stuff::Gizmo(g) if g.design.id == LEGEND))
    }

    pub fn show_legend(&mut self, sheet: &Arc<Sheet>) {
        for o in self.objects.values_mut() {
            if let Stuff::Gizmo(g) = &mut o.stuff
                && g.design.id == LEGEND
            {
                g.legend = sheet.clone();
            }
        }
    }
}
