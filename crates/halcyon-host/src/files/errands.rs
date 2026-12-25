//! What objects ask of others: files of whoever added an item to their menu, and gizmos of an agent.

use std::collections::HashMap;
use std::path::PathBuf;

use super::gizmo::{Ask, Told};
use super::menu::{Chosen, Item, Panel, items_for};
use super::{Feel, Files, NOTE_S, PROBLEM_S, Stuff};
use crate::agent::team::Team;
use crate::agent::{AgentState, Backend};

/// A job that an item of the file menu began.
pub(super) struct Errand {
    pub job: u64,
    pub maker: usize,
    /// The files it was chosen for.
    pub object: u32,
    pub hand: usize,
}

/// Something that an agent is to do for a gizmo. The user has agreed.
pub(super) struct Task {
    pub maker: usize,
    pub object: u32,
    pub task: String,
}

/// Which of the added items are for which files, as far as that is known.
#[derive(Default)]
pub(super) struct Offers {
    count: u64,
    open: HashMap<u64, (u32, String)>,
    /// What the text box of the item starts with.
    known: HashMap<(u32, String), String>,
}

impl Files {
    // ---- added items

    /// The items of these files, with those that are for them as far as is known.
    pub(super) fn file_items(&self, id: u32) -> Vec<Item> {
        let Some(o) = self.objects.get(&id) else { return Vec::new() };
        let added: Vec<Item> = self.added.iter().cloned().chain(self.makers.iter().flat_map(|m| m.items())).collect();
        let mut items = items_for(&added, &o.files, &o.about);
        items.retain_mut(|i| {
            if !i.applies.asks {
                return true;
            }
            let known = self.offers.known.get(&(id, i.id.clone()));
            if let (Some(text), Some(Panel::Text { start, .. })) = (known, &mut i.panel) {
                *start = Some(text.clone());
            }
            known.is_some()
        });
        items
    }

    /// Asks which of the added items are for these files. The menu gets them as the answers come.
    pub(super) fn ask_offers(&mut self, id: u32) {
        let objects = &self.objects;
        self.offers.known.retain(|k, _| objects.contains_key(&k.0));
        self.offers.open.retain(|_, o| objects.contains_key(&o.0));
        let Some(o) = self.objects.get(&id).filter(|o| matches!(o.stuff, Stuff::Files)) else { return };
        for k in 0..self.makers.len() {
            for i in self.makers[k].items().into_iter().filter(|i| i.applies.asks && i.applies.to(&o.files, &o.about)) {
                self.offers.count += 1;
                self.offers.open.insert(self.offers.count, (id, i.id.clone()));
                self.makers[k].ask(Ask::Offers { number: self.offers.count, item: i.id, files: o.files.clone() });
            }
        }
    }

    #[cfg(test)]
    pub(super) fn offers_open(&self) -> usize {
        self.offers.open.len()
    }

    pub(super) fn offered(&mut self, number: u64, yes: bool, text: String) {
        let Some(key) = self.offers.open.remove(&number) else { return };
        let id = key.0;
        let was = if yes { self.offers.known.insert(key, text.clone()) } else { self.offers.known.remove(&key) };
        if was.is_some() == yes && was.is_none_or(|w| w == text) {
            return;
        }
        let items = self.menu_items(id);
        if let Some((_, m)) = self.menu.as_mut().filter(|m| m.0 == id && m.1.alone.is_none() && m.1.settings.is_none()) {
            m.replace(items);
        }
    }

    /// An added item was chosen for files.
    pub(super) fn begin_errand(&mut self, hand: usize, id: u32, chosen: Chosen) {
        let Some(maker) = self.makers.iter().position(|m| m.items().iter().any(|i| i.id == chosen.item)) else {
            return log::info!("[files] an added item was chosen for object {id}");
        };
        let Some(o) = self.objects.get(&id) else { return };
        let files = o.files.clone();
        self.temp.used(&files);
        self.jobs += 1;
        let job = self.jobs;
        self.errands.push(Errand { job, maker, object: id, hand });
        self.makers[maker].ask(Ask::Item { job, item: chosen.item, choice: chosen.choice, files });
        log::info!("[files] an added item was chosen for object {id}");
    }

