//! The tray icon while the dashboard is live, so that it never runs unnoticed: who uses it, a way
//! to stop it and one to withdraw approvals (StatusNotifierItem with a com.canonical.dbusmenu).
//! It has a bus connection of its own: closing that is how an item leaves the tray.

use std::collections::HashMap;
use std::sync::mpsc::Sender;

use anyhow::Result;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::{Message, Type};
use zbus::zvariant::{ObjectPath, OwnedValue, StructureBuilder, Value};

use crate::bridge::Msg;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Choice {
    Stop,
    Forget,
}

const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const STOP: i32 = 4;
const FORGET: i32 = 5;

pub struct Tray(Connection);

impl Drop for Tray {
    fn drop(&mut self) {
        let _ = self.0.clone().close();
    }
}

type Props = HashMap<&'static str, Value<'static>>;

fn entries(user: &str) -> Vec<(i32, Props)> {
    let text = |label: String| HashMap::from([("label", Value::from(label)), ("enabled", Value::from(false))]);
    let action = |label: &'static str| HashMap::from([("label", Value::from(label))]);
    vec![
        (1, text(format!("VR dashboard in use by {}", user.replace('_', "__")))),
        (2, text("It can see and control windows on the VR dashboard".into())),
        (3, HashMap::from([("type", Value::from("separator"))])),
        (STOP, action("Stop and disconnect VR")),
        (FORGET, action("Forget approved programs")),
    ]
}

impl Tray {
    /// `user`: the name of the program using the dashboard.
    pub fn show(user: &str, tx: Sender<Msg>) -> Result<Self> {
        let conn = Connection::session()?;
        let messages = MessageIterator::from(conn.clone());
        let name = conn.unique_name().map(|n| n.to_string()).unwrap_or_default();
        let (serving, user) = (conn.clone(), user.to_string());
        std::thread::Builder::new().name("tray".into()).spawn(move || {
            for m in messages.flatten().filter(|m| m.message_type() == Type::MethodCall) {
                if let Err(e) = answer(&serving, &m, &user, &tx) {
                    log::debug!("tray: {e:#}");
                }
            }
        })?;
        conn.call_method(Some("org.kde.StatusNotifierWatcher"), "/StatusNotifierWatcher", Some("org.kde.StatusNotifierWatcher"),
            "RegisterStatusNotifierItem", &(name,))?;
        Ok(Self(conn))
    }
}

fn answer(conn: &Connection, m: &Message, user: &str, tx: &Sender<Msg>) -> Result<()> {
    let h = m.header();
    let interface = h.interface().map(|i| i.to_string()).unwrap_or_default();
    let member = h.member().map(|i| i.to_string()).unwrap_or_default();
    let choose = |id: i32, event: &str| {
        if event == "clicked" {
            let choice = match id {
                STOP => Choice::Stop,
                FORGET => Choice::Forget,
                _ => return,
            };
            let _ = tx.send(Msg::Tray(choice));
        }
    };
    match (interface.as_str(), member.as_str()) {
        (PROPERTIES, "GetAll") => {
            let which: String = m.body().deserialize()?;
            conn.reply(&h, &(properties(&which, user),))?;
        }
        (PROPERTIES, "Get") => {
            let (which, key): (String, String) = m.body().deserialize()?;
            match properties(&which, user).remove(key.as_str()) {
                Some(v) => conn.reply(&h, &(v,))?,
                None => conn.reply_error(&h, "org.freedesktop.DBus.Error.UnknownProperty", &(key,))?,
            }
        }
        (MENU, "GetLayout") => {
            let (parent, _, _): (i32, i32, Vec<String>) = m.body().deserialize()?;
            let children: Vec<Value> = entries(user).into_iter().filter(|_| parent == 0)
                .map(|(id, p)| {
                    let item = StructureBuilder::new().add_field(id).add_field(p).add_field(Vec::<Value>::new()).build();
                    item.map(Value::from)
                })
                .collect::<Result<_, _>>()?;
            let props: Props = if parent == 0 {
                HashMap::from([("children-display", Value::from("submenu"))])
            } else {
                entries(user).into_iter().find(|(id, _)| *id == parent).map(|(_, p)| p).unwrap_or_default()
            };
            conn.reply(&h, &(1u32, (parent, props, children)))?;
        }
        (MENU, "GetGroupProperties") => {
            let (ids, _): (Vec<i32>, Vec<String>) = m.body().deserialize()?;
            let found: Vec<(i32, Props)> = entries(user).into_iter().filter(|(id, _)| ids.is_empty() || ids.contains(id)).collect();
            conn.reply(&h, &(found,))?;
        }
        (MENU, "Event") => {
            let body = m.body();
            let (id, event, _, _): (i32, String, OwnedValue, u32) = body.deserialize()?;
            choose(id, &event);
            conn.reply(&h, &())?;
        }
        (MENU, "EventGroup") => {
            let body = m.body();
            let (events,): (Vec<(i32, String, OwnedValue, u32)>,) = body.deserialize()?;
            for (id, event, _, _) in &events {
                choose(*id, event);
            }
            conn.reply(&h, &(Vec::<i32>::new(),))?;
        }
        (MENU, "AboutToShow") => conn.reply(&h, &(false,))?,
        (MENU, "AboutToShowGroup") => conn.reply(&h, &(Vec::<i32>::new(), Vec::<i32>::new()))?,
        (ITEM, _) => conn.reply(&h, &())?,
        _ => conn.reply_error(&h, "org.freedesktop.DBus.Error.UnknownMethod", &(member,))?,
    }
    Ok(())
}

fn properties(interface: &str, user: &str) -> Props {
    match interface {
        ITEM => {
            let tip = StructureBuilder::new().add_field("video-display").add_field(Vec::<(i32, i32, Vec<u8>)>::new())
                .add_field("Underworld VR dashboard").add_field(format!("In use by {user}")).build().expect("tooltip");
            HashMap::from([
                ("Category", "ApplicationStatus".into()),
                ("Id", "underworld-dashboard".into()),
                ("Title", "Underworld VR dashboard".into()),
                ("Status", "Active".into()),
                ("WindowId", 0i32.into()),
                ("IconName", "video-display".into()),
                ("ToolTip", tip.into()),
                ("ItemIsMenu", true.into()),
                ("Menu", ObjectPath::from_static_str_unchecked("/MenuBar").into()),
            ])
        }
        MENU => HashMap::from([
            ("Version", 3u32.into()),
            ("TextDirection", "ltr".into()),
            ("Status", "normal".into()),
            ("IconThemePath", Vec::<String>::new().into()),
        ]),
        _ => HashMap::new(),
    }
}
