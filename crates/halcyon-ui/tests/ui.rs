use halcyon_ui::display::*;
use halcyon_ui::*;

fn ui(size: PanelSize) -> Ui {
    Ui::new(
        Theme::default(),
        Fonts::new(vec![
            include_bytes!("../fonts/AdwaitaSans-Regular.ttf").to_vec(),
        ]),
        size,
    )
}

fn button(ui: &mut Ui, parent: Id, w: f32, h: f32) -> Id {
    ui.button(parent, Div::new().size(w, h).radius(8.0))
}

#[test]
fn flex_layout_row_gap_padding() {
    let mut ui = ui(PanelSize::Fixed(400.0, 100.0));
    let root = ui.root();
    let row = ui.add(root, Div::new().row().gap(10.0).pad(5.0).w(400.0).h(100.0));
    let a = ui.add(row, Div::new().size(50.0, 20.0));
    let b = ui.add(row, Div::new().size(60.0, 20.0));
    let c = ui.add(row, Div::new().grow(1.0).h(20.0));
    ui.layout();
    assert_eq!(ui.rect(a), Rect::new(5.0, 5.0, 50.0, 20.0));
    assert_eq!(ui.rect(b).x, 65.0);
    assert_eq!(ui.rect(c).x, 135.0);
    assert_eq!(ui.rect(c).w, 400.0 - 5.0 - 135.0);
}

#[test]
fn fit_panel_grows_with_content() {
    let mut ui = ui(PanelSize::Fit);
    let root = ui.root();
    let row = ui.add(root, Div::new().row().gap(7.0).pad_xy(14.0, 0.0));
    ui.add(row, Div::new().size(76.0, 76.0));
    ui.layout();
    assert_eq!(ui.panel_size(), [104.0, 76.0]);
    ui.add(row, Div::new().size(76.0, 76.0));
    ui.layout();
    assert_eq!(ui.panel_size(), [187.0, 76.0]);
}

#[test]
fn label_measures_and_shapes() {
    let mut ui = ui(PanelSize::Fit);
    let root = ui.root();
    let l = ui.label(root, "21:47", "clock");
    ui.layout();
    let r = ui.rect(l);
    assert!(r.w > 40.0 && r.w < 120.0, "{r:?}");
    assert_eq!(r.h, (28.0f32 * 1.25).round());
    let dl = ui.update().unwrap();
    let runs: Vec<_> = dl
        .prims
        .iter()
        .filter(|p| matches!(p, Primitive::Text(_)))
        .collect();
    assert_eq!(runs.len(), 1);
    if let Primitive::Text(t) = runs[0] {
        assert_eq!(t.glyphs.len(), 5);
        assert_eq!(t.weight, 600);
    }
}

#[cfg(feature = "embed-font")]
#[test]
fn english_ui_shapes_japanese_names_with_the_shared_fallback() {
    let mut ui = Ui::new(Theme::default(), Fonts::embedded(), PanelSize::Fit);
    let name = "Notes_日本語のカタカナ.txt";
    ui.label(ui.root(), name, "card_row");
    let list = ui.update().unwrap();
    assert_eq!(list.font_table_hash, Some(Fonts::embedded().table_info().hash));
    let runs: Vec<_> = list.prims.iter().filter_map(|primitive| match primitive {
        Primitive::Text(run) => Some(run),
        _ => None,
    }).collect();
    assert!(runs.iter().any(|run| run.font == FontId(0)));
    assert!(runs.iter().any(|run| run.font == FontId(1)));
    let glyphs: Vec<_> = runs.iter().flat_map(|run| &run.glyphs).collect();
    assert_eq!(glyphs.len(), name.chars().count());
    assert!(glyphs.iter().all(|glyph| glyph.id != 0), "missing glyph in {name}");
}

#[test]
fn tabular_digits_have_equal_advance() {
    let mut ui = ui(PanelSize::Fit);
    let root = ui.root();
    let a = ui.label(root, "1111", "clock");
    let b = ui.label(root, "0000", "clock");
    ui.layout();
    assert_eq!(ui.rect(a).w, ui.rect(b).w);
}

#[test]
fn hit_testing_and_clicks() {
    let mut ui = ui(PanelSize::Fixed(300.0, 100.0));
    let root = ui.root();
    let row = ui.add(root, Div::new().row().gap(10.0));
    let a = button(&mut ui, row, 50.0, 50.0);
    let b = button(&mut ui, row, 50.0, 50.0);
    ui.layout();
    assert_eq!(ui.hit_test(10.0, 10.0), Some(a));
    assert_eq!(ui.hit_test(70.0, 10.0), Some(b));
    assert_eq!(ui.hit_test(55.0, 10.0), None); // in the gap
    ui.pointer_move(70.0, 10.0);
    assert_eq!(ui.hovered(), Some(b));
    ui.pointer_down();
    let ev = ui.pointer_up();
    assert_eq!(ev, vec![Event::Click(b)]);
    // press on a, release elsewhere: no click
    ui.pointer_move(10.0, 10.0);
    ui.pointer_down();
    ui.pointer_move(70.0, 10.0);
    assert!(ui.pointer_up().is_empty());
}

