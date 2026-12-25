//! What the local agent does with objects: `look`, `describe`, `make`, `set`, `add`, `connect`, `run`,
//! `move`, `put_away` and `show` (agent/tools.rs). The same functions as for the user's hands, so
//! that it needs nothing of its own for a new gizmo. It can't change files here: nothing goes into
//! a real folder, and a gizmo that would write into one is left for the user to start.

use std::path::PathBuf;

use glam::{Quat, Vec2, Vec3};

use crate::agent::event::Touched;
use crate::agent::laser::Outline;
use serde_json::{Value as Json, json};

use super::gizmo::{Goal, Takes};
use super::object::{self, State};
use super::preview::{self, Entry};
use super::wire::inputs_for;
use super::{Files, Kind, Pose, Stuff, TextBox, name};

const MOST_NAMES: usize = 100;
const LONGEST_TEXT: usize = 8000;

/// Before the user, a little below their eyes.
fn front(head: Pose, side: f32) -> Vec3 {
    let ahead = head.1 * Vec3::NEG_Z;
    let ahead = Vec3::new(ahead.x, 0.0, ahead.z).normalize_or(Vec3::NEG_Z);
    head.0 + ahead * 0.75 - Vec3::Y * 0.12 + ahead.cross(Vec3::Y) * side
}

fn number(a: &Json, key: &str) -> Result<u32, String> {
    a[key].as_u64().or_else(|| a[key].as_str()?.trim().parse().ok()).and_then(|n| n.try_into().ok()).ok_or(format!("{key} is missing"))
}

fn paths(a: &Json) -> Vec<PathBuf> {
    a["files"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(Into::into)).collect()
}

fn entries(files: Vec<PathBuf>) -> Vec<Entry> {
    let entry = |p: PathBuf| Entry { name: p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned(), kind: preview::at_first(std::slice::from_ref(&p), None).kind, path: p };
    files.into_iter().map(entry).collect()
}

/// To tell whether somebody else has changed it.
fn print(s: &Stuff) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    match s {
        Stuff::Text(t) => t.text().hash(&mut h),
        Stuff::Folder(f) => f.iter().for_each(|e| e.path.hash(&mut h)),
        _ => {}
    }
    h.finish()
}

impl Files {
    /// One call of the agent. What it returns is for the model.
    pub fn agent_call(&mut self, call: &str, a: &Json, head: Option<Pose>) -> Result<String, String> {
        let head = head.unwrap_or((self.eye, Quat::IDENTITY));
        let done = match call {
            "look" => return Ok(self.agent_looks().to_string()),
            "describe" => return self.agent_describes(number(a, "id")?).map(|v| v.to_string()),
            "show" => {
                let folder = PathBuf::from(a["path"].as_str().ok_or("path is missing")?);
                self.browser.visit(folder.clone(), self.now);
                format!("The file manager shows {}.", folder.display())
            }
            "make" => {
                let id = self.agent_makes(a, head)?;
                format!("It is object {id}, beside the user. It is temporary: the user can drag it to a folder to keep it.")
            }
            "set" => self.agent_sets(number(a, "id")?, a)?,
            "add" => self.agent_adds(number(a, "id")?, paths(a))?,
            "connect" => self.agent_connects(number(a, "from")?, number(a, "to")?, a["input"].as_str())?,
            "run" => self.agent_runs(number(a, "id")?)?,
            "move" => self.agent_moves(number(a, "id")?, a["to"].as_str().unwrap_or("here"), head)?,
            "put_away" => self.agent_puts_away(number(a, "id")?)?,
            _ => return Err(format!("there is no tool {call}")),
        };
        log::info!("[files] the agent: {call}");
        Ok(done)
    }

    /// The object that was made last.
    pub fn newest(&self) -> Touched {
        Touched::Object(self.next - 1)
    }

    /// Where in the room something is that an agent works on: an object, or a file in an open folder.
    pub fn in_room(&self, on: &Touched) -> Option<Outline> {
        let here = || self.objects.iter().filter(|(_, o)| o.body.real() && !o.menu_proxy);
        let whole = |o: &super::Object| Outline::flat(o.body.place(Vec3::Z * (o.body.gap + 0.003), self.eye), o.body.shown_rot(self.eye), o.body.half + Vec2::splat(0.006));
        match on {
            Touched::Object(id) => here().find(|(i, _)| *i == id).map(|(_, o)| whole(o)),
            Touched::File(p) => here().find(|(_, o)| matches!(&o.files[..], [f] if f == p)).map(|(_, o)| whole(o)).or_else(|| {
                here().find_map(|(_, o)| {
                    let i = o.open_folder()?.files.iter().position(|f| f.entry.path == *p)?;
                    let at = o.page(None, &[])?.center(i)?;
                    Some(Outline::flat(o.body.place(at.extend(o.body.gap + 0.003), self.eye), o.body.shown_rot(self.eye), super::Page::half_cell()))
                })
            }),
        }
    }

