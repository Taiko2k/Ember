use underworld_layout::*;

const OPEN: Ctx = Ctx { view_open: true };
const CLOSED: Ctx = Ctx { view_open: false };

fn t(s: WindowState, e: WindowEvent, c: Ctx) -> Transition {
    transition(s, e, c)
}
use WindowState::*;

#[test]
fn desktop_show_hide_cycle() {
    assert_eq!(t(Desktop, WindowEvent::Show, OPEN), Transition::To(OnDashboard));
    assert_eq!(t(Desktop, WindowEvent::Show, CLOSED), Transition::Ignored);
    assert_eq!(t(OnDashboard, WindowEvent::Hide, OPEN), Transition::To(Restoring));
    assert_eq!(t(Restoring, WindowEvent::RestoreDone, OPEN), Transition::To(Desktop));
    for e in [WindowEvent::HideAll, WindowEvent::Minimized, WindowEvent::MinimizeButton, WindowEvent::Replaced] {
        assert_eq!(t(OnDashboard, e, OPEN), Transition::To(Restoring), "{e:?}");
    }
}

#[test]
fn pin_unpin() {
    let tile = |m| Pinned { mode: m, tile: m != PinMode::Detached };
    assert_eq!(t(OnDashboard, WindowEvent::Pin(PinMode::Left), OPEN), Transition::To(tile(PinMode::Left)));
    assert_eq!(t(OnDashboard, WindowEvent::Pin(PinMode::Detached), OPEN), Transition::To(tile(PinMode::Detached)));
    // dock to the other wrist keeps the tile
    assert_eq!(
        t(Pinned { mode: PinMode::Left, tile: true }, WindowEvent::Pin(PinMode::Right), OPEN),
        Transition::To(Pinned { mode: PinMode::Right, tile: true })
    );
    // unlock a docked tile: leaves the row
    assert_eq!(
        t(Pinned { mode: PinMode::Left, tile: true }, WindowEvent::Pin(PinMode::Detached), OPEN),
        Transition::To(Pinned { mode: PinMode::Detached, tile: false })
    );
    // unpin returns it to the row, or to the desktop while the view is closed
    assert_eq!(t(Pinned { mode: PinMode::Left, tile: true }, WindowEvent::Unpin, OPEN), Transition::To(OnDashboard));
    assert_eq!(t(Pinned { mode: PinMode::Detached, tile: false }, WindowEvent::Unpin, CLOSED), Transition::To(Restoring));
    // pin only from a tile or pin
    assert_eq!(t(Desktop, WindowEvent::Pin(PinMode::Left), OPEN), Transition::Ignored);
    // showing a detached window re-attaches it (5.8)
    assert_eq!(t(Pinned { mode: PinMode::Detached, tile: false }, WindowEvent::Show, OPEN), Transition::To(OnDashboard));
    // minimize button on detached goes to the desktop; on a pin the app's own minimize keeps it
    assert_eq!(t(Pinned { mode: PinMode::Detached, tile: false }, WindowEvent::MinimizeButton, OPEN), Transition::To(Restoring));
    assert_eq!(t(Pinned { mode: PinMode::Detached, tile: false }, WindowEvent::Minimized, OPEN), Transition::Ignored);
    // hide-all moves docked tiles to the shelf, detached ones stay
    assert_eq!(
        t(Pinned { mode: PinMode::Right, tile: true }, WindowEvent::HideAll, OPEN),
        Transition::To(Pinned { mode: PinMode::Right, tile: false })
    );
    assert_eq!(t(Pinned { mode: PinMode::Detached, tile: false }, WindowEvent::HideAll, OPEN), Transition::Ignored);
}

#[test]
fn close_and_exit() {
    for s in [Desktop, OnDashboard, Restoring, Pinned { mode: PinMode::Left, tile: true }] {
        assert_eq!(t(s, WindowEvent::Closed, OPEN), Transition::Removed);
    }
    assert_eq!(t(OnDashboard, WindowEvent::DashboardGone, OPEN), Transition::To(Restoring));
    assert_eq!(t(Pinned { mode: PinMode::Detached, tile: false }, WindowEvent::DashboardGone, OPEN), Transition::To(Restoring));
    assert_eq!(t(Desktop, WindowEvent::DashboardGone, OPEN), Transition::Ignored);
}

