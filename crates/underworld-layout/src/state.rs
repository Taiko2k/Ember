//! The window state machine of PLAN section 7 as pure types.
//!
//! The extension owns the truth. This module is VR's mirror of it: `DashboardState::reconcile`
//! follows each `LayoutChanged`, and `DashboardState::apply` predicts the effect of a user action
//! and returns the D-Bus commands to send. Time is passed in (`now`, seconds); nothing here reads a clock.
//!
//! ```text
//!            show                              hide / hide all / minimize / replaced / exit
//!  Desktop ───────► OnDashboard (tiled) ───────────────────────────────────────────► Restoring ──► Desktop
//!                     │      ▲  pin / unpin
//!                     ▼      │
//!                   Pinned { Left | Right | Detached, tile }
//!  any ── window closed ──► (removed)
//! ```

use crate::ext::{ExtLayout, PinMode};
use crate::spec::PENDING_LAUNCH_SECS;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowState {
    /// On the desktop (not part of the dashboard).
    Desktop,
    /// A tile in the row.
    OnDashboard,
    /// On a wrist (`Left`/`Right`, `tile` = also still a tile) or detached (never a tile, sits on the shelf).
    Pinned { mode: PinMode, tile: bool },
    /// On its way back to the desktop (the extension is moving it); becomes `Desktop` when it lands.
    Restoring,
}

