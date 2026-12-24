use super::*;
use crate::files::object::DOTS_RADIUS_EM;
use crate::files::Files;
use crate::input::hints::{Hints, LONGEST};
use crate::legend::{Model, Pad};
use std::sync::OnceLock;
use halcyon_proto::display::DisplayList;
use halcyon_ui::Fonts;

const PADS: [&str; 9] = ["index", "touch", "generic", "simple", "steamvr:knuckles", "steamvr:oculus_touch", "steamvr:vive_controller", "steamvr:holographic_controller", "steamvr:other"];

/// What a hand gets to see, asked in the order of the frame loop (app.rs).
fn told(hand: usize, files: Option<&Files>, behind: impl FnOnce(&mut Hints)) -> Vec<Hint> {
    let voice = crate::input::voice::VoiceCtl::fake("");
    let mut out = Hints::default();
    crate::screenshot::Hold::hints(true, &mut out);
    if let Some(f) = files {
        f.hints(hand, false, &mut out);
    }
    behind(&mut out);
    voice.hints(hand, true, &mut out);
    crate::input::gestures::space_hints(hand, false, &mut out);
    out.list().to_vec()
}

fn on_window(out: &mut Hints) {
    use crate::panels::window_grab::{WindowGrab, tests::panel};
    WindowGrab::hints(&panel("a", halcyon_proto::windows::WindowInstance::Tile, Default::default()), out);
    crate::input::pointer::hints(1, true, out);
}

/// Both hands in the usual places, as whatever handles the input there says it. The left one is
/// idle, except in the last one.
fn contexts() -> &'static [(&'static str, [Vec<Hint>; 2])] {
    static ALL: OnceLock<Vec<(&str, [Vec<Hint>; 2])>> = OnceLock::new();
    ALL.get_or_init(|| {
        let idle = || told(0, None, |_| {});
        let mut all = vec![("nothing", [vec![], vec![]]), ("idle", [idle(), told(1, None, |_| {})]), ("window", [idle(), told(1, None, on_window)])];
        let mut add = |what, files: &Files| all.push((what, [idle(), told(1, Some(files), |_| {})]));
        crate::files::tests::scenes(&mut add);
        crate::files::playing::tests::scene(|f| add("held playing video", f));
        crate::files::gun::tests::scene(|f| add("locked gun", f));
        crate::files::crop::tests::scene(|f| add("crop corner", f));
        let busy = |hand| {
            let mut voice = crate::input::voice::VoiceCtl::fake("");
            voice.begin(crate::input::voice::Job::new(crate::input::voice::Mode::Dictate, crate::input::voice::Target::Nothing, None, 0, String::new()));
            let mut out = Hints::default();
            voice.hints(hand, true, &mut out);
            on_window(&mut out);
            out.list().to_vec()
        };
        all.push(("dictation", [busy(0), busy(1)]));
        all
    })
}

fn side(pad: Pad, hints: &[Hint]) -> Side {
    Side { pad, hints: hints.to_vec(), down: 0 }
}

/// Every way of every button at once, with the widest texts.
fn worst(pad: Pad) -> Side {
    use Way::*;
    let mut hints = Vec::new();
    for button in BUTTONS {
        let ways: &[Way] = if button == Button::Stick { &[Up, Down, HoldDown, Left, Right, UpDown, LeftRight] } else { &[Press, Hold, DoubleHold, Release] };
        hints.extend(ways.iter().map(|&way| Hint { button, way, text: "W".repeat(LONGEST).into() }));
    }
    Side { pad, hints, down: 0b111111 }
}

fn everything() -> Vec<(String, [Side; 2])> {
    let mut all = Vec::new();
    for name in PADS {
        let pad = Pad::named(name).unwrap();
        for (what, [left, right]) in contexts() {
            all.push((format!("{name}, {what}"), [side(pad, left), side(pad, right)]));
        }
        all.push((format!("{name}, everything"), [worst(pad), worst(pad)]));
    }
    all
}

/// The room a mark takes.
fn mark_box(way: Way, at: Vec2) -> Rect {
    let mut prims = Vec::new();
    mark(way, at, INK, &mut prims);
    let boxes = prims.iter().map(|p| match p {
        Primitive::Line { from, to, width, .. } => {
            let (a, b, r) = (Vec2::from(*from), Vec2::from(*to), Vec2::splat(width * 0.5));
            (a.min(b) - r, a.max(b) + r)
        }
        Primitive::Rect { rect, .. } => (Vec2::new(rect.x, rect.y), Vec2::new(rect.right(), rect.bottom())),
        other => panic!("{other:?}"),
    });
    let (lo, hi) = boxes.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap();
    Rect::new(lo.x, lo.y, hi.x - lo.x, hi.y - lo.y)
}