fn open_dashboard() -> DashboardState {
    let mut d = DashboardState::default();
    assert_eq!(d.apply(DashEvent::ToggleOverlay), vec![Command::OpenDashboard]);
    d.open = true; // extension answered
    d
}

#[test]
fn overlay_close_keeps_windows_on_the_hidden_dashboard() {
    let mut d = open_dashboard();
    d.apply(DashEvent::ClickWindow { id: "win:1".into() });
    assert_eq!(d.state_of("win:1"), OnDashboard);
    assert!(d.tiles_visible());
    let cmds = d.apply(DashEvent::ToggleOverlay);
    assert_eq!(cmds, vec![Command::SetDashboardVisible(false)]);
    assert_eq!(d.state_of("win:1"), OnDashboard); // not restored
    assert!(!d.tiles_visible());
    assert!(d.pins_visible());
    assert_eq!(d.apply(DashEvent::ToggleOverlay), vec![Command::SetDashboardVisible(true)]);
    assert!(d.tiles_visible());
    assert_eq!(d.state_of("win:1"), OnDashboard);
    // only exit returns them
    d.apply(DashEvent::DashboardGone);
    assert_eq!(d.state_of("win:1"), Restoring);
    assert!(!d.open);
}

#[test]
fn starts_hidden_and_closing_before_open_sends_nothing() {
    let mut d = DashboardState::default();
    assert_eq!(d.overlay, Overlay::Hidden);
    assert!(!d.pins_visible());
    d.apply(DashEvent::ToggleOverlay);
    assert_eq!(d.apply(DashEvent::ToggleOverlay), vec![]);
}

#[test]
fn launch_marks_pending_for_30s_and_first_window_joins() {
    let mut d = open_dashboard();
    let c = d.apply(DashEvent::LaunchApp { item_id: "app:calc.desktop".into(), app_id: "calc.desktop".into(), now: 100.0 });
    assert_eq!(c, vec![Command::ActivateItem("app:calc.desktop".into())]);
    assert!(d.is_pending("calc.desktop", 129.0));
    assert!(!d.is_pending("calc.desktop", 130.0));
    d.apply(DashEvent::WindowOpened { id: "win:5".into(), app_id: "calc.desktop".into(), now: 110.0 });
    assert_eq!(d.state_of("win:5"), OnDashboard);
    assert!(!d.is_pending("calc.desktop", 111.0));
    // a second window of an app already on the dashboard joins
    d.apply(DashEvent::WindowOpened { id: "win:6".into(), app_id: "calc.desktop".into(), now: 120.0 });
    assert_eq!(d.state_of("win:6"), OnDashboard);
    // a stray window of another app goes to the desktop
    d.apply(DashEvent::WindowOpened { id: "win:7".into(), app_id: "preview.desktop".into(), now: 121.0 });
    assert_eq!(d.state_of("win:7"), Desktop);
}

#[test]
fn pending_expires_and_hidden_dashboard_accepts_no_new_windows() {
    let mut d = open_dashboard();
    d.apply(DashEvent::LaunchApp { item_id: "app:a".into(), app_id: "a".into(), now: 0.0 });
    d.apply(DashEvent::Tick { now: 31.0 });
    assert!(d.pending.is_empty());
    d.apply(DashEvent::WindowOpened { id: "w1".into(), app_id: "a".into(), now: 32.0 });
    assert_eq!(d.state_of("w1"), Desktop);
    // pending then overlay hidden: window can't join
    d.apply(DashEvent::LaunchApp { item_id: "app:b".into(), app_id: "b".into(), now: 40.0 });
    d.apply(DashEvent::ToggleOverlay);
    d.apply(DashEvent::WindowOpened { id: "w2".into(), app_id: "b".into(), now: 41.0 });
    assert_eq!(d.state_of("w2"), Desktop);
    // launching while hidden doesn't mark pending
    d.apply(DashEvent::LaunchApp { item_id: "app:c".into(), app_id: "c".into(), now: 42.0 });
    assert!(!d.is_pending("c", 43.0));
}

