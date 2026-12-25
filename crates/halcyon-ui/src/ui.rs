//! Retained widget tree: taffy layout, hit testing, hover/press state, dirty tracking and
//! display-list generation. All visual values come from the `Theme` the tree was built with.

use crate::display::*;
use crate::text::{Fonts, TextLayout};
use crate::theme::{TextStyle, Theme};
use taffy::Rect as TRect;
use taffy::style_helpers::{TaffyAuto, length, repeat};
use taffy::{
    AlignItems, AvailableSpace, Dimension, Display, FlexDirection, JustifyContent,
    LengthPercentage, LengthPercentageAuto, Overflow, Point, Position, Size, Style, TaffyTree,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id(pub u32);

/// How the panel is sized.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelSize {
    Fixed(f32, f32),
    /// Panel shrinks/grows to its content (launcher bar growing sideways).
    Fit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Click(Id),
    Toggled(Id, bool),
    SliderChanged(Id, f32),
    HoverChanged(Option<Id>),
}

/// Style builder for container nodes: flexbox + paint, in px. Pass token-derived values.
#[derive(Clone)]
pub struct Div {
    pub style: Style,
    pub vis: Visual,
}

#[derive(Clone, Default)]
pub struct Visual {
    pub fill: Option<Fill>,
    pub radii: Radii,
    pub border: Option<Border>,
    pub shadow: Option<Shadow>,
    pub glass: Option<GlassParams>,
    pub hover: Option<Fill>,
    pub press: Option<Fill>,
    pub clip: bool,
    /// Children fade out over so much at the top and the bottom, px (with `clip`).
    pub fade: [f32; 2],
    pub interactive: bool,
    /// How far the node rises while hovered, px (it moves with the hover fade).
    pub lift: f32,
}

fn lp(v: f32) -> LengthPercentage {
    LengthPercentage::length(v)
}
fn lpa(v: f32) -> LengthPercentageAuto {
    LengthPercentageAuto::length(v)
}

impl Div {
    pub fn new() -> Div {
        let style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            ..Default::default()
        };
        Div {
            style,
            vis: Visual::default(),
        }
    }
    pub fn row(mut self) -> Self {
        self.style.flex_direction = FlexDirection::Row;
        self
    }
    pub fn col(mut self) -> Self {
        self.style.flex_direction = FlexDirection::Column;
        self
    }
    pub fn gap(mut self, g: f32) -> Self {
        self.style.gap = Size {
            width: lp(g),
            height: lp(g),
        };
        self
    }
    pub fn pad(self, p: f32) -> Self {
        self.pad_ltrb(p, p, p, p)
    }
    pub fn pad_xy(self, x: f32, y: f32) -> Self {
        self.pad_ltrb(x, y, x, y)
    }
    pub fn pad_ltrb(mut self, l: f32, t: f32, r: f32, b: f32) -> Self {
        self.style.padding = TRect {
            left: lp(l),
            right: lp(r),
            top: lp(t),
            bottom: lp(b),
        };
        self
    }
    pub fn margin_xy(mut self, x: f32, y: f32) -> Self {
        self.style.margin = TRect {
            left: lpa(x),
            right: lpa(x),
            top: lpa(y),
            bottom: lpa(y),
        };
        self
    }
    pub fn margin_ltrb(mut self, l: f32, t: f32, r: f32, b: f32) -> Self {
        self.style.margin = TRect {
            left: lpa(l),
            right: lpa(r),
            top: lpa(t),
            bottom: lpa(b),
        };
        self
    }
    pub fn w(mut self, w: f32) -> Self {
        self.style.size.width = Dimension::length(w);
        self
    }
    pub fn h(mut self, h: f32) -> Self {
        self.style.size.height = Dimension::length(h);
        self
    }
    pub fn size(self, w: f32, h: f32) -> Self {
        self.w(w).h(h)
    }
    pub fn w_pct(mut self, p: f32) -> Self {
        self.style.size.width = Dimension::percent(p);
        self
    }
    pub fn h_pct(mut self, p: f32) -> Self {
        self.style.size.height = Dimension::percent(p);
        self
    }
    pub fn grow(mut self, g: f32) -> Self {
        self.style.flex_grow = g;
        self
    }
    pub fn no_shrink(mut self) -> Self {
        self.style.flex_shrink = 0.0;
        self
    }
    pub fn center(mut self) -> Self {
        self.style.align_items = Some(AlignItems::CENTER);
        self.style.justify_content = Some(JustifyContent::CENTER);
        self
    }
    pub fn items(mut self, a: AlignItems) -> Self {
        self.style.align_items = Some(a);
        self
    }
    pub fn justify(mut self, j: JustifyContent) -> Self {
        self.style.justify_content = Some(j);
        self
    }
    pub fn align_self(mut self, a: AlignItems) -> Self {
        self.style.align_self = Some(a);
        self
    }
    /// Absolutely positioned relative to the parent's padding box.
    pub fn abs(mut self, l: Option<f32>, t: Option<f32>, r: Option<f32>, b: Option<f32>) -> Self {
        self.style.position = Position::Absolute;
        let c = |v: Option<f32>| v.map(lpa).unwrap_or(LengthPercentageAuto::AUTO);
        self.style.inset = TRect {
            left: c(l),
            top: c(t),
            right: c(r),
            bottom: c(b),
        };
        self
    }
    pub fn grid(mut self, cols: u16, cell_w: f32, cell_h: f32, gap: f32) -> Self {
        self.style.display = Display::Grid;
        self.style.grid_template_columns = vec![repeat(cols, vec![length(cell_w)])];
        self.style.grid_auto_rows = vec![length(cell_h)];
        self.style.gap = Size {
            width: lp(gap),
            height: lp(gap),
        };
        self
    }
    pub fn fill(mut self, f: Fill) -> Self {
        self.vis.fill = Some(f);
        self
    }
    pub fn radius(mut self, r: f32) -> Self {
        self.vis.radii = Radii::all(r);
        if let Some(glass) = &mut self.vis.glass {
            glass.radii = self.vis.radii;
        }
        self
    }
    pub fn radii(mut self, r: [f32; 4]) -> Self {
        self.vis.radii = Radii(r);
        self
    }
    pub fn border(mut self, width: f32, color: Rgba) -> Self {
        self.vis.border = Some(Border { width, color });
        self
    }
    pub fn shadow(mut self, s: Shadow) -> Self {
        self.vis.shadow = Some(s);
        self
    }
    pub fn glass(mut self, g: GlassParams) -> Self {
        self.vis.radii = g.radii;
        self.vis.glass = Some(g);
        self
    }
    /// The dashboard's one floating material (`glass.card`) with its hairline edge: cards,
    /// menus, tooltips, notices and the keyboard tray. `smoke` is 1 over a game, else 0.
    pub fn card(self, theme: &Theme, smoke: f32) -> Self {
        self.glass(theme.glass("card", smoke))
            .border(1.0, theme.color("card_border"))
    }
    /// A themed flat surface: see [`Theme::surface`].
    pub fn surface(self, theme: &Theme, name: &str) -> Self {
        let (fill, radii, shadow) = theme.surface(name);
        let mut d = self.fill(fill);
        d.vis.radii = radii;
        d.vis.shadow = shadow;
        d
    }
    pub fn hover(mut self, f: Fill) -> Self {
        self.vis.hover = Some(f);
        self.vis.interactive = true;
        self
    }
    pub fn press(mut self, f: Fill) -> Self {
        self.vis.press = Some(f);
        self.vis.interactive = true;
        self
    }
    /// Rise by `px` while hovered. Only what is drawn moves; the hit area stays.
    pub fn lift(mut self, px: f32) -> Self {
        self.vis.lift = px;
        self
    }
    pub fn clip(mut self) -> Self {
        self.vis.clip = true;
        self.style.overflow = Point {
            x: Overflow::Hidden,
            y: Overflow::Hidden,
        };
        self
    }
    pub fn interactive(mut self) -> Self {
        self.vis.interactive = true;
        self
    }
}

