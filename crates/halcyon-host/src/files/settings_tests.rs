//! The list of a gizmo's settings, with a laser and with the stick of the hand that holds it.

use std::sync::mpsc;

use super::gizmo::{Ask, At, Board, Design, Maker, Say, Setting};
use super::menu::{Choice, MORE, PUT_AWAY, Picks};
use super::tests::{HAND, Rig, front};
use super::*;
use crate::input::hints::tests::of;

const ID: &str = "test.lamp";

/// A lamp with a mode, a colour that some modes decide themselves, and how bright it is.
struct Lamp {
    tx: mpsc::Sender<Say>,
    rx: mpsc::Receiver<Say>,
    set: [String; 3],
    heard: mpsc::Sender<Ask>,
}

fn choices(all: &[&str]) -> Vec<Choice> {
    all.iter().map(|c| Choice { id: c.to_lowercase(), label: (*c).into() }).collect()
}

impl Lamp {
    fn say(&self, object: u32) {
        let one = |id: &str, k: usize, all: &[&str]| Setting { id: id.into(), label: id.into(), choices: choices(all), picks: Picks { chosen: Some(self.set[k].clone()), ..Picks::default() }, ..Setting::default() };
        let mut mode = Setting { apart: true, ..one("Mode", 0, &["Read", "Party", "Broken"]) };
        mode.picks.dim.push("broken".into());
        let fixed = (self.set[0] == "party").then(|| "All".to_owned());
        let settings = vec![mode, Setting { fixed, ..one("Colour", 1, &["Red", "Green", "Blue"]) }, one("Light", 2, &["Low", "High"])];
        let _ = self.tx.send(Say::Board { object, board: Box::new(Board { title: "Lamp".into(), ready: true, settings, ..Board::default() }) });
    }
}

impl Maker for Lamp {
    fn designs(&self) -> Vec<Design> {
        vec![Design { id: ID.into(), label: "Lamp".into(), icon: "file:archive".into(), inputs: Vec::new(), output: false, run: Some("Switch on".into()), menu: Vec::new() }]
    }

    fn ask(&mut self, ask: Ask) {
        let _ = self.heard.send(ask.clone());
        match ask {
            Ask::Taken { object, .. } => self.say(object),
            Ask::Choose { object, option, choice } => {
                self.set[["Mode", "Colour", "Light"].iter().position(|o| *o == option).unwrap()] = choice;
                self.say(object);
            }
            _ => {}
        }
    }

    fn poll(&mut self) -> Option<Say> {
        self.rx.try_recv().ok()
    }
}

fn lamp() -> (Rig, mpsc::Receiver<Ask>, u32) {
    let mut r = Rig::new();
    let ((tx, rx), (heard, asks)) = (mpsc::channel(), mpsc::channel());
    r.files.add_maker(Box::new(Lamp { tx, rx, set: ["read", "red", "low"].map(String::from), heard }));
    let id = r.taken(ID, Vec3::new(0.0, 1.2, -1.0));
    r.until(|f| f.objects[&id].has_settings());
    (r, asks, id)
}

/// The selected row and choice of the list, or none if it isn't open.
fn at(r: &Rig) -> Option<(usize, Option<usize>)> {
    r.files.menu.as_ref().filter(|m| m.1.settings.is_some()).map(|m| (m.1.place.at, m.1.second.map(|s| s.at)))
}

fn values(r: &Rig, id: u32) -> Vec<String> {
    let Stuff::Gizmo(g) = &r.files.objects[&id].stuff else { panic!() };
    g.settings().iter().map(|s| s.value().to_owned()).collect()
}

fn chosen(asks: &mpsc::Receiver<Ask>) -> Vec<String> {
    asks.try_iter().filter_map(|a| if let Ask::Choose { option, choice, .. } = a { Some(format!("{option} {choice}")) } else { None }).collect()
}

fn held() -> (Rig, mpsc::Receiver<Ask>, u32) {
    let (mut r, asks, id) = lamp();
    r.files.point(1, front(r.body(id).pos), 9.0);
    assert!(r.files.grip_down(1, Some(HAND)));
    r.run(&[], 5);
    (r, asks, id)
}

fn flick(r: &mut Rig, way: (f32, f32)) {
    for stick in [way, (0.0, 0.0)] {
        assert!(r.files.stick(1, stick));
        r.run(&[], 1);
    }
}