    /// A folder for a file as it was before the agent wrote it. It is tidied in time.
    pub fn agent_keeps(&self) -> Result<PathBuf, String> {
        self.temp.folder().map_err(|e| e.to_string())
    }

    /// It is as the agent has made it.
    fn agent_marks(&mut self, id: u32) {
        let objects = &self.objects;
        self.by_agent.retain(|id, _| objects.contains_key(id));
        if let Some(o) = self.objects.get(&id).filter(|o| matches!(o.stuff, Stuff::Text(_) | Stuff::Folder(_))) {
            self.by_agent.insert(id, print(&o.stuff));
        }
    }

    fn agent_name(&self, id: u32) -> String {
        self.objects.get(&id).map(|o| o.given.clone().unwrap_or_else(|| o.about.name.clone())).unwrap_or_default()
    }

    fn agent_looks(&self) -> Json {
        let mut ids: Vec<u32> = self.objects.iter().filter(|(_, o)| o.body.real()).map(|(id, _)| *id).collect();
        ids.sort_unstable();
        let one = |id: &u32| {
            let o = &self.objects[id];
            let kind = match &o.stuff {
                Stuff::Files if o.about.kind == Kind::Folder => "folder on the disk",
                Stuff::Files => "file on the disk",
                Stuff::Folder(_) => "temporary folder",
                Stuff::Text(_) => "temporary text",
                Stuff::Gizmo(_) => "gizmo",
            };
            let pointed = self.over.contains(&Some(*id));
            json!({ "id": id, "kind": kind, "name": self.agent_name(*id), "held": o.body.holder().is_some(), "pointed_at": pointed })
        };
        let drawer: Json = serde_json::from_str(&self.drawer()).unwrap_or_default();
        let gizmos: Vec<Json> = drawer["gizmos"].as_array().into_iter().flatten().map(|g| json!({ "id": g["id"], "name": g["label"] })).collect();
        json!({ "objects": ids.iter().map(one).collect::<Vec<_>>(), "gizmos_to_make": gizmos })
    }

    fn agent_describes(&self, id: u32) -> Result<Json, String> {
        let o = self.objects.get(&id).filter(|o| o.body.real()).ok_or("there is no such object")?;
        let cut = |t: String| if t.chars().count() > LONGEST_TEXT { t.chars().take(LONGEST_TEXT).chain(" [cut]".chars()).collect() } else { t };
        let list = |files: &mut dyn Iterator<Item = &PathBuf>, total: usize| json!({ "count": total, "files": files.take(MOST_NAMES).collect::<Vec<_>>() });
        let name = self.agent_name(id);
        Ok(match &o.stuff {
            Stuff::Text(t) => json!({ "id": id, "name": name, "temporary": true, "text": cut(t.text()) }),
            Stuff::Folder(f) => json!({ "id": id, "name": name, "temporary": true, "holds": list(&mut f.iter().map(|e| &e.path), f.len()) }),
            Stuff::Files => json!({ "id": id, "name": name, "on_the_disk": list(&mut o.files.iter(), o.files.len()), "unsaved_changes": o.text_dirty(), "hint": "read shows what is in it" }),
            Stuff::Gizmo(g) => {
                let input = |i: &super::gizmo::Input| {
                    let takes = match i.design.takes {
                        Takes::Choice => json!(i.choices.iter().take(MOST_NAMES).map(|c| &c.id).collect::<Vec<_>>()),
                        _ => json!(i.design.wants()),
                    };
                    json!({ "id": i.design.id, "name": i.design.label, "takes": takes, "is": i.short() })
                };
                let setting = |s: &super::gizmo::Setting| json!({ "id": s.id, "name": s.label, "choices": s.choices.iter().take(MOST_NAMES).map(|c| &c.id).collect::<Vec<_>>(), "is": s.picks.chosen });
                json!({ "id": id, "name": name, "inputs": g.inputs.iter().map(input).collect::<Vec<_>>(), "settings": g.settings().iter().map(setting).collect::<Vec<_>>(),
                    "action": g.run(), "missing": g.needs.as_ref().map(|n| &n.text), "doing": g.busy.as_ref().map(|b| &b.1), "takes_spoken_text": g.extra.speak })
            }
        })
    }

