//! What the dashboard knows, as plain data: the launcher items from the extension, the clock,
//! and the window placement computed from the extension's layout (ember-layout). No UI here,
//! so it is tested natively.

use serde::{Deserialize, Serialize};
use ember_layout::{Anchor, ExtLayout, Instance, LayoutSettings, PinState, Placement as LayoutPlacement, place};
use ember_proto::windows::{WindowInstance, WindowLayout, WindowPanel};
use ember_proto::{Placement, Pose};

/// One `ListItems` entry (DBUS.md), plus `icon_ok` added by the host.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Item {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub shown: bool,
    #[serde(default)]
    pub pending: bool,
    #[serde(default)]
    pub icon_ok: bool,
}

/// FEATURES 3.4: what the item's indicator shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemState {
    /// No pill, no glow.
    Idle,
    /// Muted pill: running or launching, off the dashboard.
    Running,
    /// Amber pill and glow: shown on the dashboard.
    Shown,
}

impl Item {
    pub fn state(&self) -> ItemState {
        if self.shown {
            ItemState::Shown
        } else if self.running || self.pending || self.kind == "window" {
            ItemState::Running
        } else {
            ItemState::Idle
        }
    }

    /// FEATURES 3.6: the app name, or "App — Window title" for windows.
    pub fn tooltip(&self) -> String {
        let name = if self.name.is_empty() { self.app_id.trim_end_matches(".desktop") } else { &self.name };
        if self.kind == "window" && !self.title.is_empty() { format!("{name} \u{2014} {}", self.title) } else { name.to_string() }
    }

    /// FEATURES 3.3: apps without an icon show the uppercase initial.
    pub fn initial(&self) -> String {
        let src = if self.name.is_empty() { self.app_id.rsplit('.').nth(1).unwrap_or(&self.app_id) } else { &self.name };
        src.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into())
    }

    /// Image id for the host's resolver (`app:<desktop-id>`), when the host said it resolves.
    pub fn image(&self) -> Option<String> {
        (self.icon_ok && !self.app_id.is_empty()).then(|| format!("app:{}", self.app_id))
    }
}

pub fn parse_items(json: &str) -> Result<Vec<Item>, String> {
    serde_json::from_str(json).map_err(|e| format!("ItemsChanged: {e}"))
}

pub fn parse_layout(json: &str) -> Result<ExtLayout, String> {
    serde_json::from_str(json).map_err(|e| format!("LayoutChanged: {e}"))
}

/// What a click on the launcher does (PLAN 3.3, DBUS.md `ActivateItem`). The extension decides
/// launch / show / hide from the id, so every item is `ActivateItem(id)`.
pub fn activate(item: &Item) -> (&'static str, String) {
    ("ActivateItem", serde_json::json!([item.id]).to_string())
}

/// The Ember symbol (FEATURES 3.12): with windows shown it hides all of them.
pub fn ember_symbol(items: &[Item]) -> Option<(&'static str, String)> {
    items.iter().any(|i| i.shown).then(|| ("HideAll", "[]".to_string()))
}

/// The dock item menu's Close (DBUS.md `CloseWindow`): the extension closes only windows that
/// are on the dashboard, a tile (`shown`) or a pinned window (the layout's `pinned`).
pub fn closable(item: &Item, layout: Option<&ExtLayout>) -> bool {
    item.kind == "window" && (item.shown || layout.is_some_and(|l| l.pinned.iter().any(|p| p.id == item.id)))
}

pub fn close(item: &Item) -> (&'static str, String) {
    ("CloseWindow", serde_json::json!([item.id]).to_string())
}

pub fn ember_tooltip(items: &[Item]) -> &'static str {
    if items.iter().any(|i| i.shown) { "Hide all windows" } else { "Open settings" }
}

/// Local "HH:MM" (24-hour; the 12-hour setting comes with the settings page).
pub fn clock_text(unix_s: i64, utc_offset_s: i32) -> String {
    let t = (unix_s + utc_offset_s as i64).rem_euclid(86_400);
    format!("{:02}:{:02}", t / 3600, (t / 60) % 60)
}

// ---------------------------------------------------------------- window placement

