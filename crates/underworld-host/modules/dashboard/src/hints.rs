//! What the control legend says for the dashboard's panels: what each `pointer` function does with
//! the buttons. All of it is sent once, as none of it changes with the widget under the laser yet.

use underworld_proto::hints::{Button, Hint, SET_CALL, SetHints, Way};
use underworld_proto::{Command, CommandId, CommandKind, PanelId};

use crate::{DOCK, controls, files, games, gizmos, keyboard, media, pages, patchbay, rail, settings, status};

fn panel(id: PanelId, press: &'static str, more: &[Hint]) -> Command {
    // A clicks like the trigger.
    let press = [Button::Trigger, Button::A].map(|b| Hint::new(b, Way::Press, press));
    let set = SetHints { panel: id.0, hints: [&press, more].concat() };
    Command { id: CommandId(0), kind: CommandKind::Host { name: SET_CALL.into(), args_json: serde_json::to_string(&set).unwrap_or_default() } }
}

pub fn commands() -> Vec<Command> {
    let scroll = Hint::new(Button::Stick, Way::UpDown, "Scroll");
    let grip = |text| Hint::new(Button::Grip, Way::Press, text);
    let mut all = vec![
        panel(DOCK, "Open", &[Hint::new(Button::Trigger, Way::Hold, "Menu")]),
        panel(keyboard::KEYBOARD, "Type", &[grip("Move")]),
        panel(controls::PANEL, "Drag", &[]),
        panel(pages::PANEL, "Open", std::slice::from_ref(&scroll)),
        panel(settings::PAGE, "Press", std::slice::from_ref(&scroll)),
        panel(patchbay::PANEL, "Press", &[grip("Move card"), scroll.clone()]),
        panel(gizmos::PANEL, "Take", &[]),
        // What a press on a file does is said by the host, which also has the drag.
        panel(files::PANEL, "Open", std::slice::from_ref(&scroll)),
    ];
    let plain = [keyboard::BUTTON, rail::PANEL, status::PANEL, games::PANEL];
    all.extend(plain.into_iter().chain(media::PANELS).map(|id| panel(id, "Press", &[])));
    all
}