impl Default for Div {
    fn default() -> Self {
        Div::new()
    }
}

struct SwitchLook {
    track_on: Rgba,
    track_off: Rgba,
    knob_on: Rgba,
    knob_off: Rgba,
    knob: f32,
    track_radius: f32,
    knob_radius: f32,
}

struct SliderLook {
    track: f32,
    knob: f32,
    track_col: Rgba,
    fill: Rgba,
    knob_col: Rgba,
    track_radius: f32,
    knob_radius: f32,
    active_scale: f32,
    knob_shadow: Option<Shadow>,
    tick: Option<(f32, f32, f32, Rgba)>,
}

/// Between plates and clips, all halos go below all letters: else that of a line darkens the line
/// above it.
fn halos_first(prims: &mut [Primitive]) {
    let halo = |p: &Primitive| matches!(p, Primitive::TextHalo { .. } | Primitive::ImageHalo { .. });
    let flat = |p: &Primitive| halo(p) || matches!(p, Primitive::Text(_) | Primitive::Image(_));
    for run in prims.chunk_by_mut(|a, b| flat(a) && flat(b)) {
        run.sort_by_key(|p| !halo(p));
    }
}

// Map two linear segments meeting at the given pivot. Swap the pivots to invert it.
fn remap_slider_fraction(t: f32, from: f32, to: f32) -> f32 {
    if t <= from {
        t / from * to
    } else {
        to + (t - from) / (1.0 - from) * (1.0 - to)
    }
}

enum Kind {
    Box,
    Label {
        text: String,
        style: TextStyle,
        align: f32,
        wrap: bool,
        layout: Option<TextLayout>,
    },
    Icon {
        id: String,
        tint: Option<Rgba>,
    },
    Switch {
        on: bool,
        look: SwitchLook,
    },
    Slider {
        min: f32,
        max: f32,
        step: f32,
        value: f32,
        pivot: Option<(f32, f32)>,
        look: SliderLook,
    },
    Scroll {
        offset: f32,
        bar: Rgba,
        content: Id,
    },
    /// A history line, newest value at the right edge.
    Graph {
        values: Vec<f32>,
        capacity: usize,
        color: Rgba,
    },
}

struct Node {
    parent: Option<Id>,
    children: Vec<Id>,
    t: taffy::NodeId,
    kind: Kind,
    vis: Visual,
    rect: Rect,
    hovered: bool,
    pressed: bool,
    hover_amount: f32,
    press_amount: f32,
}

pub struct Ui {
    theme: Theme,
    pub fonts: Fonts,
    taffy: TaffyTree<u32>,
    nodes: Vec<Option<Node>>,
    free: Vec<u32>,
    root: Id,
    size: PanelSize,
    panel: [f32; 2],
    layout_dirty: bool,
    paint_dirty: bool,
    last: Option<DisplayList>,
    pointer: (f32, f32),
    hover: Option<Id>,
    /// Hover strength of the node under the pointer when the tree was cleared: what the pointer
    /// rests on after the rebuild carries on from there.
    settle_hover: Option<f32>,
    pressed: Option<Id>,
    drag: Option<Id>,
    animate: bool,
    halo: Option<(Rgba, f32)>,
    /// Number of layout passes run (for tests / profiling).
    pub layout_passes: u32,
    /// Number of display lists generated (for tests / profiling).
    pub paint_passes: u32,
}

impl Ui {
    pub fn new(theme: Theme, fonts: Fonts, size: PanelSize) -> Ui {
        let mut ui = Ui {
            theme,
            fonts,
            taffy: TaffyTree::new(),
            nodes: Vec::new(),
            free: Vec::new(),
            root: Id(0),
            size,
            panel: [0.0; 2],
            layout_dirty: true,
            paint_dirty: true,
            last: None,
            pointer: (-1.0, -1.0),
            hover: None,
            settle_hover: None,
            pressed: None,
            drag: None,
            animate: false,
            halo: None,
            layout_passes: 0,
            paint_passes: 0,
        };
        ui.root = ui.alloc(Div::new().col(), Kind::Box, None);
        ui.apply_root_size();
        ui
    }