/// The anchor in its own frame: at the origin, facing -z, the head `distance` behind it. The
/// panels come out relative to the anchor, so the host moves them with it (mover, recentre).
pub fn local_anchor(distance: f32) -> Anchor {
    Anchor::at_open(glam::Vec3::new(0.0, 0.0, distance), 0.0, distance)
}

/// ember-layout's placement for this layout, as the host's window panels (anchor-relative).
pub fn window_layout(layout: &ExtLayout, settings: &LayoutSettings, distance: f32, overlay_visible: bool) -> WindowLayout {
    let anchor = local_anchor(distance);
    // Docked copies come out in each hand's aim frame and go to the host as `Placement::Hand`.
    let wrists = ember_layout::grab::aim_local_wrists();
    let p: LayoutPlacement = place(layout, &anchor, settings, &PinState::default(), &wrists, overlay_visible);
    WindowLayout {
        curved: p.curved,
        panels: p
            .panels
            .iter()
            .map(|panel| WindowPanel {
                window: panel.id.window.clone(),
                popup_of: panel.id.popup_of.clone(),
                instance: match panel.id.instance {
                    Instance::Tile => WindowInstance::Tile,
                    Instance::Docked(ember_layout::Wrist::Left) => WindowInstance::DockedLeft,
                    Instance::Docked(ember_layout::Wrist::Right) => WindowInstance::DockedRight,
                    Instance::Detached => WindowInstance::Detached,
                },
                // Tiles and detached windows relative to the anchor (the host keeps where the
                // user moved a detached window, in stage space); docked copies on the hand.
                placement: {
                    let pose = Pose { pos: panel.pose.position.to_array(), rot: panel.pose.rotation.to_array() };
                    match panel.id.instance {
                        Instance::Docked(ember_layout::Wrist::Left) => Placement::Hand(ember_proto::Hand::Left, pose),
                        Instance::Docked(ember_layout::Wrist::Right) => Placement::Hand(ember_proto::Hand::Right, pose),
                        _ => Placement::Anchor(pose),
                    }
                },
                size_m: panel.size.to_array(),
                source: [panel.source.x, panel.source.y, panel.source.w, panel.source.h],
                corner_radius_m: panel.corner_radius,
                opacity: panel.opacity,
                interactive: panel.interactive,
            })
            .collect(),
    }
}

/// `LayoutSettings::base_logical` is the monitor as opened (metres per pixel stay fixed when the
/// stream widens): taken from the first ready layout with at most one tile.
pub fn base_logical(layout: &ExtLayout) -> Option<[f32; 2]> {
    layout.initial_size()
}

// ---------------------------------------------------------------- the main window's frame

/// The main window in the anchor's frame (concept2): the rail, the status row and the window
/// controls hang off it. Built from the window layout; without a main window it falls back to
/// the empty main area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MainFrame {
    pub centre: glam::Vec3,
    pub rot: glam::Quat,
    /// Width (arc length when curved) and height, metres.
    pub size: glam::Vec2,
    /// The head (the curve's axis) when the row is curved.
    pub axis: Option<glam::Vec3>,
}

impl MainFrame {
    /// The bridge puts the main tile first whenever the centre is occupied.
    pub fn from_layout(wl: &WindowLayout) -> Option<MainFrame> {
        let t = wl.panels.iter().find(|p| p.instance == WindowInstance::Tile && p.popup_of.is_none())?;
        let Placement::Anchor(pose) = &t.placement else { return None };
        Some(MainFrame {
            centre: glam::Vec3::from_array(pose.pos),
            rot: glam::Quat::from_array(pose.rot),
            size: glam::Vec2::from_array(t.size_m),
            axis: wl.curved.then(|| local_anchor(ember_layout::spec::ANCHOR_DISTANCE_DEFAULT).head_local()),
        })
    }

    /// The main area with no window: 16:9 at the base width times the window scale.
    pub fn fallback(window_scale: f32) -> MainFrame {
        let w = ember_layout::spec::BASE_WIDTH_M * window_scale;
        MainFrame {
            centre: ember_layout::spec::MAIN_AREA_OFFSET,
            rot: glam::Quat::IDENTITY,
            size: glam::Vec2::new(w, w * 9.0 / 16.0),
            axis: None,
        }
    }