    fn agent_makes(&mut self, a: &Json, head: Pose) -> Result<u32, String> {
        let kind = a["kind"].as_str().ok_or("kind is missing")?;
        let given = a["name"].as_str().filter(|n| !n.trim().is_empty()).map(name::check).transpose()?;
        // Those made one after the other lie side by side.
        let side = [0.0, 0.22, -0.22, 0.44, -0.44][self.made as usize % 5];
        self.made += 1;
        let at = front(head, side);
        let id = self.next;
        match kind {
            "text" => drop(self.bring(Stuff::Text(TextBox::prose(a["text"].as_str().unwrap_or_default(), true)), at, None)),
            "folder" => drop(self.bring(Stuff::Folder(entries(paths(a))), at, None)),
            // It has no hand to come to: it stays there.
            _ => {
                // By its id or its name, wherever the model has written that.
                let drawer: Json = serde_json::from_str(&self.drawer()).unwrap_or_default();
                let says = |g: &&Json| [Some(kind), a["name"].as_str()].into_iter().flatten().any(|t| [&g["id"], &g["label"]].iter().any(|x| x.as_str().is_some_and(|x| x.eq_ignore_ascii_case(t.trim()))));
                let gizmo = drawer["gizmos"].as_array().into_iter().flatten().find(says).and_then(|g| g["id"].as_str());
                self.take(gizmo.ok_or("kind has to be text, folder, or the id of a gizmo; look lists them")?, 1, at, None)?;
            }
        }
        if self.writing == Some(id) {
            self.writing = None;
        }
        self.agent_marks(id);
        if matches!(kind, "text" | "folder")
            && let Some(o) = self.objects.get_mut(&id)
        {
            o.given = given.map(|n| if kind == "text" && !n.contains('.') { format!("{n}.txt") } else { n });
            o.describe();
            self.reshape(id);
            self.relist(id);
        }
        Ok(id)
    }

    fn agent_sets(&mut self, id: u32, a: &Json) -> Result<String, String> {
        let what = a["what"].as_str().ok_or("what is missing")?.to_string();
        let value = a["value"].as_str().map(String::from).or_else(|| a["value"].as_number().map(|n| n.to_string())).unwrap_or_default();
        let o = self.objects.get_mut(&id).filter(|o| o.body.real()).ok_or("there is no such object")?;
        if o.busy {
            return Err("it is busy".into());
        }
        // What the user has written or put together is not replaced.
        if matches!(what.as_str(), "text" | "files") && o.precious().is_some() && self.by_agent.get(&id) != Some(&print(&o.stuff)) {
            return Err("the user has changed it: make a new object instead".into());
        }
        match (&mut o.stuff, what.as_str()) {
            (Stuff::Text(t), "text") => *t = TextBox::prose(&value, true),
            (Stuff::Folder(f), "files") => *f = entries(paths(a)),
            (Stuff::Text(_) | Stuff::Folder(_), "name") => o.given = Some(name::check(&value)?),
            (Stuff::Files, _) => return Err("that is a real file or folder: it is not changed here".into()),
            (Stuff::Gizmo(g), _) => {
                if let Some(i) = g.input(&what) {
                    let input = &g.inputs[i];
                    match input.design.takes {
                        Takes::Choice if !input.choices.iter().any(|c| c.id == value) => return Err("that is not one of its choices; describe lists them".into()),
                        Takes::Choice | Takes::Text => {}
                        _ => return Err(format!("{}: use connect", input.design.wants())),
                    }
                    self.entered(id, i, value);
                } else if let Some(s) = g.settings().iter().find(|s| s.id == what) {
                    if s.fixed.is_some() || s.picks.dim.contains(&value) || !s.choices.iter().any(|c| c.id == value) {
                        return Err("that can't be chosen now; describe lists the choices".into());
                    }
                    self.set(id, what, value);
                } else {
                    return Err("it has no such input or setting; describe lists them".into());
                }
                return Ok("It is set.".into());
            }
            _ => return Err("only text, name and files can be set there".into()),
        }
        o.describe();
        self.agent_marks(id);
        self.reshape(id);
        self.relist(id);
        Ok("It is set.".into())
    }