/// Where the texts of the key and the marks before them are, from what is drawn.
fn key(look: &mut Look) -> Rect {
    let mut out = Vec::new();
    look.legend(&Default::default(), Vec2::ZERO, &mut out);
    let y = SIZE.y - KEYS;
    let runs: Vec<_> = out.iter().filter_map(|p| if let Primitive::Text(r) = p { Some(r) } else { None }).filter(|r| (r.origin[1] - y).abs() < KEY).collect();
    let from = runs.iter().map(|r| r.origin[0]).fold(f32::MAX, f32::min) - 14.0;
    let to = runs.iter().map(|r| r.origin[0]).fold(0.0, f32::max) + look.width("let go", KEY, 500);
    Rect::new(from, y - KEY * 0.6, to - from, KEY * 1.2)
}

fn apart(a: Rect, b: Rect, by: f32) -> bool {
    a.right() + by <= b.x || b.right() + by <= a.x || a.bottom() + by <= b.y || b.bottom() + by <= a.y
}

fn crosses(a: [Vec2; 2], b: [Vec2; 2]) -> bool {
    let turn = |p: Vec2, q: Vec2, r: Vec2| (q - p).perp_dot(r - p);
    let reach = |l: [Vec2; 2]| (l[0].min(l[1]), l[0].max(l[1]));
    let (a_, b_) = (reach(a), reach(b));
    // Lines on one line, but apart, don't.
    a_.0.cmple(b_.1).all() && b_.0.cmple(a_.1).all() && turn(a[0], a[1], b[0]) * turn(a[0], a[1], b[1]) <= 0.0 && turn(b[0], b[1], a[0]) * turn(b[0], b[1], a[1]) <= 0.0
}

/// Whether a line comes closer to a box than `by`; it is looked at in small steps.
fn meets(line: [Vec2; 2], r: Rect, by: f32) -> bool {
    let steps = (line[0].distance(line[1]) * 2.0).ceil().max(1.0);
    (0..=steps as usize).map(|i| line[0].lerp(line[1], i as f32 / steps)).any(|p| {
        let near = p.clamp(Vec2::new(r.x, r.y), Vec2::new(r.right(), r.bottom()));
        near.distance(p) < by
    })
}

#[test]
fn nothing_overlaps_or_crosses_and_all_of_it_is_on_the_panel() {
    let mut look = Look::new();
    let dots = {
        let r = DOTS_RADIUS_EM * 10.0;
        Rect::new(SIZE.x - r, SIZE.y - 35.0 - r, 2.0 * r, 2.0 * r)
    };
    let key = key(&mut look);
    for (what, sheet) in everything() {
        let (mut boxes, mut lines, mut controls) = (vec![("dots".to_owned(), dots), ("key".to_owned(), key)], Vec::new(), Vec::new());
        for (hand, side) in sheet.iter().enumerate() {
            let plan = look.plan(side, hand, Vec2::ZERO);
            let (half, up) = pads::arc();
            boxes.push((format!("drawing {hand}"), Rect::new(plan.dial.x - pads::DIAL, plan.dial.y - up - half.y, 2.0 * pads::DIAL, 2.0 * (up + half.y))));
            boxes.extend(plan.names.iter().map(|n| (format!("name {hand} {:?}", n.0), n.1)));
            boxes.extend(plan.texts.iter().map(|t| (format!("text {hand} {}", t.0), t.1)));
            boxes.extend(plan.marks.iter().flatten().map(|m| (format!("mark {hand} {:?}", m.0), mark_box(m.0, m.1))));
            controls.extend(plan.controls.iter().map(|c| ((hand, c.0), c.1)));
            for (part, lead) in &plan.leads {
                lines.extend(lead.windows(2).map(|p| ((hand, *part), [p[0], p[1]])));
            }
            // The texts are in the order of the buttons, and as many lines as each of them keeps fit.
            assert_eq!(plan.rows.len(), side.pad.parts().len());
            for (now, next) in plan.rows.iter().zip(&plan.rows[1..]) {
                assert!(next.1 - now.1 >= side.pad.lines(now.0) as f32 * LINE - 0.01, "{what}");
            }
            let spots: Vec<f32> = plan.controls.iter().map(|c| c.1.y + c.1.h * 0.5).collect();
            assert!(spots.is_sorted(), "{what}: {spots:?}");
            // They bend at one angle, twice or not at all.
            for (part, lead) in &plan.leads {
                assert!(matches!(lead.len(), 2 | 4), "{what}: {part:?}");
                assert!(lead.windows(2).all(|p| { let d = (p[1] - p[0]).abs(); d.y < 0.11 || (d.y / d.x - SLOPE).abs() < 0.01 }), "{what}: {part:?} {lead:?}");
            }
        }
        for (i, (name, r)) in boxes.iter().enumerate() {
            for (other, o) in &boxes[..i] {
                assert!(apart(*r, *o, 0.5), "{what}: {name} {r:?} is on {other} {o:?}");
            }
            assert!(name == "dots" || (r.x > 6.0 && r.y > 6.0 && r.right() < SIZE.x - 6.0 && r.bottom() < SIZE.y - 6.0), "{what}: {name} {r:?}");
        }
        for (i, (part, r)) in controls.iter().enumerate() {
            for (other, o) in &controls[..i] {
                // Boxes around round ones may touch where the round ones don't.
                let centers = |r: &Rect| Vec2::new(r.x + r.w * 0.5, r.y + r.h * 0.5);
                let round = r.w == r.h && o.w == o.h;
                assert!(if round { centers(r).distance(centers(o)) > (r.w + o.w) * 0.5 + 1.0 } else { apart(*r, *o, 1.0) }, "{what}: {part:?} {other:?}");
            }
        }
        for (i, (part, line)) in lines.iter().enumerate() {
            for (other, o) in &lines[..i] {
                assert!(part == other || !crosses(*line, *o), "{what}: the lines of {part:?} and {other:?} cross");
            }
            for (name, r) in boxes.iter().filter(|b| !b.0.starts_with("drawing")) {
                assert!(!meets(*line, *r, 2.0), "{what}: the line of {part:?} runs into {name}");
            }
            for (other, r) in controls.iter().filter(|c| c.0 != *part) {
                let centre = Vec2::new(r.x + r.w * 0.5, r.y + r.h * 0.5);
                let hit = if r.w == r.h { meets(*line, Rect::new(centre.x, centre.y, 0.0, 0.0), r.w * 0.5 + 2.0) } else { meets(*line, *r, 2.0) };
                assert!(!hit, "{what}: the line of {part:?} runs over {other:?}");
            }
        }
    }
}