    // ---- tokens -------------------------------------------------------------------------
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn dim(&self, n: &str) -> f32 {
        self.theme.dim(n)
    }
    pub fn color(&self, n: &str) -> Rgba {
        self.theme.color(n)
    }
    pub fn fill(&self, n: &str) -> Fill {
        self.theme.fill(n)
    }
    pub fn text_style(&self, n: &str) -> TextStyle {
        self.theme.text_style(n)
    }

    /// If the theme changed, clear the tree and return true so the caller can rebuild it from
    /// application state. Retain the previous display list for dirty comparison.
    pub fn set_theme(&mut self, theme: Theme) -> bool {
        if self.theme == theme {
            return false;
        }
        self.theme = theme;
        self.clear();
        self.paint_dirty = true;
        true
    }

    /// Reload a complete TOML document over the defaults. A failed edit leaves the live UI intact.
    pub fn reload_theme(&mut self, toml: &str) -> Result<bool, String> {
        Ok(self.set_theme(Theme::default().parse_over(toml)?))
    }

    // ---- tree ---------------------------------------------------------------------------
    pub fn root(&self) -> Id {
        self.root
    }

    pub fn set_panel_size(&mut self, size: PanelSize) {
        if self.size != size {
            self.size = size;
            self.apply_root_size();
        }
    }

    fn apply_root_size(&mut self) {
        let t = self.node(self.root).t;
        let mut st = self.taffy.style(t).cloned().unwrap_or_default();
        st.size = match self.size {
            PanelSize::Fixed(w, h) => Size {
                width: Dimension::length(w),
                height: Dimension::length(h),
            },
            PanelSize::Fit => Size {
                width: Dimension::AUTO,
                height: Dimension::AUTO,
            },
        };
        let _ = self.taffy.set_style(t, st);
        self.layout_dirty = true;
    }

    fn node(&self, id: Id) -> &Node {
        self.nodes[id.0 as usize].as_ref().expect("stale node id")
    }
    fn node_mut(&mut self, id: Id) -> &mut Node {
        self.nodes[id.0 as usize].as_mut().expect("stale node id")
    }

    fn alloc(&mut self, div: Div, kind: Kind, parent: Option<Id>) -> Id {
        let ctx = self.free.pop().unwrap_or(self.nodes.len() as u32);
        let id = Id(ctx);
        let t = match &kind {
            Kind::Label { .. } => self
                .taffy
                .new_leaf_with_context(div.style.clone(), ctx)
                .unwrap(),
            _ => self.taffy.new_leaf(div.style.clone()).unwrap(),
        };
        let node = Node {
            parent,
            children: vec![],
            t,
            kind,
            vis: div.vis,
            rect: Rect::default(),
            hovered: false,
            pressed: false,
            hover_amount: 0.0,
            press_amount: 0.0,
        };
        if (ctx as usize) < self.nodes.len() {
            self.nodes[ctx as usize] = Some(node);
        } else {
            self.nodes.push(Some(node));
        }
        if let Some(p) = parent {
            let pt = self.node(p).t;
            self.taffy.add_child(pt, t).unwrap();
            self.node_mut(p).children.push(id);
        }
        self.layout_dirty = true;
        self.paint_dirty = true;
        id
    }

    /// Add a container.
    pub fn add(&mut self, parent: Id, div: Div) -> Id {
        self.alloc(div, Kind::Box, Some(parent))
    }

    /// Remove a node and its subtree.
    pub fn remove(&mut self, id: Id) {
        if id == self.root || self.node(id).parent.is_some_and(|parent| {
            matches!(self.node(parent).kind, Kind::Scroll { content, .. } if content == id)
        }) {
            self.remove_children(id);
            return;
        }
        self.remove_subtree(id);
    }

    fn remove_subtree(&mut self, id: Id) {
        let kids = self.node(id).children.clone();
        for k in kids {
            self.remove_subtree(k);
        }
        let n = self.nodes[id.0 as usize].take().unwrap();
        if let Some(p) = n.parent {
            if let Some(pn) = self.nodes[p.0 as usize].as_mut() {
                pn.children.retain(|c| *c != id);
                let _ = self.taffy.remove_child(pn.t, n.t);
            }
        }
        let _ = self.taffy.remove(n.t);
        self.free.push(id.0);
        if self.hover == Some(id) {
            self.hover = None;
        }
        if self.pressed == Some(id) {
            self.pressed = None;
        }
        if self.drag == Some(id) {
            self.drag = None;
        }
        self.layout_dirty = true;
        self.paint_dirty = true;
    }

    pub fn remove_children(&mut self, id: Id) {
        for k in self.node(id).children.clone() {
            self.remove(k);
        }
    }

    /// Drop everything under the root (use before rebuilding after a theme change).
    pub fn clear(&mut self) {
        self.settle_hover = self
            .hover
            .and_then(|id| self.nodes[id.0 as usize].as_ref())
            .map(|n| n.hover_amount);
        let r = self.root;
        self.remove_children(r);
    }

    pub fn set_style(&mut self, id: Id, f: impl FnOnce(&mut Style)) {
        let t = self.node(id).t;
        let old = self.taffy.style(t).unwrap();
        let mut st = old.clone();
        f(&mut st);
        if &st != old {
            self.taffy.set_style(t, st).unwrap();
            self.layout_dirty = true;
        }
    }

    /// Moves an absolutely positioned node (see [`Div::abs`]) without building it again.
    pub fn set_top(&mut self, id: Id, top: f32) {
        self.set_style(id, |s| s.inset.top = lpa(top));
    }

    /// How far what is in a clipping node fades out towards its top and bottom edge, px.
    pub fn set_fade(&mut self, id: Id, fade: [f32; 2]) {
        let n = self.node_mut(id);
        if n.vis.fade != fade {
            n.vis.fade = fade;
            self.paint_dirty = true;
        }
    }

    /// Letters and symbolic icons get a soft shadow of their own shape, for a panel without a
    /// plate: its colour and blur, px.
    pub fn set_halo(&mut self, halo: Option<(Rgba, f32)>) {
        self.paint_dirty |= self.halo != halo;
        self.halo = halo;
    }

    pub fn set_fill(&mut self, id: Id, fill: Option<Fill>) {
        let n = self.node_mut(id);
        if n.vis.fill != fill {
            n.vis.fill = fill;
            self.paint_dirty = true;
        }
    }