#[test]
fn clicks_toggle_and_commands_match_dbus() {
    let mut d = open_dashboard();
    assert_eq!(d.apply(DashEvent::ClickWindow { id: "win:1".into() }), vec![Command::ActivateItem("win:1".into())]);
    assert_eq!(d.state_of("win:1"), OnDashboard);
    d.apply(DashEvent::ClickWindow { id: "win:1".into() });
    assert_eq!(d.state_of("win:1"), Restoring);
    d.apply(DashEvent::ClickWindow { id: "win:1".into() });
    assert_eq!(d.state_of("win:1"), OnDashboard);
    assert_eq!(
        d.apply(DashEvent::Window { id: "win:1".into(), event: WindowEvent::Pin(PinMode::Left) }),
        vec![Command::SetPin { id: "win:1".into(), mode: Some(PinMode::Left) }]
    );
    assert_eq!(d.state_of("win:1"), Pinned { mode: PinMode::Left, tile: true });
    assert_eq!(
        d.apply(DashEvent::Window { id: "win:1".into(), event: WindowEvent::Unpin }),
        vec![Command::SetPin { id: "win:1".into(), mode: None }]
    );
    assert_eq!(d.apply(DashEvent::Window { id: "win:1".into(), event: WindowEvent::Closed }), vec![Command::CloseWindow("win:1".into())]);
    assert!(d.window("win:1").is_none());
    d.apply(DashEvent::ClickWindow { id: "a".into() });
    assert_eq!(d.apply(DashEvent::HideAll), vec![Command::HideAll]);
    assert_eq!(d.state_of("a"), Restoring);
}

#[test]
fn stream_lost_while_overlay_open_reopens_the_dashboard() {
    let mut d = open_dashboard();
    d.apply(DashEvent::ClickWindow { id: "a".into() });
    assert_eq!(d.apply(DashEvent::DashboardGone), vec![Command::OpenDashboard]);
    assert_eq!(d.state_of("a"), Restoring);
    // hidden overlay: nothing to reopen
    let mut d = open_dashboard();
    d.apply(DashEvent::ToggleOverlay);
    assert_eq!(d.apply(DashEvent::DashboardGone), vec![]);
}

#[test]
fn reconcile_follows_the_extension_and_keeps_tile_order() {
    let mut d = open_dashboard();
    d.apply(DashEvent::WindowOpened { id: "win:2".into(), app_id: "x".into(), now: 0.0 }); // desktop, app known
    let json = r#"{"open":true,"view_open":true,"ready":true,"tiles":[
        {"id":"win:9","x":0,"y":0,"width":10,"height":10},
        {"id":"win:2","x":0,"y":0,"width":10,"height":10}],
        "pinned":[{"id":"win:2","mode":"left","tile":true,"x":0,"y":0,"width":10,"height":10},
                  {"id":"win:3","mode":"detached","tile":false,"x":0,"y":0,"width":10,"height":10}]}"#;
    let l: ExtLayout = serde_json::from_str(json).unwrap();
    d.reconcile(&l);
    assert_eq!(d.shown_ids(), vec!["win:9".to_string(), "win:2".to_string()]);
    assert_eq!(d.state_of("win:2"), Pinned { mode: PinMode::Left, tile: true });
    assert_eq!(d.state_of("win:3"), Pinned { mode: PinMode::Detached, tile: false });
    assert_eq!(d.window("win:2").unwrap().app_id, "x"); // kept
    // win:9 hidden by the extension
    let l2: ExtLayout = serde_json::from_str(r#"{"open":true,"view_open":true,"ready":true,"tiles":[]}"#).unwrap();
    d.reconcile(&l2);
    assert_eq!(d.state_of("win:9"), Desktop);
    d.forget_missing(&[]);
    assert!(d.windows.is_empty());
    // dashboard closed
    let l3: ExtLayout = serde_json::from_str(r#"{"open":false}"#).unwrap();
    d.reconcile(&l3);
    assert!(!d.open);
}

#[test]
fn state_serde_round_trip() {
    let mut d = open_dashboard();
    d.apply(DashEvent::LaunchApp { item_id: "app:a".into(), app_id: "a".into(), now: 1.0 });
    d.apply(DashEvent::ClickWindow { id: "w".into() });
    d.apply(DashEvent::Window { id: "w".into(), event: WindowEvent::Pin(PinMode::Right) });
    let j = serde_json::to_string(&d).unwrap();
    let back: DashboardState = serde_json::from_str(&j).unwrap();
    assert_eq!(back, d);
    let e = serde_json::to_string(&DashEvent::Tick { now: 1.0 }).unwrap();
    assert_eq!(serde_json::from_str::<DashEvent>(&e).unwrap(), DashEvent::Tick { now: 1.0 });
}