    /// Where a point `u` metres right of the centre (along the row, on the curve when curved)
    /// and `v` up lies, and the rotation that faces the head there.
    pub fn point(&self, u: f32, v: f32) -> (glam::Vec3, glam::Quat) {
        match self.axis {
            Some(head) => {
                let d = self.centre - head;
                let flat = glam::Vec2::new(d.x, d.z);
                let r = flat.length().max(0.1);
                let yaw = (-flat.x).atan2(-flat.y) - u / r;
                let rot = glam::Quat::from_rotation_y(yaw);
                let p = glam::Vec3::new(head.x, self.centre.y + v, head.z) + rot * glam::Vec3::new(0.0, 0.0, -r);
                (p, rot)
            }
            None => (self.centre + self.rot * glam::Vec3::new(u, v, 0.0), self.rot),
        }
    }

    /// The pose of a panel of `size` metres whose own point `(ax, ay)` (−1..1 of its half size:
    /// (1, 1) is its top-right corner) sits at `point(u, v)`, a few millimetres in front.
    pub fn attach(&self, u: f32, v: f32, size: glam::Vec2, ax: f32, ay: f32) -> Pose {
        let (p, rot) = self.point(u, v);
        let c = p + rot * glam::Vec3::new(-ax * size.x * 0.5, -ay * size.y * 0.5, 0.004);
        Pose { pos: c.to_array(), rot: rot.to_array() }
    }

    /// Straighten an arc pose so the host can bend it using the runtime radius.
    pub fn unbent(self) -> Self {
        let Some(axis) = self.axis else { return self };
        let d = self.centre - axis;
        let radius = ember_layout::spec::ANCHOR_DISTANCE_DEFAULT - ember_layout::spec::MAIN_AREA_OFFSET.z;
        let x = d.x.atan2(-d.z) * radius;
        Self {
            centre: glam::Vec3::new(x, self.centre.y, ember_layout::spec::MAIN_AREA_OFFSET.z),
            rot: glam::Quat::IDENTITY,
            axis: None,
            ..self
        }
    }

