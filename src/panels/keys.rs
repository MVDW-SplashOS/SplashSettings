//! Rows that show a key of gsettings and change it: most of what a desktop
//! setting is. Whoever follows the key (SplashShell, GTK) does the work.

use crate::gui::{self, Config};
use crate::input::{Values, Writer};
use adw::prelude::*;
use gtk::glib::Variant;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

type Show = Box<dyn Fn(&HashMap<&'static str, Values>)>;

pub struct Keys {
    cfg: Rc<Config>,
    writer: Rc<Writer>,
    syncing: Rc<Cell<bool>>,
    schemas: RefCell<Vec<&'static str>>,
    show: RefCell<Vec<Show>>,
}

impl Keys {
    pub fn new(cfg: &Rc<Config>) -> Rc<Keys> {
        Rc::new(Keys { cfg: cfg.clone(), writer: Writer::new(cfg), syncing: Rc::default(), schemas: RefCell::default(), show: RefCell::default() })
    }

    /// What changes the key, unless the row is only being filled in.
    fn change(&self, row: &impl IsA<gtk::Widget>, schema: &'static str, key: &'static str) -> impl Fn(&Variant) {
        if !self.schemas.borrow().contains(&schema) {
            self.schemas.borrow_mut().push(schema);
        }
        let (writer, syncing, row) = (self.writer.clone(), self.syncing.clone(), row.as_ref().downgrade());
        move |value| {
            if !syncing.get() && !writer.set(schema, key, value) {
                if let Some(r) = row.upgrade() {
                    gui::toast(&r, "The setting could not be changed");
                }
            }
        }
    }

    /// `on`: the value of the key when the switch is on.
    pub fn switch(&self, row: &adw::SwitchRow, schema: &'static str, key: &'static str, on: bool) {
        let change = self.change(row, schema, key);
        row.connect_active_notify(move |r| change(&(r.is_active() == on).to_variant()));
        let row = row.clone();
        self.show.borrow_mut().push(Box::new(move |all| {
            // an older image does not have the key
            row.set_visible(all[schema].has(key));
            row.set_active(all[schema].flag(key, !on) == on);
        }));
    }

    /// A choice of values. One that is not among them is there as "Custom"
    /// for as long as it is the value.
    pub fn combo(&self, row: &adw::ComboRow, schema: &'static str, key: &'static str, choices: &[(Variant, &str)]) {
        let names = gtk::StringList::new(&choices.iter().map(|c| c.1).collect::<Vec<_>>());
        row.set_model(Some(&names));
        let values: Rc<Vec<Variant>> = Rc::new(choices.iter().map(|c| c.0.clone()).collect());
        let change = self.change(row, schema, key);
        let v = values.clone();
        row.connect_selected_notify(move |r| {
            if let Some(value) = v.get(r.selected() as usize) {
                change(value);
            }
        });
        let row = row.clone();
        self.show.borrow_mut().push(Box::new(move |all| {
            row.set_visible(all[schema].has(key));
            let now = all[schema].value(key, values[0].type_());
            let at = now.and_then(|n| values.iter().position(|v| *v == n));
            let most = values.len() as u32;
            if at.is_none() && names.n_items() == most {
                names.append("Custom");
            }
            row.set_selected(at.map_or(most, |i| i as u32));
            if at.is_some() && names.n_items() > most {
                names.remove(most);
            }
        }));
    }

    pub fn refresh(&self) {
        let all: HashMap<&'static str, Values> = self.schemas.borrow().iter().map(|s| (*s, Values::read(&*self.cfg.sys, s))).collect();
        self.syncing.set(true);
        self.show.borrow().iter().for_each(|f| f(&all));
        self.syncing.set(false);
    }
}

pub fn switch(title: &str, subtitle: &str) -> adw::SwitchRow {
    adw::SwitchRow::builder().title(title).subtitle(subtitle).build()
}

pub fn combo(title: &str, subtitle: &str) -> adw::ComboRow {
    adw::ComboRow::builder().title(title).subtitle(subtitle).build()
}