#[test]
fn every_dial_holds_its_buttons_and_the_arcs_are_where_their_boxes_are() {
    for name in PADS {
        let pad = Pad::named(name).unwrap();
        for part in pad.parts() {
            match pads::round(pad, *part) {
                Some((at, r)) => assert!(at.length() + r < pads::DIAL, "{name} {part:?}"),
                None => assert!(matches!(part, Part::Trigger | Part::Grip)),
            }
        }
    }
    let (half, up) = pads::arc();
    assert!(up - half.y < pads::DIAL && up + half.y > pads::DIAL && half.max_element() < pads::HALF);
    for part in [Part::Trigger, Part::Grip] {
        for band in [Band::All, Band::Idle, Band::Active] {
            assert!(super::super::icon_svg(&pads::id(part, band)).is_some());
        }
    }
    assert!(pads::svg("trigger-up").is_none() && pads::svg("other").is_none());
}

#[test]
fn the_usual_texts_are_not_cut_and_what_has_no_room_is_counted() {
    let mut look = Look::new();
    for h in contexts().iter().flat_map(|c| c.1.iter().flatten()) {
        assert!(look.width(&h.text, TEXT, 600) < ROOM, "{}", h.text);
    }
    for name in PADS {
        let side = worst(Pad::named(name).unwrap());
        let shown = |hand: usize| side.hints.iter().filter(|h| side.pad.part(hand, h.button).is_some()).count();
        for hand in [0, 1] {
            let plan = look.plan(&side, hand, Vec2::ZERO);
            let more: usize = plan.texts.iter().filter_map(|t| t.0.strip_prefix('+')?.trim_end_matches(" more").parse::<usize>().ok()).sum();
            assert_eq!(plan.marks.iter().flatten().count() + more, shown(hand), "{name}");
        }
    }
}

#[test]
fn nothing_moves_whatever_the_buttons_do() {
    let mut look = Look::new();
    for name in PADS {
        let pad = Pad::named(name).unwrap();
        for hand in [0, 1] {
            let usual = contexts().iter().map(|(_, both)| side(pad, &both[hand]));
            let mut places = usual.chain([worst(pad)]).map(|side| look.plan(&side, hand, Vec2::ZERO)).map(|p| (p.controls, p.names, p.rows));
            let first = places.next().unwrap();
            assert!(places.all(|p| p == first), "{name}");
        }
    }
}

#[test]
fn the_panel_is_a_valid_list() {
    let (mut look, hash) = (Look::new(), Fonts::embedded().table_info().hash);
    for (what, sheet) in everything() {
        crate::panels::module_panels::validate(&list(&mut look, sheet, hash), hash).unwrap_or_else(|e| panic!("{what}: {e:?}"));
    }
}