impl WindowState {
    pub fn is_tile(&self) -> bool {
        matches!(self, WindowState::OnDashboard | WindowState::Pinned { tile: true, .. })
    }
    pub fn is_on_dashboard(&self) -> bool {
        matches!(self, WindowState::OnDashboard | WindowState::Pinned { .. })
    }
    pub fn pin(&self) -> Option<PinMode> {
        match self {
            WindowState::Pinned { mode, .. } => Some(*mode),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowEvent {
    /// Launcher click on a window that isn't shown (ActivateItem `win:`), or a pending launch's first window.
    Show,
    /// Launcher click on a shown window.
    Hide,
    /// The Underworld symbol with windows shown.
    HideAll,
    /// Window button: dock left/right/detach.
    Pin(PinMode),
    /// Send-back button or re-showing: leave the pin, back into the row (or to the desktop if the view is closed).
    Unpin,
    /// The app minimized the window itself.
    Minimized,
    /// The minimize button on the window panel (on a detached window it unpins first).
    MinimizeButton,
    /// Window closed.
    Closed,
    /// Switching apps replaced it as the main window (FEATURES 2.12).
    Replaced,
    /// The extension finished returning it to the desktop.
    RestoreDone,
    /// Underworld exited / D-Bus connection lost / dashboard force-closed.
    DashboardGone,
}

/// Context the transitions depend on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ctx {
    /// The dashboard exists and its view is open (not hidden): windows may join the row.
    pub view_open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    To(WindowState),
    /// The window no longer exists.
    Removed,
    /// Event does not apply in this state (state unchanged).
    Ignored,
}

/// The transition table. Pure.
pub fn transition(s: WindowState, e: WindowEvent, ctx: Ctx) -> Transition {
    use PinMode::*;
    use Transition::*;
    use WindowEvent as E;
    use WindowState as S;
    if e == E::Closed {
        return Removed;
    }
    match (s, e) {
        (S::Desktop, E::Show) if ctx.view_open => To(S::OnDashboard),
        (S::Restoring, E::Show) if ctx.view_open => To(S::OnDashboard),
        (S::Pinned { mode: Detached, .. }, E::Show) => To(S::OnDashboard), // 5.8: re-attach as a tile
        (S::Pinned { mode, tile: false }, E::Show) => To(S::Pinned { mode, tile: true }),

        (S::OnDashboard, E::Hide | E::HideAll | E::Minimized | E::MinimizeButton | E::Replaced) => To(S::Restoring),
        // Docked tiles: hide-all and hide move them to the shelf (stay docked, leave the row).
        (S::Pinned { mode, tile: true }, E::Hide | E::HideAll | E::MinimizeButton | E::Replaced) => {
            To(S::Pinned { mode, tile: false })
        }
        (S::Pinned { mode: Detached, .. }, E::MinimizeButton) => To(S::Restoring),
        // A pin that the app minimizes stays on the shelf.
        (S::Pinned { .. }, E::Minimized) => Ignored,
        (S::Pinned { mode: Detached, .. }, E::HideAll | E::Hide) => Ignored,

        (S::OnDashboard, E::Pin(m)) => To(S::Pinned { mode: m, tile: m != Detached }),
        (S::Pinned { mode: old, tile }, E::Pin(m)) => To(S::Pinned { mode: m, tile: tile && m != Detached && old != Detached }),
        (S::Pinned { .. }, E::Unpin) => To(if ctx.view_open { S::OnDashboard } else { S::Restoring }),

        (S::Restoring, E::RestoreDone) => To(S::Desktop),
        (S::OnDashboard | S::Pinned { .. }, E::DashboardGone) => To(S::Restoring),
        (S::Restoring, E::DashboardGone) => Ignored,
        _ => Ignored,
    }
}

// ---------------------------------------------------------------- dashboard level

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Overlay {
    Hidden,
    Visible,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PendingLaunch {
    pub app_id: String,
    pub expires: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowEntry {
    pub id: String,
    pub app_id: String,
    pub state: WindowState,
}

/// What VR sends to the extension (names match DBUS.md methods).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Command {
    OpenDashboard,
    SetDashboardVisible(bool),
    ActivateItem(String),
    HideAll,
    CloseWindow(String),
    SetPin { id: String, mode: Option<PinMode> },
    /// `LockWindow(id, slot)`: -1 = lock into a new side slot, 0 = make it the main window.
    LockWindow { id: String, slot: i32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DashEvent {
    /// Either system button.
    ToggleOverlay,
    /// Launcher click on an app item with no windows (`app:<desktop-id>`).
    LaunchApp { item_id: String, app_id: String, now: f64 },
    /// Launcher click on a window item.
    ClickWindow { id: String },
    /// Window panel button / Underworld symbol.
    Window { id: String, event: WindowEvent },
    HideAll,
    /// A new window opened on the dashboard monitor (its app id known).
    WindowOpened { id: String, app_id: String, now: f64 },
    /// Time passes (expires pending launches).
    Tick { now: f64 },
    /// Extension reported the dashboard closed, or Underworld is exiting.
    DashboardGone,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DashboardState {
    /// A dashboard exists (extension created the virtual monitor).
    pub open: bool,
    pub overlay: Overlay,
    /// Windows in the order they were shown (new ones at the right end).
    pub windows: Vec<WindowEntry>,
    pub pending: Vec<PendingLaunch>,
}

impl Default for DashboardState {
    /// Underworld starts hidden (FEATURES 1.2).
    fn default() -> Self {
        Self { open: false, overlay: Overlay::Hidden, windows: vec![], pending: vec![] }
    }
}

impl DashboardState {
    fn ctx(&self) -> Ctx {
        Ctx { view_open: self.open && self.overlay == Overlay::Visible }
    }
    pub fn window(&self, id: &str) -> Option<&WindowEntry> {
        self.windows.iter().find(|w| w.id == id)
    }
    pub fn state_of(&self, id: &str) -> WindowState {
        self.window(id).map(|w| w.state).unwrap_or(WindowState::Desktop)
    }
    /// Tile panels are drawn and take pointer/grip input only while the overlay is visible (FEATURES 1.6, 4.15).
    pub fn tiles_visible(&self) -> bool {
        self.ctx().view_open
    }
    /// Docked and detached windows stay visible with the overlay closed (FEATURES 1.7).
    pub fn pins_visible(&self) -> bool {
        self.open
    }
    pub fn any_tile(&self) -> bool {
        self.windows.iter().any(|w| w.state.is_tile())
    }
    pub fn has_app_on_dashboard(&self, app_id: &str) -> bool {
        self.windows.iter().any(|w| w.app_id == app_id && w.state.is_on_dashboard())
    }
    pub fn is_pending(&self, app_id: &str, now: f64) -> bool {
        self.pending.iter().any(|p| p.app_id == app_id && p.expires > now)
    }
    /// Ids of tile windows, in order, for the "same windows next time" memory (FEATURES 1.10).
    pub fn shown_ids(&self) -> Vec<String> {
        self.windows.iter().filter(|w| w.state.is_tile()).map(|w| w.id.clone()).collect()
    }

    fn set(&mut self, id: &str, event: WindowEvent) {
        let ctx = self.ctx();
        let Some(i) = self.windows.iter().position(|w| w.id == id) else { return };
        match transition(self.windows[i].state, event, ctx) {
            Transition::To(s) => self.windows[i].state = s,
            Transition::Removed => {
                self.windows.remove(i);
            }
            Transition::Ignored => {}
        }
    }

    /// Predict a user action and return the commands to send.
    pub fn apply(&mut self, ev: DashEvent) -> Vec<Command> {
        match ev {
            DashEvent::ToggleOverlay => match self.overlay {
                Overlay::Hidden => {
                    self.overlay = Overlay::Visible;
                    if self.open { vec![Command::SetDashboardVisible(true)] } else { vec![Command::OpenDashboard] }
                }
                Overlay::Visible => {
                    // Decided (PLAN 3.6): windows stay live on the hidden dashboard. No window state changes.
                    self.overlay = Overlay::Hidden;
                    if self.open { vec![Command::SetDashboardVisible(false)] } else { vec![] }
                }
            },
            DashEvent::LaunchApp { item_id, app_id, now } => {
                if self.ctx().view_open {
                    self.pending.retain(|p| p.app_id != app_id);
                    self.pending.push(PendingLaunch { app_id, expires: now + PENDING_LAUNCH_SECS });
                }
                vec![Command::ActivateItem(item_id)]
            }
            DashEvent::ClickWindow { id } => {
                let ev = if self.state_of(&id).is_tile() { WindowEvent::Hide } else { WindowEvent::Show };
                self.ensure_window(&id);
                self.set(&id, ev);
                vec![Command::ActivateItem(id)]
            }
            DashEvent::Window { id, event } => {
                self.set(&id, event);
                match event {
                    WindowEvent::Closed => vec![Command::CloseWindow(id)],
                    WindowEvent::Pin(m) => vec![Command::SetPin { id, mode: Some(m) }],
                    WindowEvent::Unpin => vec![Command::SetPin { id, mode: None }],
                    WindowEvent::Hide | WindowEvent::MinimizeButton | WindowEvent::Show => vec![Command::ActivateItem(id)],
                    _ => vec![],
                }
            }
            DashEvent::HideAll => {
                let ids: Vec<String> = self.windows.iter().map(|w| w.id.clone()).collect();
                for id in ids {
                    self.set(&id, WindowEvent::HideAll);
                }
                vec![Command::HideAll]
            }
            DashEvent::WindowOpened { id, app_id, now } => {
                let join = self.ctx().view_open && (self.is_pending(&app_id, now) || self.has_app_on_dashboard(&app_id));
                self.pending.retain(|p| p.app_id != app_id);
                if self.window(&id).is_none() {
                    self.windows.push(WindowEntry { id, app_id, state: if join { WindowState::OnDashboard } else { WindowState::Desktop } });
                }
                vec![]
            }
            DashEvent::Tick { now } => {
                self.pending.retain(|p| p.expires > now);
                vec![]
            }
            DashEvent::DashboardGone => {
                let ids: Vec<String> = self.windows.iter().map(|w| w.id.clone()).collect();
                for id in ids {
                    self.set(&id, WindowEvent::DashboardGone);
                }
                let was_visible = self.overlay == Overlay::Visible;
                let was_open = self.open;
                self.open = false;
                self.pending.clear();
                // FEATURES 1.13: stream lost while the overlay is open: start a new dashboard.
                if was_open && was_visible { vec![Command::OpenDashboard] } else { vec![] }
            }
        }
    }

    fn ensure_window(&mut self, id: &str) {
        if self.window(id).is_none() {
            self.windows.push(WindowEntry { id: id.to_owned(), app_id: String::new(), state: WindowState::Desktop });
        }
    }

    /// Follow the extension's report. Windows in `tiles`/`pinned` take their reported states (tiles keep the
    /// reported order); windows that left the dashboard become `Restoring -> Desktop`.
    pub fn reconcile(&mut self, layout: &ExtLayout) {
        self.open = layout.open;
        // Restoring completes as soon as the window is no longer reported.
        let mut next: Vec<WindowEntry> = Vec::new();
        for t in &layout.tiles {
            let pinned = layout.pinned.iter().find(|p| p.id == t.id);
            let state = match pinned {
                Some(p) => WindowState::Pinned { mode: p.mode, tile: p.tile },
                None => WindowState::OnDashboard,
            };
            next.push(self.entry_for(&t.id, state));
        }
        for p in &layout.pinned {
            if !next.iter().any(|w| w.id == p.id) {
                next.push(self.entry_for(&p.id, WindowState::Pinned { mode: p.mode, tile: p.tile }));
            }
        }
        for old in &self.windows {
            if next.iter().any(|w| w.id == old.id) {
                continue;
            }
            let state = match old.state {
                WindowState::Restoring | WindowState::Desktop => WindowState::Desktop,
                _ => WindowState::Desktop, // left the dashboard (hidden, evicted, minimized or closed)
            };
            next.push(WindowEntry { id: old.id.clone(), app_id: old.app_id.clone(), state });
        }
        self.windows = next;
        if !layout.open {
            self.pending.clear();
        }
    }

    fn entry_for(&self, id: &str, state: WindowState) -> WindowEntry {
        let app_id = self.window(id).map(|w| w.app_id.clone()).unwrap_or_default();
        WindowEntry { id: id.to_owned(), app_id, state }
    }

    /// Drop windows that are back on the desktop and unknown to the launcher (call after `ItemsChanged`).
    pub fn forget_missing(&mut self, live_ids: &[String]) {
        self.windows.retain(|w| w.state.is_on_dashboard() || live_ids.contains(&w.id));
    }
}