    pub fn left(&self) -> f32 {
        -self.size.x * 0.5
    }
    pub fn top(&self) -> f32 {
        self.size.y * 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(n: usize) -> ExtLayout {
        let tiles: Vec<serde_json::Value> = (0..n)
            .map(|i| serde_json::json!({"id": format!("win:{i}"), "title": "t", "x": 16 + i * 1050, "y": 16, "width": 1034, "height": 1048}))
            .collect();
        let w = if n <= 1 { 1920 } else { 1056 * n.min(3) };
        parse_layout(
            &serde_json::json!({
                "open": true, "view_open": true, "ready": true, "window_mode": 3,
                "monitor": {"connector": "Meta-0", "x": 0, "y": 0, "width": w, "height": 1080, "scale": 2},
                "row_height": 1080, "tiles": tiles, "popups": [], "pinned": []
            })
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn items_parse_and_state() {
        let items = parse_items(
            r#"[{"id":"app:org.gnome.Calculator.desktop","kind":"app","app_id":"org.gnome.Calculator.desktop","name":"Calculator","icon":"org.gnome.Calculator","favorite":true,"title":"","running":false,"shown":false,"pending":false,"icon_ok":true},
                {"id":"win:2241","kind":"window","app_id":"org.gnome.TextEditor.desktop","name":"Text Editor","icon":"org.gnome.TextEditor","favorite":true,"title":"Untitled Document 1","running":true,"shown":true,"pending":false}]"#,
        )
        .unwrap();
        assert_eq!(items[0].state(), ItemState::Idle);
        assert_eq!(items[1].state(), ItemState::Shown);
        assert_eq!(items[1].tooltip(), "Text Editor \u{2014} Untitled Document 1");
        assert_eq!(items[0].tooltip(), "Calculator");
        assert_eq!(items[0].image().as_deref(), Some("app:org.gnome.Calculator.desktop"));
        assert_eq!(items[1].image(), None, "no icon_ok -> initial");
        assert_eq!(items[1].initial(), "T");
        assert_eq!(activate(&items[1]), ("ActivateItem", r#"["win:2241"]"#.to_string()));
        assert_eq!(ember_symbol(&items).map(|c| c.0), Some("HideAll"));
        assert_eq!(ember_symbol(&items[..1]), None);
        assert!(!closable(&items[0], None), "app items have no window");
        assert!(closable(&items[1], None), "a tile");
        assert_eq!(close(&items[1]), ("CloseWindow", r#"["win:2241"]"#.to_string()));
        let mut desktop = items[1].clone();
        desktop.shown = false;
        assert!(!closable(&desktop, None), "on the desktop: CloseWindow would ignore it");
        let pinned = parse_layout(r#"{"pinned":[{"id":"win:2241","mode":"detached","x":0,"y":0,"width":10,"height":10}]}"#).unwrap();
        assert!(closable(&desktop, Some(&pinned)), "a detached window");
    }

    #[test]
    fn clock() {
        assert_eq!(clock_text(0, 0), "00:00");
        assert_eq!(clock_text(13 * 3600 + 7 * 60 + 59, 3600), "14:07");
        assert_eq!(clock_text(-60, 0), "23:59");
    }

    #[test]
    fn flat_then_curved() {
        let s = LayoutSettings::default();
        let one = window_layout(&layout(1), &s, 1.2, true);
        assert_eq!(one.panels.len(), 1);
        assert!(!one.curved);
        let two = window_layout(&layout(2), &s, 1.2, true);
        assert!(!two.curved);
        for p in &two.panels {
            let Placement::Anchor(pose) = p.placement else { panic!() };
            assert!((pose.pos[2] + 0.35).abs() < 1e-4, "flat row at z = -0.35");
        }
        let three = window_layout(&layout(3), &s, 1.2, true);
        assert!(three.curved);
        let z: Vec<f32> = three.panels.iter().map(|p| match p.placement {
            Placement::Anchor(pose) => pose.pos[2],
            _ => panic!(),
        }).collect();
        // The outer tiles bend towards the user.
        assert!(z[0] > z[1] && z[2] > z[1], "{z:?}");
        // Hidden overlay: no tiles.
        assert!(window_layout(&layout(3), &s, 1.2, false).panels.is_empty());
        assert_eq!(base_logical(&layout(1)), Some([1920.0, 1080.0]));
        assert_eq!(base_logical(&layout(2)), None);
    }

    #[test]
    fn main_frame_follows_the_main_window_on_flat_and_curved_rows() {
        use glam::{Quat, Vec2, Vec3};
        let tile = |x: f32, rot: Quat| WindowPanel {
            window: "win:1".into(),
            popup_of: None,
            instance: WindowInstance::Tile,
            placement: Placement::Anchor(Pose { pos: [x, 0.08, -0.35], rot: rot.to_array() }),
            size_m: [1.6, 0.9],
            source: [0.0; 4],
            corner_radius_m: 0.0,
            opacity: 1.0,
            interactive: true,
        };
        let flat = MainFrame::from_layout(&WindowLayout { panels: vec![tile(0.0, Quat::IDENTITY)], curved: false }).unwrap();
        let (p, _) = flat.point(flat.left(), flat.top());
        assert!((p - Vec3::new(-0.8, 0.53, -0.35)).length() < 1e-5);
        // A rail 0.1 m wide whose top-right corner is 2 cm left of the window's top-left.
        let pose = flat.attach(flat.left() - 0.02, flat.top(), Vec2::new(0.1, 0.6), 1.0, 1.0);
        assert!((Vec3::from_array(pose.pos) - Vec3::new(-0.87, 0.23, -0.346)).length() < 1e-4, "{:?}", pose.pos);
        // Curved: the window's edge stays on the circle around the head.
        let curved = MainFrame { axis: Some(Vec3::new(0.0, 0.0, 1.2)), ..flat };
        let (p, rot) = curved.point(curved.left(), 0.0);
        let r = (Vec2::new(p.x, p.z) - Vec2::new(0.0, 1.2)).length();
        assert!((r - 1.55).abs() < 1e-4, "{r}");
        assert!(p.x < -0.7 && p.z > -0.35, "{p:?}");
        assert!((rot * Vec3::Z).dot(Vec3::new(0.0, 0.0, 1.2) - p) > 0.0, "faces the head");
        let fb = MainFrame::fallback(1.0);
        assert!((fb.size - Vec2::new(1.6, 0.9)).length() < 1e-5);
    }
}