fn list(look: &mut Look, sheet: [Side; 2], hash: u64) -> DisplayList {
    let mut list = DisplayList::new(SIZE.to_array(), 2.0);
    look.legend(&Arc::new(sheet), Vec2::ZERO, &mut list.prims);
    list.font_table_hash = Some(hash);
    list
}

/// Pressed buttons, and as much as there can be with real texts.
fn told_by_hand(pad: Pad) -> [(&'static str, [Side; 2]); 2] {
    use Button::*;
    use Way::*;
    let side = |down: &[Button], hints: &[(Button, Way, &'static str)]| Side {
        pad,
        hints: hints.iter().map(|&(button, way, text)| Hint::new(button, way, text)).collect(),
        down: down.iter().fold(0, |d, b| d | 1 << *b as u8),
    };
    let full = [
        (Trigger, Press, "Close settings"), (Trigger, Hold, "Drag corner"), (Stick, Up, "Further"), (Stick, Down, "Closer"), (Stick, HoldDown, "Drag to move"),
        (Stick, Left, "Copy instead"), (Stick, Right, "Move instead"), (B, Press, "Right-click"), (B, Hold, "Dictate"), (B, DoubleHold, "Move space"),
        (A, Press, "Cut the line"), (A, Hold, "Close settings"), (Menu, Press, "Hide"), (Menu, Hold, "Screenshot"), (Grip, Release, "Add to folder"),
    ];
    [
        ("pressed", [
            side(&[B, Stick], &[(B, Release, "Stop moving"), (Menu, Press, "Hide"), (Menu, Hold, "Screenshot"), (Stick, UpDown, "Scroll")]),
            side(&[Trigger, A], &[(Trigger, Release, "Add to folder"), (B, Hold, "Dictate"), (B, DoubleHold, "Ask agent"), (A, Release, "Drop"), (Grip, Press, "Grab"), (Stick, UpDown, "Scroll")]),
        ]),
        ("full", [side(&[Grip], &full), side(&[Grip, Menu], &full)]),
    ]
}

/// To look at the legend straight on, in its full size, without a headset:
/// `HALCYON_LEGEND_OUT=DIR cargo test -p halcyon-host legend_pictures -- --ignored`
#[test]
#[ignore = "needs a GPU and writes pictures"]
fn legend_pictures() {
    use halcyon_ui::render::{GlassView, HeadlessGpu, ImageData, ImageSource, Renderer};
    struct Icons;
    impl ImageSource for Icons {
        fn load(&mut self, id: &str) -> Option<ImageData> {
            super::super::icon_svg(id).map(|s| ImageData::Svg(s.into_bytes()))
        }
    }
    let dir = std::path::PathBuf::from(std::env::var_os("HALCYON_LEGEND_OUT").expect("HALCYON_LEGEND_OUT"));
    let (mut look, hash) = (Look::new(), Fonts::embedded().table_info().hash);
    for (name, model) in [("index", Model::Index), ("touch", Model::Touch), ("wand", Model::Wand), ("generic", Model::Generic), ("simple", Model::Generic)] {
        let pad = Pad::named(if name == "wand" { "steamvr:vive_controller" } else { name }).unwrap();
        assert_eq!(pad.model, model);
        for (what, [left, right]) in contexts() {
            let mut sheet = [side(pad, left), side(pad, right)];
            sheet[1].down = if *what == "window" { 1 << Button::Trigger as u8 } else { 0 };
            picture(&list(&mut look, sheet, hash), Icons, &dir.join(format!("{name}-{}.png", what.replace(' ', "-"))));
        }
        picture(&list(&mut look, [worst(pad), worst(pad)], hash), Icons, &dir.join(format!("{name}-everything.png")));
        for (what, sheet) in told_by_hand(pad) {
            picture(&list(&mut look, sheet, hash), Icons, &dir.join(format!("{name}-{what}.png")));
        }
    }

    fn picture(dl: &DisplayList, icons: Icons, path: &std::path::Path) {
        let gpu = HeadlessGpu::new().unwrap();
        // The device outlives the renderer, and nothing else uses its queue.
        let mut r = unsafe { Renderer::new(gpu.ctx.clone(), Fonts::embedded().blobs().to_vec(), Box::new(icons)) }.unwrap();
        let env = r.neutral_environment();
        let (w, h) = Renderer::target_size(dl);
        let mut target = r.create_target(w, h).unwrap();
        r.render(dl, &mut target, env, GlassView::default()).unwrap();
        let pixels = r.read_target(&mut target).unwrap();
        let mut png = png::Encoder::new(std::fs::File::create(path).unwrap(), w, h);
        png.set_color(png::ColorType::Rgba);
        png.write_header().unwrap().write_image_data(&pixels).unwrap();
    }
}