const RIGHT: (f32, f32) = (1.0, 0.0);
const LEFT: (f32, f32) = (-1.0, 0.0);
const UP: (f32, f32) = (0.0, 1.0);
const DOWN: (f32, f32) = (0.0, -1.0);

#[test]
fn one_hand_sets_everything_with_its_stick() {
    let (mut r, asks, id) = held();
    flick(&mut r, RIGHT);
    assert_eq!(at(&r), Some((0, None)));
    flick(&mut r, DOWN);
    flick(&mut r, RIGHT);
    assert_eq!(at(&r), Some((1, Some(0))), "on what is chosen now");
    flick(&mut r, DOWN);
    flick(&mut r, LEFT);
    assert_eq!((at(&r), chosen(&asks)), (Some((1, None)), vec![]), "back without setting it");
    // With right, and with a press.
    flick(&mut r, RIGHT);
    flick(&mut r, DOWN);
    flick(&mut r, RIGHT);
    assert_eq!((at(&r), chosen(&asks)), (Some((1, None)), vec!["Colour green".to_owned()]), "the list stays");
    flick(&mut r, DOWN);
    r.files.press_held(1);
    flick(&mut r, DOWN);
    r.files.press_held(1);
    r.run(&[], 2);
    assert_eq!((values(&r, id), chosen(&asks)), (vec!["Read".to_owned(), "Green".into(), "High".into()], vec!["Light high".to_owned()]));
    // The same again is no change.
    r.files.press_held(1);
    r.files.press_held(1);
    assert_eq!((at(&r), chosen(&asks)), (Some((2, None)), vec![]));
    flick(&mut r, LEFT);
    assert!(r.files.menu.is_none());
    r.files.press_held(1);
    assert!(asks.try_iter().any(|a| matches!(a, Ask::Run { .. })), "a press runs it again");
}

#[test]
fn what_cannot_be_set_is_passed_over_and_refused() {
    let (mut r, asks, id) = held();
    flick(&mut r, RIGHT);
    flick(&mut r, RIGHT);
    flick(&mut r, DOWN);
    flick(&mut r, DOWN);
    r.files.feel.clear();
    r.files.press_held(1);
    assert_eq!((at(&r), chosen(&asks), r.files.feel.clone()), (Some((0, Some(2))), vec![], vec![Feel::Refuse(1)]));
    flick(&mut r, UP);
    flick(&mut r, RIGHT);
    r.run(&[], 2);
    assert_eq!(values(&r, id)[1], "All");
    flick(&mut r, DOWN);
    assert_eq!(at(&r), Some((2, None)), "past the colour");
    flick(&mut r, UP);
    assert_eq!(at(&r), Some((0, None)));
}

#[test]
fn the_ordinary_menu_is_behind_the_last_row() {
    let (mut r, asks, id) = held();
    flick(&mut r, RIGHT);
    for _ in 0..5 {
        flick(&mut r, DOWN);
    }
    assert_eq!(at(&r), Some((3, None)));
    let m = &r.files.menu.as_ref().unwrap().1;
    assert_eq!((m.items[3].id.as_str(), m.answers()), (MORE, 0));
    for press in [false, true] {
        if press { r.files.press_held(1) } else { flick(&mut r, RIGHT) }
        let m = &r.files.menu.as_ref().unwrap().1;
        assert_eq!((m.items[0].id.as_str(), m.settings.is_none(), m.from_settings), (PUT_AWAY, true, true));
        flick(&mut r, LEFT);
        assert_eq!(at(&r), Some((3, None)), "back to where it was opened");
    }
    r.files.press_held(1);
    r.files.press_held(1);
    r.run(&[], 60);
    assert!(!r.files.objects.contains_key(&id) && r.files.menu.is_none());
    assert_eq!(asks.try_iter().last(), Some(Ask::Gone { object: id }));
}

fn press(r: &mut Rig, second: bool, part: Option<usize>) {
    let to = r.files.aim_menu(0, second, part).unwrap();
    r.files.point(0, front(to), 9.0);
    assert!(r.files.press(0));
    r.files.frame(r.now, 0.0, [None; 2], None, None);
}