    pub fn set_hover_fill(&mut self, id: Id, fill: Option<Fill>) {
        let n = self.node_mut(id);
        if n.vis.hover != fill {
            n.vis.hover = fill;
            self.paint_dirty = true;
        }
    }

    // ---- widgets ------------------------------------------------------------------------

    /// Text label. `style` is a text-style token (`[text.<name>]`).
    pub fn label(&mut self, parent: Id, text: &str, style: &str) -> Id {
        let st = self.theme.text_style(style);
        self.label_styled(parent, text, st, 0.0, false)
    }

    pub fn label_styled(
        &mut self,
        parent: Id,
        text: &str,
        style: TextStyle,
        align: f32,
        wrap: bool,
    ) -> Id {
        let layout = TextLayout::new(&mut self.fonts);
        self.alloc(
            Div::new(),
            Kind::Label {
                text: text.into(),
                style,
                align,
                wrap,
                layout: Some(layout),
            },
            Some(parent),
        )
    }

    /// Change a label's text; relayouts only if the text differs.
    pub fn set_text(&mut self, id: Id, text: &str) {
        if let Kind::Label { text: t, .. } = &mut self.node_mut(id).kind {
            if t != text {
                *t = text.into();
                let tn = self.node(id).t;
                let _ = self.taffy.mark_dirty(tn);
                self.layout_dirty = true;
                self.paint_dirty = true;
            }
        }
    }

    pub fn set_text_style(&mut self, id: Id, style: &str) {
        let st = self.theme.text_style(style);
        if let Kind::Label { style: s, .. } = &mut self.node_mut(id).kind {
            if *s != st {
                *s = st;
                let tn = self.node(id).t;
                let _ = self.taffy.mark_dirty(tn);
                self.layout_dirty = true;
                self.paint_dirty = true;
            }
        }
    }

    /// Icon by id (`icon:<name>` or `app:<id>`), `size` px square. `tint` is a colour token for
    /// monochrome icons, `None` keeps the icon's own colours.
    pub fn icon(&mut self, parent: Id, id: &str, size: f32, tint: Option<&str>) -> Id {
        let tint = tint.map(|t| self.theme.color(t));
        self.alloc(
            Div::new().size(size, size).no_shrink(),
            Kind::Icon {
                id: id.into(),
                tint,
            },
            Some(parent),
        )
    }

    pub fn set_icon(&mut self, id: Id, icon: &str, tint: Option<&str>) {
        let tint = tint.map(|t| self.theme.color(t));
        if let Kind::Icon { id: i, tint: t } = &mut self.node_mut(id).kind {
            if i != icon || *t != tint {
                *i = icon.into();
                *t = tint;
                self.paint_dirty = true;
            }
        }
    }

    /// Button: an interactive box with token hover/press fills; add children (label/icon).
    pub fn button(&mut self, parent: Id, div: Div) -> Id {
        let hover = self.theme.fill("hover_fill_strong");
        let press = self.theme.fill("press_fill");
        let mut d = div.interactive();
        d.vis.hover.get_or_insert(hover);
        d.vis.press.get_or_insert(press);
        d.style.align_items.get_or_insert(AlignItems::CENTER);
        d.style
            .justify_content
            .get_or_insert(JustifyContent::CENTER);
        self.alloc(d, Kind::Box, Some(parent))
    }

    pub fn switch(&mut self, parent: Id, on: bool) -> Id {
        let look = SwitchLook {
            track_on: self.color("switch_track_on"),
            track_off: self.color("switch_track_off"),
            knob_on: self.color("switch_knob_on"),
            knob_off: self.color("switch_knob_off"),
            knob: self.dim("switch.knob"),
            track_radius: self.dim("switch.track_radius"),
            knob_radius: self.dim("switch.knob_radius"),
        };
        let d = Div::new()
            .size(self.dim("switch.w"), self.dim("switch.h"))
            .no_shrink()
            .radius(look.track_radius)
            .hover(self.fill("switch_hover"))
            .press(self.fill("switch_press"));
        self.alloc(d, Kind::Switch { on, look }, Some(parent))
    }

    pub fn set_switch(&mut self, id: Id, v: bool) {
        if let Kind::Switch { on, .. } = &mut self.node_mut(id).kind {
            if *on != v {
                *on = v;
                self.paint_dirty = true;
            }
        }
    }

    pub fn switch_value(&self, id: Id) -> bool {
        matches!(self.node(id).kind, Kind::Switch { on: true, .. })
    }

    pub fn slider(&mut self, parent: Id, min: f32, max: f32, step: f32, value: f32) -> Id {
        let look = SliderLook {
            track: self.dim("slider.track"),
            knob: self.dim("slider.knob"),
            track_col: self.color("slider_track"),
            fill: self.color("slider_fill"),
            knob_col: self.color("slider_knob"),
            track_radius: self.dim("slider.track_radius"),
            knob_radius: self.dim("slider.knob_radius"),
            active_scale: self.dim("slider.active_scale"),
            knob_shadow: self.theme.shadow("slider"),
            tick: None,
        };
        let mut d = Div::new().h(self.dim("slider.h")).grow(1.0).interactive();
        d.style.min_size.width = Dimension::length(look.knob);
        self.alloc(
            d,
            Kind::Slider {
                min,
                max,
                step,
                value: value.clamp(min, max),
                pivot: None,
                look,
            },
            Some(parent),
        )
    }

    /// Place an interior value at a fractional position on the track, with linear spacing on each side.
    pub fn set_slider_pivot(&mut self, id: Id, value: f32, track_fraction: f32) {
        if let Kind::Slider {
            min, max, pivot, ..
        } = &mut self.node_mut(id).kind
        {
            let value_fraction = (value - *min) / (*max - *min);
            if value_fraction > 0.0 && value_fraction < 1.0 && track_fraction > 0.0 && track_fraction < 1.0 {
                *pivot = Some((value_fraction, track_fraction));
                self.paint_dirty = true;
            }
        }
    }