    pub(super) fn errand_failed(&mut self, at: usize, text: &str) {
        let e = self.errands.remove(at);
        let now = self.now;
        if let Some(o) = self.objects.get_mut(&e.object).filter(|_| !text.is_empty()) {
            o.tell(text, true, now, PROBLEM_S);
        }
        self.feel.push(Feel::Refuse(e.hand));
    }

    /// In the file manager on the dashboard.
    pub(super) fn show_folder(&mut self, id: u32, folder: PathBuf) {
        let now = self.now;
        if let Some(o) = self.objects.get_mut(&id) {
            o.tell("Opened in Files on the dashboard", false, now, NOTE_S);
        }
        self.browser.visit(folder, now);
    }

    // ---- a gizmo that is spoken to

    /// The gizmo in this hand, or that its laser is on, if it can be spoken to.
    pub(super) fn listener(&self, hand: usize) -> Option<u32> {
        let speaks = |id: &u32| self.objects.get(id).is_some_and(|o| o.body.real() && matches!(&o.stuff, Stuff::Gizmo(g) if g.extra.speak));
        let held = self.objects.iter().find(|(_, o)| o.body.holder() == Some(hand)).map(|(id, _)| *id);
        held.or(self.over[hand]).filter(speaks)
    }

    /// Text for a gizmo, which begins with it at once.
    pub(super) fn tell_gizmo(&mut self, id: u32, hand: usize, text: &str) -> Result<(), String> {
        self.jobs += 1;
        let job = self.jobs;
        let g = self.gizmo(id).ok_or("it is gone")?;
        if let Some(n) = g.needs.as_ref().filter(|n| n.input.is_some()) {
            return Err(if n.text.is_empty() { "it is not set up yet".into() } else { n.text.clone() });
        }
        g.jobs.push((job, hand));
        let maker = g.maker;
        self.makers[maker].ask(Ask::Spoken { job, object: id, text: text.trim().into() });
        self.feel.push(Feel::Click(hand));
        log::info!("[files] object {id} was given a text");
        Ok(())
    }

    // ---- an agent for the gizmos

    /// Once per frame: gives the chosen agent what gizmos want of it, one after the other, and tells
    /// them what became of it.
    pub fn tend_agent(&mut self, team: &mut Team) {
        if let Some((maker, object, whose)) = self.with_agent {
            if team.engaged(whose) {
                return;
            }
            self.with_agent = None;
            let failed = team.get(whose).is_none_or(|a| a.state == AgentState::Error);
            self.makers[maker].ask(Ask::Task { object, state: if failed { Told::Failed } else { Told::Done } });
        }
        if self.tasks.is_empty() {
            return;
        }
        // It isn't passed on to another agent: which one hears of it is the user's choice.
        let (whose, why) = match team.selected() {
            None => (None, "No agent is on"),
            Some(Backend::Local) => (None, "The local agent can only answer questions. Choose another one for this"),
            other => (other, ""),
        };
        let Some(whose) = whose else {
            for t in std::mem::take(&mut self.tasks) {
                self.tell(t.object, why);
                self.makers[t.maker].ask(Ask::Task { object: t.object, state: Told::Failed });
            }
            return;
        };
        if team.engaged(whose) {
            return;
        }
        let t = self.tasks.remove(0);
        if !self.objects.contains_key(&t.object) {
            return;
        }
        let waits = team.ask(whose, &t.task, "The user pressed a button on a gizmo for this. They didn't say it.").err().flatten();
        self.makers[t.maker].ask(Ask::Task { object: t.object, state: Told::Started });
        self.with_agent = Some((t.maker, t.object, whose));
        let (now, news) = (self.now, waits.map_or_else(|| format!("{} has it", whose.label()), |o| format!("{} waits until {} is done", whose.label(), o.label())));
        if let Some(o) = self.objects.get_mut(&t.object) {
            o.tell(&news, false, now, NOTE_S);
        }
        log::info!("[files] a task of object {} is with an agent", t.object);
    }
}