#[test]
fn a_laser_sets_everything_and_only_one_menu_is_open() {
    let (mut r, asks, id) = lamp();
    press(&mut r, true, None);
    assert_eq!(at(&r), Some((0, None)));
    press(&mut r, false, Some(1));
    assert_eq!(at(&r), Some((1, Some(0))));
    press(&mut r, false, Some(1));
    assert_eq!(at(&r), Some((1, None)), "the same row closes them");
    press(&mut r, false, Some(1));
    press(&mut r, false, Some(2));
    assert_eq!(at(&r), Some((2, Some(0))), "straight from one to the other");
    press(&mut r, true, Some(1));
    assert_eq!((at(&r), chosen(&asks)), (Some((2, None)), vec!["Light high".to_owned()]));
    // The three dots take its place, and the other way round.
    press(&mut r, false, None);
    assert!(at(&r).is_none() && r.files.menu.as_ref().is_some_and(|m| !m.1.from_settings));
    press(&mut r, true, None);
    assert_eq!(at(&r), Some((0, None)));
    press(&mut r, true, None);
    assert!(r.files.menu.is_none());
    // A row that can't be set.
    press(&mut r, true, None);
    press(&mut r, false, Some(0));
    press(&mut r, true, Some(1));
    r.run(&[], 2);
    assert_eq!(values(&r, id)[1], "All");
    r.files.feel.clear();
    press(&mut r, false, Some(1));
    assert_eq!((at(&r), r.files.feel.contains(&Feel::Refuse(0))), (Some((0, None)), true));
}

#[test]
fn it_waits_as_long_as_a_laser_is_on_it() {
    let (mut r, _asks, id) = lamp();
    press(&mut r, true, None);
    let to = front(r.files.aim_menu(0, false, Some(1)).unwrap());
    let wait = |r: &mut Rig, on: bool| {
        for _ in 0..(9.0 * 90.0) as i32 {
            if on {
                r.files.point(0, to, 9.0);
            }
            r.run(&[], 1);
        }
    };
    wait(&mut r, true);
    assert!(at(&r).is_some() && r.body(id).real());
    wait(&mut r, false);
    assert!(r.files.menu.is_none());
}

/// Every place on the edge and beside it belongs to one thing only.
#[test]
fn a_press_on_what_is_seen_meets_that() {
    let (mut r, _asks, id) = lamp();
    let body = r.body(id).clone();
    let (dots, settings) = (body.dots_at(), body.settings_at().unwrap());
    let radius = DOTS_RADIUS_EM * EM;
    assert!(settings.y - dots.y > 2.0 * radius + 0.25 * EM, "they don't touch");
    // The large button ends 20 px from the edge.
    let right = dots.x - 20.0 / 10.0 * EM;
    assert!(dots.x - radius > right, "nor the large button");
    let eye = r.files.eye;
    let mut meet = |at: Vec3, away: f32| {
        r.files.point(0, (body.place(at, eye) + Vec3::Z * away, Quat::IDENTITY), 9.0);
        r.files.on_part[0].map(|p| p.1)
    };
    for away in [0.3, 0.7, 1.5] {
        for k in 0..8 {
            let a = k as f32 * std::f32::consts::FRAC_PI_4;
            let off = Vec3::new(a.cos(), a.sin(), 0.0) * radius * 0.95;
            assert_eq!(meet(dots + off, away), Some(Part::Dots), "{away} {k}");
            assert_eq!(meet(settings + off, away), Some(Part::Settings), "{away} {k}");
        }
        for up in [2.0, 3.7, 5.4] {
            assert_eq!(meet(Vec3::new(right - 0.001, up * EM - body.half.y, 0.0), away), Some(Part::Button(0)), "{away} {up}");
        }
    }
}

#[test]
fn the_control_legend_says_it() {
    let (mut r, _asks, id) = held();
    let has = |r: &Rig, what: &str| {
        let all = of(|h| r.files.hints(1, false, h));
        assert!(all.iter().any(|h| h == what), "{what}: {all:?}");
    };
    has(&r, "Stick Right Settings");
    has(&r, "Trigger Press Switch on");
    flick(&mut r, RIGHT);
    has(&r, "Stick Right Open");
    has(&r, "Stick Left Close");
    for _ in 0..3 {
        flick(&mut r, DOWN);
    }
    has(&r, "Stick Right Menu");
    flick(&mut r, RIGHT);
    has(&r, "Stick Left Settings");
    flick(&mut r, LEFT);
    flick(&mut r, UP);
    flick(&mut r, RIGHT);
    has(&r, "Stick Right Set");
    has(&r, "Stick Left Back");
    let Stuff::Gizmo(g) = &r.files.objects[&id].stuff else { panic!() };
    assert_eq!(of(|h| g.hints(At::Held, h)), ["Trigger Press Switch on", "A Press Switch on"]);
}