    /// Mark a reference value on the track using theme tokens for width, height and colour.
    pub fn set_slider_tick(&mut self, id: Id, value: f32, width: &str, height: &str, color: &str) {
        let tick = (value, self.dim(width), self.dim(height), self.color(color));
        if let Kind::Slider { look, .. } = &mut self.node_mut(id).kind {
            look.tick = Some(tick);
            self.paint_dirty = true;
        }
    }

    pub fn dragging_slider(&self) -> bool {
        self.drag.is_some()
    }

    pub fn set_slider(&mut self, id: Id, v: f32) {
        if self.drag == Some(id) {
            return; // the user is dragging: don't fight them
        }
        if let Kind::Slider {
            value, min, max, ..
        } = &mut self.node_mut(id).kind
        {
            let v = v.clamp(*min, *max);
            if *value != v {
                *value = v;
                self.paint_dirty = true;
            }
        }
    }

    pub fn slider_value(&self, id: Id) -> f32 {
        match &self.node(id).kind {
            Kind::Slider { value, .. } => *value,
            _ => 0.0,
        }
    }

    /// A history graph of 0..=1 values, oldest first. `capacity` values fill the width; a shorter
    /// history sits against the right edge.
    pub fn graph(&mut self, parent: Id, div: Div, values: &[f32], capacity: usize, color: Rgba) -> Id {
        self.alloc(
            div,
            Kind::Graph {
                values: values.to_vec(),
                capacity: capacity.max(2),
                color,
            },
            Some(parent),
        )
    }

    /// Vertical scroll list. Returns `(scroll_node, content_node)`; add rows to the content.
    pub fn scroll_list(&mut self, parent: Id, div: Div) -> (Id, Id) {
        let bar = self.color("scrollbar");
        let mut d = div.clip().col();
        d.style.min_size.height = Dimension::length(0.0);
        let scroll = self.alloc(
            d,
            Kind::Scroll {
                offset: 0.0,
                bar,
                content: Id(0),
            },
            Some(parent),
        );
        let mut c = Div::new().col().no_shrink();
        c.style.position = Position::Relative;
        c.style.flex_grow = 0.0;
        c.style.size.width = Dimension::percent(1.0);
        let content = self.alloc(c, Kind::Box, Some(scroll));
        if let Kind::Scroll { content: cc, .. } = &mut self.node_mut(scroll).kind {
            *cc = content;
        }
        (scroll, content)
    }

    pub fn scroll_offset(&self, id: Id) -> f32 {
        match &self.node(id).kind {
            Kind::Scroll { offset, .. } => *offset,
            _ => 0.0,
        }
    }

    pub fn set_scroll(&mut self, id: Id, off: f32) {
        self.layout();
        let (content, view_h) = match &self.node(id).kind {
            Kind::Scroll { content, .. } => (*content, self.node(id).rect.h),
            _ => return,
        };
        let max = (self.node(content).rect.h - view_h).max(0.0);
        if !off.is_finite() {
            return;
        }
        let off = off.clamp(0.0, max);
        if let Kind::Scroll { offset, .. } = &mut self.node_mut(id).kind {
            if *offset != off {
                *offset = off;
                let rect = self.node(id).rect;
                self.assign_rects(content, rect.x, rect.y - off);
                self.refresh_hover();
                self.paint_dirty = true;
            }
        }
    }

    // ---- layout -------------------------------------------------------------------------

    /// Absolute rect of a node as of the last layout (panel px).
    pub fn rect(&self, id: Id) -> Rect {
        self.node(id).rect
    }

    pub fn panel_size(&self) -> [f32; 2] {
        self.panel
    }

    pub fn needs_layout(&self) -> bool {
        self.layout_dirty
    }

    pub fn is_dirty(&self) -> bool {
        self.layout_dirty || self.paint_dirty
    }

    /// Opt in to animated hover and press fills. Call with frame delta in ms before `update`.
    /// Returns whether either transition still needs another frame.
    pub fn advance_motion(&mut self, dt_ms: f32) -> bool {
        self.animate = true;
        let hover_ms = self.dim("motion.hover_ms");
        let press_ms = self.dim("motion.press_ms");
        let mut pending = false;
        for n in self.nodes.iter_mut().flatten() {
            for (amount, active, duration, has_fill) in [
                (
                    &mut n.hover_amount,
                    n.hovered,
                    hover_ms,
                    n.vis.hover.is_some() || n.vis.lift != 0.0,
                ),
                (
                    &mut n.press_amount,
                    n.pressed,
                    press_ms,
                    n.vis.press.is_some(),
                ),
            ] {
                if !has_fill {
                    continue;
                }
                let target = if active { 1.0 } else { 0.0 };
                let delta = if duration > 0.0 {
                    dt_ms.max(0.0) / duration
                } else {
                    1.0
                };
                let next = *amount + (target - *amount).clamp(-delta, delta);
                self.paint_dirty |= next != *amount;
                pending |= next != target;
                *amount = next;
            }
        }
        pending
    }

