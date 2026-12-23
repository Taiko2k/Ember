//! A soft shadow and a faint edge light around each shown window. They are host-owned retained
//! panels a hair behind their window, in its layer family, submitted before the windows.

use underworld_proto::display::{Border, DisplayList, Fill, Primitive, Radii, Rect, Rgba, Shadow};
use underworld_proto::{ModuleId, Output, PanelDesc, PanelId, PanelUpdate, Placement};

use super::placement::WinPanel;
use crate::modules::retained::Retained;
use crate::xr::math::proto_pose;

/// Not the notices' or the window controls' id: each numbers its panels from 0.
pub const MODULE: ModuleId = ModuleId(u32::MAX - 1);
/// Room around the window for the blur, px (= mm).
const MARGIN: f32 = 64.0;
const BEHIND_M: f32 = 0.001;
const SHADOW: Shadow = Shadow { offset: [0.0, 12.0], blur: 20.0, spread: -4.0, color: Rgba::new(0, 0, 0, 130) };
const EDGE: Rgba = Rgba::new(255, 255, 255, 34);

/// What a shadow shares with its window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Host {
    pub family: u64,
    pub curve_radius: f32,
}

#[derive(Default)]
pub struct WindowShadows {
    count: usize,
}

fn desc(p: &WinPanel) -> PanelDesc {
    // Whole px: a window that is being resized does not need a new image for every fraction.
    let (w, h) = ((p.size.0 * 1000.0).round().max(1.0), (p.size.1 * 1000.0).round().max(1.0));
    let radius = p.radius_m * 1000.0;
    let size = [w + 2.0 * MARGIN, h + 2.0 * MARGIN];
    let mut display = DisplayList::new(size, 1.0);
    display.prims = vec![
        Primitive::Rect { rect: Rect::new(MARGIN, MARGIN, w, h), radii: Radii::all(radius), fill: Fill::None, border: None, shadow: Some(SHADOW) },
        Primitive::Rect {
            rect: Rect::new(MARGIN - 1.0, MARGIN - 1.0, w + 2.0, h + 2.0),
            radii: Radii::all(radius + 1.0),
            fill: Fill::None,
            border: Some(Border { width: 1.5, color: EDGE }),
            shadow: None,
        },
    ];
    PanelDesc {
        width_m: size[0] / 1000.0,
        placement: Placement::Stage(proto_pose(p.pos - p.normal() * BEHIND_M, p.rot)),
        display,
        interactive: false,
        accepts: Vec::new(),
    }
}

impl WindowShadows {
    /// One shadow per window in `panels` (popups have their own drawn by the app).
    pub fn sync<'a>(&mut self, retained: &mut Retained, panels: impl Iterator<Item = &'a WinPanel>) -> Vec<Host> {
        let mut out = Output::default();
        let mut hosts = Vec::new();
        for p in panels.filter(|p| p.popup_of.is_none() && p.size.0 > 0.0 && p.size.1 > 0.0) {
            out.panels.push(PanelUpdate::Set { id: PanelId(hosts.len() as u32), desc: desc(p) });
            hosts.push(Host { family: super::windows::family_of(p), curve_radius: p.curve_radius });
        }
        out.panels.extend((hosts.len()..self.count).map(|id| PanelUpdate::Remove { id: PanelId(id as u32) }));
        self.count = hosts.len();
        for problem in retained.apply(MODULE, false, out).1 {
            log::error!("[shadow] {problem}");
        }
        hosts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use underworld_proto::windows::WindowInstance;
    use glam::{Quat, Vec3};

    fn window(key: &str, popup_of: Option<&str>) -> WinPanel {
        WinPanel {
            key: key.into(),
            window: key.into(),
            popup_of: popup_of.map(Into::into),
            instance: WindowInstance::Tile,
            pos: Vec3::new(0.0, 1.5, -1.5),
            rot: Quat::IDENTITY,
            size: (1.0, 0.6),
            source: [0.0, 0.0, 1000.0, 600.0],
            radius_m: 0.012,
            curve_radius: 2.0,
            interactive: true,
        }
    }

    #[test]
    fn windows_get_a_shadow_behind_them_and_popups_do_not() {
        let mut shadows = WindowShadows::default();
        let mut retained = Retained::default();
        let panels = [window("a", None), window("menu", Some("a")), window("b", None)];
        let hosts = shadows.sync(&mut retained, panels.iter());
        assert_eq!(hosts.len(), 2);
        assert_ne!(hosts[0].family, hosts[1].family);
        assert_eq!(hosts[0].curve_radius, 2.0);
        let shadow = &retained.panels[&(MODULE, PanelId(0))];
        let Placement::Stage(pose) = shadow.desc.placement else { panic!() };
        assert!(pose.pos[2] < -1.5 && !shadow.desc.interactive);
        let revision = shadow.revision;
        shadows.sync(&mut retained, panels.iter());
        assert_eq!(retained.panels[&(MODULE, PanelId(0))].revision, revision, "an unmoved window costs no redraw");
        assert!(shadows.sync(&mut retained, panels[..0].iter()).is_empty());
        assert!(retained.panels.is_empty());
    }
}