    /// Files that need not be objects. Nothing is taken out, so it may be the user's folder, too.
    fn agent_adds(&mut self, id: u32, files: Vec<PathBuf>) -> Result<String, String> {
        if files.is_empty() {
            return Err("files is missing".into());
        }
        let o = self.objects.get_mut(&id).filter(|o| o.body.real()).ok_or("there is no such object")?;
        if o.busy {
            return Err("it is busy".into());
        }
        // Only what is all the agent's own may be replaced or put away by it later.
        let own = self.by_agent.get(&id) == Some(&print(&o.stuff));
        let Stuff::Folder(all) = &mut o.stuff else { return Err("that is not a temporary folder; look lists them".into()) };
        for e in entries(files) {
            if !all.iter().any(|f| f.path == e.path) {
                all.push(e);
            }
        }
        let count = all.len();
        o.describe();
        if own {
            self.agent_marks(id);
        }
        self.reshape(id);
        self.relist(id);
        Ok(format!("Object {id} now holds {count} {}.", if count == 1 { "file" } else { "files" }))
    }

    fn agent_connects(&mut self, from: u32, to: u32, input: Option<&str>) -> Result<String, String> {
        let real = |id: u32| self.objects.get(&id).filter(|o| o.body.real() && !o.busy).ok_or(format!("there is no object {id}, or it is busy"));
        let (a, b) = (real(from)?, real(to)?);
        match &b.stuff {
            Stuff::Folder(_) if self.copy_target(from, to) => self.remember(to, from),
            Stuff::Folder(_) => return Err("only files can go into it, and not twice".into()),
            Stuff::Gizmo(g) => {
                let fit = inputs_for(b, a);
                let i = match input {
                    Some(i) => g.input(i).filter(|i| fit.contains(i)),
                    None => fit.first().copied(),
                };
                let i = i.ok_or("it doesn't fit there; describe says what the inputs take")?;
                // Never to be moved: that would change the user's files.
                self.give(from, to, i, false, false);
            }
            _ => return Err("it would be written to the disk there: the user has to drag it".into()),
        }
        Ok("They are connected.".into())
    }

    fn agent_runs(&mut self, id: u32) -> Result<String, String> {
        let goal = {
            let g = self.gizmo(id).ok_or("that is not a gizmo")?;
            if let Some(n) = &g.needs {
                return Err(format!("it is not ready: {}", n.text));
            }
            if g.design.run.is_none() || g.gun.is_some() {
                return Err("it has no action that you can start".into());
            }
            if g.inputs.iter().any(|i| i.design.moves && i.set()) {
                return Err("it changes the files it is given: the user has to start it".into());
            }
            g.goal.clone()
        };
        let writes = match goal {
            Goal::Folder(_) => true,
            Goal::Object(o) => self.objects.get(&o).is_some_and(|o| matches!(o.stuff, Stuff::Files)),
            _ => false,
        };
        if writes {
            return Err("its results go into a real folder: the user has to start it".into());
        }
        self.activate(1, id);
        Ok("It has started. Its results come as new objects; tell the user, don't wait.".into())
    }

    fn agent_moves(&mut self, id: u32, to: &str, head: Pose) -> Result<String, String> {
        let o = self.objects.get_mut(&id).filter(|o| o.body.real()).ok_or("there is no such object")?;
        if o.body.holder().is_some() {
            return Err("the user holds it".into());
        }
        let away = (o.body.pos - head.0).with_y(0.0).normalize_or(Vec3::NEG_Z);
        let at = match to {
            "here" => front(head, 0.0),
            "left" => o.body.pos - away.cross(Vec3::Y) * 0.3,
            "right" => o.body.pos + away.cross(Vec3::Y) * 0.3,
            "up" => o.body.pos + Vec3::Y * 0.25,
            "down" => o.body.pos - Vec3::Y * 0.25,
            "away" => o.body.pos + away * 0.4,
            // Not into the face.
            "closer" => o.body.pos - away * 0.4_f32.min((o.body.pos - head.0).with_y(0.0).length() - 0.4).max(0.0),
            _ => return Err("to is one of here, left, right, up, down, closer, away".into()),
        };
        o.body.rot = object::facing(at, head.0);
        o.body.state = State::Arriving { to: at };
        Ok("It is on its way.".into())
    }