    /// Run layout now if needed.
    pub fn layout(&mut self) {
        if !self.layout_dirty {
            return;
        }
        self.layout_passes += 1;
        let avail = match self.size {
            PanelSize::Fixed(w, h) => Size {
                width: AvailableSpace::Definite(w),
                height: AvailableSpace::Definite(h),
            },
            PanelSize::Fit => Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::MaxContent,
            },
        };
        let root_t = self.node(self.root).t;
        {
            let Ui {
                taffy,
                nodes,
                fonts,
                ..
            } = self;
            let _ = taffy.compute_layout_with_measure(
                root_t,
                avail,
                |known, avail, _tid, ctx, _style| {
                    let Some(&mut idx) = ctx else {
                        return Size::ZERO;
                    };
                    let Some(Node {
                        kind:
                            Kind::Label {
                                text,
                                style,
                                wrap,
                                layout,
                                ..
                            },
                        ..
                    }) = nodes[idx as usize].as_mut()
                    else {
                        return Size::ZERO;
                    };
                    let max_w = if *wrap {
                        known.width.or(match avail.width {
                            AvailableSpace::Definite(w) => Some(w),
                            AvailableSpace::MinContent => Some(1.0),
                            AvailableSpace::MaxContent => None,
                        })
                    } else {
                        None
                    };
                    let l = layout.as_mut().unwrap();
                    let s = l.layout(fonts, text, style, max_w);
                    Size {
                        width: known.width.unwrap_or(s[0]),
                        height: known.height.unwrap_or(s[1]),
                    }
                },
            );
        }
        self.assign_rects(self.root, 0.0, 0.0);
        let r = self.node(self.root).rect;
        self.panel = [r.w, r.h];
        self.layout_dirty = false;
        self.paint_dirty = true;
        self.refresh_hover();
        if let (Some(amount), Some(id)) = (self.settle_hover.take(), self.hover) {
            self.node_mut(id).hover_amount = amount;
        }
    }

    fn assign_rects(&mut self, id: Id, px: f32, py: f32) {
        let t = self.node(id).t;
        let l = *self.taffy.layout(t).unwrap();
        let r = Rect::new(
            px + l.location.x,
            py + l.location.y,
            l.size.width,
            l.size.height,
        );
        let kids = self.node(id).children.clone();
        let translated = match self.node(id).kind {
            Kind::Scroll {
                offset, content, ..
            } => {
                let content_height = self.taffy.layout(self.node(content).t).unwrap().size.height;
                let offset = offset.min((content_height - r.h).max(0.0));
                if let Kind::Scroll { offset: saved, .. } = &mut self.node_mut(id).kind {
                    *saved = offset;
                }
                Some((content, offset))
            }
            _ => None,
        };
        self.node_mut(id).rect = r;
        for k in kids {
            let offset = translated
                .filter(|(content, _)| *content == k)
                .map_or(0.0, |(_, offset)| offset);
            self.assign_rects(k, r.x, r.y - offset);
        }
    }

    // ---- paint --------------------------------------------------------------------------

    /// Re-layout and regenerate the display list if anything changed since the last call.
    /// Returns `None` when nothing visible changed (identical list), so the host skips the
    /// redraw entirely.
    pub fn update(&mut self) -> Option<&DisplayList> {
        if !self.is_dirty() && self.last.is_some() {
            return None;
        }
        self.layout();
        self.paint_passes += 1;
        let mut dl = DisplayList::new(self.panel, self.theme.scale);
        dl.text_gamma = self.theme.text_gamma;
        self.paint(self.root, &mut dl.prims);
        if self.halo.is_some() {
            halos_first(&mut dl.prims);
        }
        if dl.prims.iter().any(|p| matches!(p, Primitive::Text(_))) {
            dl.font_table_hash = Some(self.fonts.table_info().hash);
        }
        self.paint_dirty = false;
        if self.last.as_ref() == Some(&dl) {
            return None;
        }
        self.last = Some(dl);
        self.last.as_ref()
    }

    /// The most recent display list (for a host that lost it).
    pub fn current(&self) -> Option<&DisplayList> {
        self.last.as_ref()
    }

    fn paint(&mut self, id: Id, out: &mut Vec<Primitive>) {
        let (rect, vis, hovered, pressed, hover_amount, press_amount) = {
            let n = self.node(id);
            let hover_amount = if self.animate {
                n.hover_amount
            } else {
                u8::from(n.hovered) as f32
            };
            let press_amount = if self.animate {
                n.press_amount
            } else {
                u8::from(n.pressed) as f32
            };
            (
                n.rect,
                n.vis.clone(),
                n.hovered,
                n.pressed,
                hover_amount,
                press_amount,
            )
        };
        let first = out.len();
        if let Some(g) = &vis.glass {
            out.push(Primitive::Glass {
                rect,
                params: g.clone(),
            });
        }
        let fill = vis.fill.clone().unwrap_or(Fill::None);
        if fill != Fill::None || vis.border.is_some() || vis.shadow.is_some() {
            out.push(Primitive::Rect {
                rect,
                radii: vis.radii,
                fill,
                border: vis.border,
                shadow: vis.shadow,
            });
        }
        // Take the kind out for content painting (labels need &mut fonts).
        let mut kind = std::mem::replace(&mut self.node_mut(id).kind, Kind::Box);
        match &mut kind {
            Kind::Box | Kind::Scroll { .. } => {}
            Kind::Label {
                text,
                style,
                align,
                wrap,
                layout,
            } => {
                let l = layout.as_mut().unwrap();
                let s = l.layout(
                    &mut self.fonts,
                    text,
                    style,
                    if *wrap { Some(rect.w) } else { None },
                );
                let y = rect.y + ((rect.h - s[1]) * 0.5).max(0.0);
                let runs = l.glyph_runs(&self.fonts, rect.x, y, rect.w, *align, style);
                if let Some((color, blur)) = self.halo {
                    out.extend(runs.iter().map(|run| Primitive::TextHalo { run: GlyphRun { color: color.with_alpha(run.color.a()), ..run.clone() }, blur }));
                }
                out.extend(runs.into_iter().map(Primitive::Text));
            }
            Kind::Graph {
                values,
                capacity,
                color,
            } => paint_graph(rect, values, *capacity, *color, out),
            Kind::Icon { id: icon, tint } => {
                let s = rect.w.min(rect.h);
                let r = Rect::new(
                    rect.x + (rect.w - s) * 0.5,
                    rect.y + (rect.h - s) * 0.5,
                    s,
                    s,
                );
                let image = Image {
                    id: icon.clone(),
                    rect: r,
                    tint: *tint,
                };
                if let (Some((color, blur)), Some(tint)) = (self.halo, *tint) {
                    let tint = Some(color.with_alpha(tint.a()));
                    out.push(Primitive::ImageHalo { image: Image { tint, ..image.clone() }, blur });
                }
                out.push(Primitive::Image(image));
            }
            Kind::Switch { on, look } => {
                let h = rect.h;
                out.push(Primitive::Rect {
                    rect,
                    radii: Radii::all(look.track_radius),
                    fill: Fill::Solid(if *on { look.track_on } else { look.track_off }),
                    border: None,
                    shadow: None,
                });
                let pad = (h - look.knob) * 0.5;
                let kx = if *on {
                    rect.right() - pad - look.knob
                } else {
                    rect.x + pad
                };
                out.push(Primitive::Rect {
                    rect: Rect::new(kx, rect.y + pad, look.knob, look.knob),
                    radii: Radii::all(look.knob_radius),
                    fill: Fill::Solid(if *on { look.knob_on } else { look.knob_off }),
                    border: None,
                    shadow: None,
                });
            }
            Kind::Slider {
                min,
                max,
                value,
                pivot,
                look,
                ..
            } => {
                let (min, max) = (*min, *max);
                let cy = rect.y + rect.h * 0.5;
                let x0 = rect.x + look.knob * 0.5;
                let span = (rect.w - look.knob).max(0.0);
                let track_x = |v| {
                    let t = if max > min { (v - min) / (max - min) } else { 0.0 };
                    let t = pivot.map_or(t, |(from, to)| remap_slider_fraction(t, from, to));
                    x0 + span * t
                };
                let kx = track_x(*value);
                let tr = Rect::new(rect.x, cy - look.track * 0.5, rect.w, look.track);
                out.push(Primitive::Rect {
                    rect: tr,
                    radii: Radii::all(look.track_radius),
                    fill: Fill::Solid(look.track_col),
                    border: None,
                    shadow: None,
                });
                out.push(Primitive::Rect {
                    rect: Rect::new(rect.x, tr.y, (kx - rect.x).max(0.0), look.track),
                    radii: Radii::all(look.track_radius),
                    fill: Fill::Solid(look.fill),
                    border: None,
                    shadow: None,
                });
                if let Some((v, w, h, color)) = look
                    .tick
                    .filter(|(v, ..)| max > min && *v >= min && *v <= max)
                {
                    let x = track_x(v);
                    out.push(Primitive::Rect {
                        rect: Rect::new(x - w * 0.5, cy - h * 0.5, w, h),
                        radii: Radii::all(w * 0.5),
                        fill: Fill::Solid(color),
                        border: None,
                        shadow: None,
                    });
                }
                let k = if hovered || pressed {
                    look.knob * look.active_scale
                } else {
                    look.knob
                };
                out.push(Primitive::Rect {
                    rect: Rect::new(kx - k * 0.5, cy - k * 0.5, k, k),
                    radii: Radii::all(look.knob_radius),
                    fill: Fill::Solid(look.knob_col),
                    border: None,
                    shadow: look.knob_shadow,
                });
            }
        }
        let lift = vis.lift * hover_amount * (1.0 - press_amount);
        let hover_amount = if vis.press.is_some() {
            hover_amount * (1.0 - press_amount)
        } else {
            hover_amount
        };
        for (fill, amount) in [(vis.hover, hover_amount), (vis.press, press_amount)] {
            if let Some(fill) = fill.filter(|f| *f != Fill::None && amount > 0.0) {
                out.push(Primitive::Rect {
                    rect,
                    radii: vis.radii,
                    fill: fade_fill(fill, amount),
                    border: None,
                    shadow: None,
                });
            }
        }
        let scroll_info = if let Kind::Scroll {
            offset,
            bar,
            content,
        } = &kind
        {
            Some((*offset, *bar, *content))
        } else {
            None
        };
        self.node_mut(id).kind = kind;
        let clip = vis.clip;
        if clip {
            out.push(if vis.fade == [0.0; 2] {
                Primitive::PushClip { rect, radii: vis.radii }
            } else {
                Primitive::PushFade { rect, top: vis.fade[0], bottom: vis.fade[1] }
            });
        }
        for c in self.node(id).children.clone() {
            self.paint(c, out);
        }
        if let Some((offset, bar, content)) = scroll_info {
            let ch = self.node(content).rect.h;
            if ch > rect.h && rect.h > 0.0 {
                let th = (rect.h * rect.h / ch)
                    .max(self.dim("scrollbar.min_h"))
                    .min(rect.h);
                let ty = rect.y + (rect.h - th) * (offset / (ch - rect.h));
                let width = self.dim("scrollbar.w");
                out.push(Primitive::Rect {
                    rect: Rect::new(
                        rect.right() - width - self.dim("scrollbar.inset"),
                        ty,
                        width,
                        th,
                    ),
                    radii: Radii::all(self.dim("scrollbar.radius")),
                    fill: Fill::Solid(bar),
                    border: None,
                    shadow: None,
                });
            }
        }
        if clip {
            out.push(Primitive::PopClip);
        }
        if lift != 0.0 {
            crate::motion::shift_y(&mut out[first..], -lift);
        }
    }

    // ---- input --------------------------------------------------------------------------

    /// Deepest interactive node under the point, honouring clips (scroll lists).
    pub fn hit_test(&self, x: f32, y: f32) -> Option<Id> {
        self.node(self.root)
            .rect
            .contains(x, y)
            .then(|| self.hit(self.root, x, y))
            .flatten()
    }

    fn hit(&self, id: Id, x: f32, y: f32) -> Option<Id> {
        let n = self.node(id);
        if n.vis.clip && !n.rect.contains_rounded(x, y, n.vis.radii) {
            return None;
        }
        for c in n.children.iter().rev() {
            if let Some(h) = self.hit(*c, x, y) {
                return Some(h);
            }
        }
        (n.vis.interactive && n.rect.contains(x, y)).then_some(id)
    }

    fn scroll_target(&self, id: Id, x: f32, y: f32) -> Option<Id> {
        let n = self.node(id);
        if n.vis.clip && !n.rect.contains_rounded(x, y, n.vis.radii) {
            return None;
        }
        for c in n.children.iter().rev() {
            if let Some(h) = self.scroll_target(*c, x, y) {
                return Some(h);
            }
        }
        (matches!(n.kind, Kind::Scroll { .. }) && n.rect.contains(x, y)).then_some(id)
    }

    fn set_hover(&mut self, h: Option<Id>, ev: &mut Vec<Event>) {
        if h == self.hover {
            return;
        }
        if let Some(o) = self.hover {
            if let Some(n) = self.nodes[o.0 as usize].as_mut() {
                n.hovered = false;
            }
        }
        if let Some(n) = h {
            self.node_mut(n).hovered = true;
        }
        self.hover = h;
        self.paint_dirty = true;
        ev.push(Event::HoverChanged(h));
    }

    pub fn hovered(&self) -> Option<Id> {
        self.hover
    }

    fn refresh_hover(&mut self) {
        if self.drag.is_none() {
            let h = self.hit_test(self.pointer.0, self.pointer.1);
            self.set_hover(h, &mut Vec::new());
        }
    }

    pub fn pointer_move(&mut self, x: f32, y: f32) -> Vec<Event> {
        self.layout();
        self.pointer = (x, y);
        let mut ev = vec![];
        if let Some(d) = self.drag {
            self.slider_drag(d, x, &mut ev);
            return ev;
        }
        let h = self.hit_test(x, y);
        self.set_hover(h, &mut ev);
        ev
    }

    pub fn pointer_leave(&mut self) -> Vec<Event> {
        self.pointer = (-1.0, -1.0);
        let mut ev = vec![];
        self.set_hover(None, &mut ev);
        ev
    }

    fn slider_drag(&mut self, id: Id, x: f32, ev: &mut Vec<Event>) {
        let rect = self.node(id).rect;
        if let Kind::Slider {
            min,
            max,
            step,
            value,
            pivot,
            look,
        } = &mut self.node_mut(id).kind
        {
            let span = (rect.w - look.knob).max(1.0);
            let t = ((x - rect.x - look.knob * 0.5) / span).clamp(0.0, 1.0);
            let value_fraction = pivot.map_or(t, |(from, to)| remap_slider_fraction(t, to, from));
            let mut v = *min + value_fraction * (*max - *min);
            if *step > 0.0 && t > 0.0 && t < 1.0 {
                v = (*min + ((v - *min) / *step).round() * *step).clamp(*min, *max);
            }
            if v != *value {
                *value = v;
                ev.push(Event::SliderChanged(id, v));
                self.paint_dirty = true;
            }
        }
    }

    pub fn pointer_down(&mut self) -> Vec<Event> {
        self.layout();
        let mut ev = vec![];
        if self.pressed.is_some() {
            return ev;
        }
        let (x, y) = self.pointer;
        let h = self.hit_test(x, y);
        self.set_hover(h, &mut ev);
        if let Some(id) = h {
            self.node_mut(id).pressed = true;
            self.pressed = Some(id);
            self.paint_dirty = true;
            if matches!(self.node(id).kind, Kind::Slider { .. }) {
                self.drag = Some(id);
                self.slider_drag(id, x, &mut ev);
            }
        }
        ev
    }

    pub fn pointer_up(&mut self) -> Vec<Event> {
        self.layout();
        let mut ev = vec![];
        self.drag = None;
        if let Some(id) = self.pressed.take() {
            if let Some(n) = self.nodes[id.0 as usize].as_mut() {
                n.pressed = false;
            }
            self.paint_dirty = true;
            let (x, y) = self.pointer;
            if self.hit_test(x, y) == Some(id) {
                if let Kind::Switch { on, .. } = &mut self.node_mut(id).kind {
                    *on = !*on;
                    let v = *on;
                    ev.push(Event::Toggled(id, v));
                }
                if !matches!(self.node(id).kind, Kind::Slider { .. }) {
                    ev.push(Event::Click(id));
                }
            }
        }
        let hover = self.hit_test(self.pointer.0, self.pointer.1);
        self.set_hover(hover, &mut ev);
        ev
    }

    /// Mouse wheel / thumbstick scroll at the current pointer position (px, positive = down).
    pub fn scroll(&mut self, dy: f32) -> bool {
        self.layout();
        let (x, y) = self.pointer;
        if let Some(s) = self.scroll_target(self.root, x, y) {
            let o = self.scroll_offset(s);
            self.set_scroll(s, o + dy);
            return self.scroll_offset(s) != o;
        }
        false
    }
}