#[test]
fn switch_toggles_and_slider_drags() {
    let mut ui = ui(PanelSize::Fixed(400.0, 100.0));
    let root = ui.root();
    let col = ui.add(root, Div::new().col().gap(10.0).w(400.0));
    let sw = ui.switch(col, false);
    let sl = ui.slider(col, 0.0, 100.0, 3.0, 0.0);
    ui.layout();
    let r = ui.rect(sw);
    ui.pointer_move(r.x + 5.0, r.y + 5.0);
    ui.pointer_down();
    let ev = ui.pointer_up();
    assert!(ev.contains(&Event::Toggled(sw, true)));
    assert!(ui.switch_value(sw));
    let s = ui.rect(sl);
    ui.pointer_move(s.x + s.w * 0.5, s.y + s.h * 0.5);
    let ev = ui.pointer_down();
    assert!(matches!(ev.last(), Some(Event::SliderChanged(_, v)) if (*v - 50.0).abs() <= 1.0));
    ui.pointer_move(s.right() + 100.0, s.y);
    assert_eq!(ui.slider_value(sl), 100.0);
    ui.pointer_up();
}

#[test]
fn scroll_list_clips_hits_and_scrolls() {
    let mut ui = ui(PanelSize::Fixed(300.0, 300.0));
    let root = ui.root();
    let (scroll, content) = ui.scroll_list(root, Div::new().w(300.0).h(100.0));
    let mut rows = vec![];
    for _ in 0..10 {
        let r = ui.button(content, Div::new().w_pct(1.0).h(40.0));
        rows.push(r);
    }
    ui.layout();
    assert_eq!(ui.hit_test(10.0, 10.0), Some(rows[0]));
    assert_eq!(ui.hit_test(10.0, 150.0), None, "row 3 is clipped away");
    ui.pointer_move(10.0, 10.0);
    let layouts = ui.layout_passes;
    assert!(ui.scroll(80.0));
    assert_eq!(ui.layout_passes, layouts);
    assert_eq!(ui.scroll_offset(scroll), 80.0);
    assert_eq!(ui.hit_test(10.0, 10.0), Some(rows[2]));
    ui.scroll(10_000.0);
    assert_eq!(ui.scroll_offset(scroll), 400.0 - 100.0);
}

#[test]
fn grid_places_cells() {
    let mut ui = ui(PanelSize::Fixed(500.0, 500.0));
    let root = ui.root();
    let g = ui.add(root, Div::new().grid(3, 100.0, 80.0, 10.0));
    let cells: Vec<_> = (0..4).map(|_| ui.add(g, Div::new())).collect();
    ui.layout();
    assert_eq!(ui.rect(cells[1]), Rect::new(110.0, 0.0, 100.0, 80.0));
    assert_eq!(ui.rect(cells[3]), Rect::new(0.0, 90.0, 100.0, 80.0));
}

#[test]
fn dirty_tracking_skips_unchanged_frames() {
    let mut ui = ui(PanelSize::Fixed(300.0, 100.0));
    let root = ui.root();
    let l = ui.label(root, "hello", "body");
    let b = button(&mut ui, root, 60.0, 30.0);
    assert!(ui.update().is_some());
    assert!(ui.update().is_none());
    assert_eq!((ui.layout_passes, ui.paint_passes), (1, 1));
    // same text: nothing happens
    ui.set_text(l, "hello");
    assert!(ui.update().is_none());
    assert_eq!(ui.paint_passes, 1);
    // new text: relayout + new list
    ui.set_text(l, "world");
    assert!(ui.update().is_some());
    assert_eq!(ui.layout_passes, 2);
    // hover changes paint but not layout
    let r = ui.rect(b);
    ui.pointer_move(r.x + 2.0, r.y + 2.0);
    assert!(ui.update().is_some());
    assert_eq!(ui.layout_passes, 2);
    // moving within the same node: no change
    ui.pointer_move(r.x + 4.0, r.y + 4.0);
    assert!(ui.update().is_none());
    ui.pointer_leave();
    assert!(ui.update().is_some());
    assert!(ui.update().is_none());
}

#[test]
fn display_list_round_trips_through_postcard() {
    let mut ui = ui(PanelSize::Fixed(200.0, 80.0));
    let root = ui.root();
    let g = ui.theme().glass("default", 0.5);
    let d = ui.add(root, Div::new().size(180.0, 60.0).glass(g).fill(ui_fill()));
    ui.label(d, "Hi", "title");
    let dl = ui.update().unwrap().clone();
    let bytes = halcyon_proto::encode(&dl).unwrap();
    let back: DisplayList = halcyon_proto::decode(&bytes).unwrap();
    assert_eq!(dl, back);
    assert_eq!(back.version, DISPLAY_LIST_VERSION);
}

fn ui_fill() -> Fill {
    Theme::default().fill("shown_glow")
}