    fn agent_puts_away(&mut self, id: u32) -> Result<String, String> {
        let o = self.objects.get(&id).filter(|o| o.body.real()).ok_or("there is no such object")?;
        if o.body.holder().is_some() || o.busy {
            return Err("the user holds it, or it is busy".into());
        }
        // Its own, as it made it, may go.
        let own = self.by_agent.get(&id).is_some_and(|p| *p == print(&o.stuff));
        if own {
            self.objects.get_mut(&id).unwrap().body.vanish(self.now);
            return Ok("It is put away.".into());
        }
        if let Some(why) = o.precious() {
            return Err(format!("{why}. The user has to put it away"));
        }
        self.dismiss_object(1, id);
        Ok("It is put away.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Rig, names, open_folder, place};
    use super::*;

    const HEAD: Vec3 = Vec3::new(0.0, 1.6, 0.0);

    fn call(r: &mut Rig, name: &str, a: Json) -> Result<String, String> {
        let done = r.files.agent_call(name, &a, Some((HEAD, Quat::IDENTITY)));
        r.run(&[], 90);
        done
    }

    /// The object that was made last.
    fn made(r: &Rig) -> u32 {
        r.files.next - 1
    }

    #[test]
    fn what_the_agent_works_on_is_found_in_the_room() {
        let dir = place("hands-laser");
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let mut r = Rig::new();
        let file = |p: &std::path::Path| Touched::File(p.into());
        assert!(r.files.in_room(&file(&a)).is_none());
        let id = r.real(vec![a.clone()], HEAD - Vec3::Z);
        let on = r.files.in_room(&file(&a)).unwrap();
        assert!(on.middle.distance(r.body(id).pos) < 0.05 && on.edge.len() == 4);
        assert_eq!(r.files.in_room(&Touched::Object(id)), Some(on));
        assert!(r.files.in_room(&file(&b)).is_none() && r.files.in_room(&Touched::Object(id + 9)).is_none());
        call(&mut r, "make", json!({ "kind": "text", "text": "x" })).unwrap();
        assert_eq!(r.files.newest(), Touched::Object(made(&r)));
        assert!(r.files.in_room(&r.files.newest()).is_some());
        std::fs::remove_dir_all(dir).unwrap();
        // In an open folder.
        let (r, dir) = open_folder("hands-laser-open", 3);
        let all = r.files.in_room(&file(&dir)).unwrap();
        let at = |n: &str| r.files.in_room(&file(&dir.join(n))).expect("a file in the open folder");
        assert!(at("000.txt").middle.distance(at("001.txt").middle) > 0.01);
        assert!(at("000.txt").middle.distance(all.middle) < r.body(1).half.length());
        assert!(r.files.in_room(&file(&dir.join("003.txt"))).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn it_makes_temporary_things_before_the_user_and_puts_only_its_own_away() {
        let dir = place("hands-make");
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let before = names(&dir);
        let mut r = Rig::new();
        call(&mut r, "make", json!({ "kind": "text", "name": "List", "text": "eggs" })).unwrap();
        let text = made(&r);
        assert_eq!((r.files.agent_name(text).as_str(), r.body(text).pos.z < HEAD.z), ("List.txt", true));
        call(&mut r, "make", json!({ "kind": "folder", "name": "Both", "files": [a, b] })).unwrap();
        let folder = made(&r);
        let told: Json = serde_json::from_str(&call(&mut r, "describe", json!({ "id": folder })).unwrap()).unwrap();
        assert_eq!((told["name"].as_str(), told["holds"]["count"].as_u64()), (Some("Both"), Some(2)));
        assert_eq!(names(&dir), before, "nothing is written");
        let seen: Json = serde_json::from_str(&call(&mut r, "look", json!({})).unwrap()).unwrap();
        assert_eq!(seen["objects"].as_array().unwrap().len(), 2);
        assert!(!seen["gizmos_to_make"].as_array().unwrap().is_empty());
        // What the user has written since stays.
        call(&mut r, "set", json!({ "id": text, "what": "text", "value": "eggs, milk" })).unwrap();
        if let Stuff::Text(t) = &mut r.files.objects.get_mut(&text).unwrap().stuff {
            t.say("tea");
        }
        assert!(call(&mut r, "set", json!({ "id": text, "what": "text", "value": "" })).is_err());
        assert!(call(&mut r, "put_away", json!({ "id": text })).is_err());
        call(&mut r, "put_away", json!({ "id": folder })).unwrap();
        assert!(!r.files.objects.contains_key(&folder) && r.files.objects.contains_key(&text));
        call(&mut r, "make", json!({ "kind": "gizmo", "name": seen["gizmos_to_make"][0]["name"] })).unwrap();
        assert!(call(&mut r, "make", json!({ "kind": "no such gizmo" })).is_err() && call(&mut r, "describe", json!({ "id": 99 })).is_err());
    }

    #[test]
    fn it_moves_objects_but_not_out_of_a_hand() {
        let mut r = Rig::new();
        call(&mut r, "make", json!({ "kind": "text", "text": "x" })).unwrap();
        let id = made(&r);
        let was = r.body(id).pos;
        call(&mut r, "move", json!({ "id": id, "to": "left" })).unwrap();
        assert!((r.body(id).pos.x - (was.x - 0.3)).abs() < 0.03, "{was} {}", r.body(id).pos);
        call(&mut r, "move", json!({ "id": id.to_string(), "to": "here" })).unwrap();
        assert!(r.body(id).pos.distance(was) < 0.03);
        for _ in 0..5 {
            call(&mut r, "move", json!({ "id": id, "to": "closer" })).unwrap();
        }
        assert!(r.body(id).pos.distance(HEAD) > 0.35);
        let at = (r.body(id).pos, Quat::IDENTITY);
        r.files.objects.get_mut(&id).unwrap().body.grip(1, at);
        assert!(r.files.agent_call("move", &json!({ "id": id, "to": "up" }), None).is_err());
    }

    #[test]
    fn it_puts_files_into_a_temporary_folder_never_into_a_real_one() {
        let dir = place("hands-connect");
        let (f, real) = (dir.join("f.txt"), dir.join("real"));
        std::fs::write(&f, "f").unwrap();
        std::fs::create_dir(&real).unwrap();
        let mut r = Rig::new();
        let file = r.real(vec![f], Vec3::new(0.5, 1.2, -1.0));
        let folder = r.real(vec![real.clone()], Vec3::new(-0.5, 1.2, -1.0));
        call(&mut r, "make", json!({ "kind": "folder" })).unwrap();
        let ours = made(&r);
        call(&mut r, "connect", json!({ "from": file, "to": ours })).unwrap();
        assert!(matches!(&r.files.objects[&ours].stuff, Stuff::Folder(f) if f.len() == 1));
        assert!(call(&mut r, "connect", json!({ "from": file, "to": folder })).is_err());
        assert!(call(&mut r, "connect", json!({ "from": ours, "to": folder })).is_err());
        assert!(call(&mut r, "set", json!({ "id": file, "what": "name", "value": "x" })).is_err());
        assert!(names(&real).is_empty());
    }

    #[test]
    fn it_adds_files_to_a_folder_that_is_there() {
        let dir = place("hands-add");
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let mut r = Rig::new();
        call(&mut r, "make", json!({ "kind": "folder", "name": "Ours" })).unwrap();
        let ours = made(&r);
        for f in [&a, &b, &a] {
            call(&mut r, "add", json!({ "id": ours, "files": [f] })).unwrap();
        }
        assert!(matches!(&r.files.objects[&ours].stuff, Stuff::Folder(f) if f.iter().map(|e| &e.path).eq([&a, &b])));
        assert_eq!((made(&r), r.files.agent_name(ours).as_str()), (ours, "Ours"), "no other folder is made");
        // With something of the user's in it, it is not the agent's to put away, also after it has added to it.
        let theirs = r.real(vec![dir.clone()], Vec3::new(0.5, 1.2, -1.0));
        r.files.remember(ours, theirs);
        let file = dir.join("c.txt");
        std::fs::write(&file, "c").unwrap();
        let before = names(&dir);
        call(&mut r, "add", json!({ "id": ours, "files": [file] })).unwrap();
        assert!(call(&mut r, "put_away", json!({ "id": ours })).is_err());
        assert!(call(&mut r, "add", json!({ "id": theirs, "files": [a] })).is_err() && call(&mut r, "add", json!({ "id": ours })).is_err());
        assert_eq!(names(&dir), before, "nothing is written");
    }

    #[test]
    fn it_shows_a_folder_in_the_file_manager() {
        let dir = place("hands-show");
        let mut r = Rig::new();
        call(&mut r, "show", json!({ "path": dir })).unwrap();
        r.files.show_page(true);
        r.run(&[], 5);
        assert!(matches!(r.files.on_shown_page(1), Some(crate::agent::sight::Subject::Page { folder, .. }) if folder == dir) || r.files.browser.last_crumb().starts_with("files:c:"));
    }
}