fn paint_graph(rect: Rect, values: &[f32], capacity: usize, color: Rgba, out: &mut Vec<Primitive>) {
    const LINE: f32 = 2.0;
    const COLUMN: f32 = 3.0;
    let values = &values[values.len().saturating_sub(capacity)..];
    if values.len() < 2 || rect.w <= 0.0 || rect.h <= LINE {
        return;
    }
    let step = rect.w / (capacity - 1) as f32;
    let left = rect.right() - step * (values.len() - 1) as f32;
    let y = |v: f32| rect.bottom() - LINE * 0.5 - v.clamp(0.0, 1.0) * (rect.h - LINE);
    // The area under the line, in narrow columns.
    let columns = ((rect.right() - left) / COLUMN).ceil().max(1.0) as usize;
    let width = (rect.right() - left) / columns as f32;
    for c in 0..columns {
        let x = c as f32 * width;
        let at = (x + width * 0.5) / step;
        let i = (at as usize).min(values.len() - 2);
        let top = y(values[i] + (values[i + 1] - values[i]) * (at - i as f32));
        out.push(Primitive::Rect {
            rect: Rect::new(left + x, top, width, rect.bottom() - top),
            radii: Radii::default(),
            fill: Fill::Solid(color.with_alpha(0.12)),
            border: None,
            shadow: None,
        });
    }
    for (i, pair) in values.windows(2).enumerate() {
        let x = left + step * i as f32;
        out.push(Primitive::Line {
            from: [x, y(pair[0])],
            to: [x + step, y(pair[1])],
            width: LINE,
            color,
        });
    }
}

fn fade_fill(mut fill: Fill, amount: f32) -> Fill {
    match &mut fill {
        Fill::Solid(color) => *color = color.with_alpha(amount),
        Fill::Linear { stops, .. } | Fill::Radial { stops, .. } => {
            for stop in stops {
                stop.color = stop.color.with_alpha(amount);
            }
        }
        Fill::None => {}
    }
    fill
}

/// Shorten to `n` characters with an ellipsis (FEATURES 3.9 / 8.4 style).
pub fn shorten(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut o: String = s.chars().take(n).collect();
        o.push('…');
        o
    }
}

/// Re-exports so apps can write alignment and gap values without importing taffy.
pub use taffy::AlignItems as AlignItemsReexport;
pub type GapSize = taffy::Size<taffy::LengthPercentage>;
pub fn gap_size(g: f32) -> GapSize {
    Size {
        width: lp(g),
        height: lp(g),
    }
}