#[test]
fn themes_parse_and_differ() {
    let dark = Theme::default();
    let light = Theme::default()
        .parse_over(halcyon_ui::theme::FROSTED_THEME_TOML)
        .unwrap();
    assert_ne!(dark.color("text"), light.color("text"));
    assert_ne!(dark.dim("radius.lg"), light.dim("radius.lg"));
    // tokens a theme omits fall back to the base
    assert_eq!(dark.dim("space.md"), light.dim("space.md"));
    assert_ne!(dark.dim("row.h"), light.dim("row.h"));
    // alias with alpha
    assert_eq!(
        dark.color("hover_fill").0[3],
        (255.0 * 0.08f32).round() as u8
    );
    // broken override is rejected, base unaffected
    assert!(Theme::default().parse_over("[colors]\nx = 3").is_err());
}

#[test]
fn nested_rounded_clips_and_pointer_leave() {
    let mut ui = ui(PanelSize::Fixed(60.0, 60.0));
    let root = ui.root();
    let outer = ui.add(
        root,
        Div::new()
            .size(60.0, 60.0)
            .radii([25.0, 0.0, 0.0, 0.0])
            .clip(),
    );
    let inner = ui.add(
        outer,
        Div::new()
            .abs(Some(3.0), Some(3.0), None, None)
            .size(50.0, 50.0)
            .radii([0.0, 0.0, 20.0, 0.0])
            .clip(),
    );
    let hit = button(&mut ui, inner, 50.0, 50.0);
    ui.layout();
    assert_eq!(ui.hit_test(4.0, 4.0), None);
    assert_eq!(ui.hit_test(52.0, 52.0), None);
    assert_eq!(ui.hit_test(52.0, 4.0), Some(hit));
    ui.pointer_move(28.0, 28.0);
    ui.pointer_down();
    ui.pointer_leave();
    assert!(ui.pointer_up().is_empty());
}

#[test]
fn reload_rebinds_gradient_aliases_and_keeps_the_last_good_theme() {
    let mut ui = ui(PanelSize::Fit);
    let src = "[colors]\nglow = '#013456'";
    let Fill::Radial { stops, .. } = ui.fill("shown_glow") else {
        panic!("expected glow")
    };
    assert_ne!(stops[0].color, Rgba::new(1, 52, 86, 255));
    assert!(ui.reload_theme(src).unwrap());
    assert!(!ui.reload_theme(src).unwrap());
    let Fill::Radial { stops, .. } = ui.fill("shown_glow") else {
        panic!("expected glow")
    };
    assert_eq!(stops[0].color, Rgba::new(1, 52, 86, 255));
    assert!(ui.reload_theme("[colors]\nglow = '#éa'").is_err());
    assert_eq!(ui.color("glow"), stops[0].color);
}

#[test]
fn hover_motion_paints_until_the_theme_duration_elapses() {
    let mut ui = ui(PanelSize::Fixed(120.0, 60.0));
    let root = ui.root();
    button(&mut ui, root, 120.0, 60.0);
    assert!(ui.update().is_some());
    assert!(!ui.advance_motion(0.0));
    ui.pointer_move(10.0, 10.0);
    let duration = ui.dim("motion.hover_ms");
    assert!(ui.advance_motion(duration / 2.0));
    let half = ui.update().unwrap().clone();
    assert!(!ui.advance_motion(duration / 2.0));
    assert_ne!(&half, ui.update().unwrap());
    assert!(!ui.advance_motion(100.0));
    assert!(!ui.is_dirty());
}

#[test]
fn glass_follows_the_sky() {
    use halcyon_ui::theme::{DEFAULT_THEME_TOML, for_sky};
    let load = |src: &str, sky: &str| Theme::default().parse_over(&for_sky(src, sky).unwrap()).unwrap();
    let halcyon = load(DEFAULT_THEME_TOML, "afterglow");
    let violet = load(DEFAULT_THEME_TOML, "aurora");
    for preset in ["card", "patch_node"] {
        let (e, v) = (halcyon.glass(preset, 0.0).glow.unwrap(), violet.glass(preset, 0.0).glow.unwrap());
        assert!(e.color.0[0] > e.color.0[2], "{preset}: halcyon light is warm");
        assert!(v.color.0[2] > v.color.0[0], "{preset}: violet light is cool");
    }
    // Only the cards and keys change: the dock keeps its glass.
    assert_eq!(halcyon.glass("dock_disc", 0.0), Theme::default().glass("dock_disc", 0.0));
    assert!(Theme::default().glass("card", 0.0).glow.is_none());
    // A theme that says nothing about skies gets the built-in glass and keeps its own values...
    let custom = load("[dims]\nspace.md = 99\n", "afterglow");
    assert_eq!(custom.glass("card", 0.0), halcyon.glass("card", 0.0));
    assert_eq!(custom.dim("space.md"), 99.0);
    // ...one with its own card material wins, and its own sky table wins over that.
    let own = "[glass.card]\nglow = \"transparent\"\n[sky.aurora.glass.card]\nglow = \"#00FF00\"\n";
    assert!(load(own, "afterglow").glass("card", 0.0).glow.is_none());
    assert_eq!(load(own, "aurora").glass("card", 0.0).glow.unwrap().color.0, [0, 255, 0, 255]);
    assert!(for_sky("not toml [[[", "aurora").is_err());
}
