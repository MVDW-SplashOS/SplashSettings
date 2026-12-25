//! Registry: every setting of the system, the kernel and the desktop, in
//! folders - what regedit is for Windows. A tree on the left, the folder's
//! settings on the right, its path above them. `registry` (the program) does
//! the work and asks for a password when it needs one.

use crate::gui::{self, Config};
use crate::registry::{self as reg, Folder, Kind, Listing, Value};
use crate::sys::Out;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

const HOME: &str = "/";

#[derive(Clone, Debug, PartialEq)]
pub enum View {
    Folder(String),
    Found(String),
    Changes,
}

/// A folder in the tree.
struct Node {
    folder: Folder,
    /// what is in it; filled when it is opened
    children: gio::ListStore,
    loaded: Cell<bool>,
}

fn node(o: &impl IsA<glib::Object>) -> Option<glib::BoxedAnyObject> {
    o.clone().upcast::<glib::Object>().downcast::<gtk::TreeListRow>().ok()?.item().and_downcast()
}

pub struct Registry {
    cfg: Rc<Config>,
    me: Weak<Registry>,
    pub page: adw::NavigationPage,
    split: adw::OverlaySplitView,
    pub path: gtk::Entry,
    up: gtk::Button,
    search_bar: gtk::SearchBar,
    pub search: gtk::SearchEntry,
    pub tree: gtk::SingleSelection,
    tree_view: gtk::ListView,
    /// filled when the page is opened
    roots: gio::ListStore,
    /// "list", "status" or "wait"
    pub stack: gtk::Stack,
    list: gtk::Box,
    scroll: gtk::ScrolledWindow,
    pub status: adw::StatusPage,
    pub unlock: gtk::Button,
    add: gio::SimpleAction,
    pub view: RefCell<View>,
    pub shown: RefCell<Listing>,
    pub rows: RefCell<Vec<adw::ActionRow>>,
    /// this folder was unlocked: read it as an administrator again
    unlocked: Cell<bool>,
    /// answers to older questions are not shown
    asked: Cell<u64>,
    /// the tree follows the page, not somebody's click
    following: Cell<bool>,
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(classes).build()
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

impl Registry {
    pub fn new(cfg: &Rc<Config>) -> Rc<Registry> {
        let header = adw::HeaderBar::new();
        let side = gtk::ToggleButton::builder().icon_name("sidebar-show-symbolic").tooltip_text("Folders").build();
        header.pack_start(&side);
        let menu = gio::Menu::new();
        menu.append(Some("_Add Setting…"), Some("registry.add"));
        menu.append(Some("_Copy Path"), Some("registry.copy"));
        let more = gio::Menu::new();
        more.append(Some("Show C_hanges"), Some("registry.changes"));
        menu.append_section(None, &more);
        header.pack_end(&gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text("More").menu_model(&menu).build());
        let find = gtk::ToggleButton::builder().icon_name("edit-find-symbolic").tooltip_text("Search in the Registry").build();
        header.pack_end(&find);

        let up = gtk::Button::builder().icon_name("go-up-symbolic").tooltip_text("Folder Above").css_classes(["flat"]).build();
        let path = gtk::Entry::builder().hexpand(true).input_purpose(gtk::InputPurpose::Url).input_hints(gtk::InputHints::NO_SPELLCHECK).build();
        path.update_property(&[gtk::accessible::Property::Label("Path")]);
        let place = gtk::Box::builder().spacing(6).margin_start(6).margin_end(6).margin_bottom(6).build();
        place.append(&up);
        place.append(&path);
        let search = gtk::SearchEntry::builder().placeholder_text("Search names, values and descriptions").hexpand(true).build();
        let search_bar = gtk::SearchBar::builder().child(&adw::Clamp::builder().maximum_size(500).child(&search).hexpand(true).build()).build();
        search_bar.connect_entry(&search);
        find.bind_property("active", &search_bar, "search-mode-enabled").bidirectional().sync_create().build();

        let roots = gio::ListStore::new::<glib::BoxedAnyObject>();
        let tree = gtk::SingleSelection::builder().autoselect(false).can_unselect(true).build();
        let tree_view = gtk::ListView::builder().model(&tree).css_classes(["navigation-sidebar"]).build();
        tree_view.update_property(&[gtk::accessible::Property::Label("Folders")]);
        let side_scroll = gtk::ScrolledWindow::builder().child(&tree_view).vexpand(true).build();

        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(12).margin_bottom(24).margin_start(12).margin_end(12).build();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&adw::Clamp::builder().maximum_size(720).child(&list).build()).build();
        let unlock = gtk::Button::builder().label("_Unlock…").use_underline(true).halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).build();
        let status = adw::StatusPage::builder().child(&unlock).build();
        let stack = gtk::Stack::new();
        stack.add_named(&scroll, Some("list"));
        stack.add_named(&status, Some("status"));
        stack.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("wait"));
        stack.set_visible_child_name("wait");

        let split = adw::OverlaySplitView::builder().sidebar(&side_scroll).content(&stack).min_sidebar_width(200.0).max_sidebar_width(280.0).sidebar_width_fraction(0.34).build();
        split.bind_property("show-sidebar", &side, "active").bidirectional().sync_create().build();
        // the tree over the settings when there is no room for both
        let narrow = adw::BreakpointBin::builder().width_request(280).height_request(200).child(&split).build();
        let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 560.0, adw::LengthUnit::Sp));
        bp.add_setter(&split, "collapsed", Some(&true.to_value()));
        narrow.add_breakpoint(bp);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&place);
        view.add_top_bar(&search_bar);
        view.set_top_bar_style(adw::ToolbarStyle::RaisedBorder);
        view.set_content(Some(&narrow));
        let page = adw::NavigationPage::new(&view, "Registry");

        let actions = gio::SimpleActionGroup::new();
        let add = gio::SimpleAction::new("add", None);
        let r = Rc::new_cyclic(|me: &Weak<Registry>| Registry { roots, cfg: cfg.clone(), me: me.clone(), page, split, path, up, search_bar, search, tree, tree_view, stack, list, scroll, status, unlock, add, view: RefCell::new(View::Folder(HOME.into())), shown: RefCell::default(), rows: RefCell::default(), unlocked: Cell::new(false), asked: Cell::new(0), following: Cell::new(false) });

        actions.add_action(&r.add);
        let on = |f: fn(&Registry)| {
            let me = r.me.clone();
            move || {
                if let Some(r) = me.upgrade() {
                    f(&r);
                }
            }
        };
        let f = on(Registry::add_setting);
        r.add.connect_activate(move |_, _| f());
        for (name, f) in [("copy", on(|r| {
            r.page.clipboard().set_text(&r.path.text());
            gui::toast(&r.page, "Path copied");
        })), ("changes", on(|r| r.open(View::Changes))), ("path", on(|r| {
            r.path.grab_focus();
        }))] {
            let a = gio::SimpleAction::new(name, None);
            a.connect_activate(move |_, _| f());
            actions.add_action(&a);
        }
        r.page.insert_action_group("registry", Some(&actions));
        let keys = gtk::ShortcutController::new();
        keys.set_scope(gtk::ShortcutScope::Managed);
        keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string("<Control>l"), Some(gtk::NamedAction::new("registry.path"))));
        let f = on(Registry::go_up);
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Alt>Up"),
            Some(gtk::CallbackAction::new(move |_, _| {
                f();
                glib::Propagation::Stop
            })),
        ));
        r.page.add_controller(keys);

        let f = on(Registry::go_up);
        r.up.connect_clicked(move |_| f());
        let f = on(|r| r.go(&reg::typed(&r.path.text())));
        r.path.connect_activate(move |_| f());
        let f = on(|r| {
            let text = r.search.text().trim().to_string();
            match (r.search_bar.is_search_mode(), text.is_empty()) {
                (true, false) => r.open(View::Found(text)),
                // back to the folder
                _ if matches!(*r.view.borrow(), View::Found(_)) => {}
                _ => return,
            }
            if text_is_gone(r) {
                r.go(&r.shown_folder());
            }
        });
        let g = f.clone();
        r.search.connect_search_changed(move |_| f());
        r.search_bar.connect_search_mode_enabled_notify(move |_| g());
        let f = on(|r| r.load(true));
        r.unlock.connect_clicked(move |_| f());

        r.make_tree(r.roots.clone());
        r
    }

    fn make_tree(&self, roots: gio::ListStore) {
        let me = self.me.clone();
        let model = gtk::TreeListModel::new(roots, false, false, move |o| {
            let o = o.downcast_ref::<glib::BoxedAnyObject>()?;
            let n = o.borrow::<Node>();
            if !n.folder.folders {
                return None;
            }
            if !n.loaded.get() {
                me.upgrade()?.grow(&n.children, n.folder.path.clone(), Some(o.clone()));
            }
            Some(n.children.clone().upcast())
        });
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let line = gtk::Box::builder().spacing(6).build();
            line.append(&gtk::Image::from_icon_name("folder-symbolic"));
            line.append(&gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build());
            let expander = gtk::TreeExpander::builder().child(&line).build();
            item.downcast_ref::<gtk::ListItem>().expect("a list").set_child(Some(&expander));
        });
        factory.connect_bind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list");
            let (Some(row), Some(expander)) = (item.item().and_downcast::<gtk::TreeListRow>(), item.child().and_downcast::<gtk::TreeExpander>()) else { return };
            expander.set_list_row(Some(&row));
            if let (Some(n), Some(l)) = (node(&row), expander.child().and_then(|c| c.last_child()).and_downcast::<gtk::Label>()) {
                let n = n.borrow::<Node>();
                l.set_label(&n.folder.name);
                expander.set_tooltip_text(Some(if n.folder.description.is_empty() { &n.folder.name } else { &n.folder.description }));
            }
        });
        self.tree_view.set_factory(Some(&factory));
        self.tree.set_model(Some(&model));
        let me = self.me.clone();
        self.tree.connect_selected_item_notify(move |t| {
            let Some(r) = me.upgrade().filter(|r| !r.following.get()) else { return };
            let Some(n) = t.selected_item().and_then(|o| node(&o)) else { return };
            let path = n.borrow::<Node>().folder.path.clone();
            if *r.view.borrow() != View::Folder(path.clone()) {
                r.leave_search();
                r.open(View::Folder(path));
            }
            if r.split.is_collapsed() {
                r.split.set_show_sidebar(false);
            }
        });
        // Enter opens a folder and closes it
        self.tree_view.connect_activate(|v, i| {
            if let Some(row) = v.model().and_then(|m| m.item(i)).and_downcast::<gtk::TreeListRow>() {
                row.set_expanded(!row.is_expanded());
            }
        });
    }

    /// Reads what is in a folder of the tree.
    fn grow(&self, into: &gio::ListStore, path: String, of: Option<glib::BoxedAnyObject>) {
        let (into, me) = (into.clone(), self.me.clone());
        self.ask(&["list", &path], move |out| {
            if let Some(o) = of {
                o.borrow::<Node>().loaded.set(true);
            }
            let Some(l) = reg::listing(&out.stdout) else { return };
            let new: Vec<glib::BoxedAnyObject> = l.folders.into_iter().map(|folder| glib::BoxedAnyObject::new(Node { folder, children: gio::ListStore::new::<glib::BoxedAnyObject>(), loaded: Cell::new(false) })).collect();
            into.splice(0, into.n_items(), &new);
            if let Some(r) = me.upgrade() {
                r.follow();
            }
        });
    }

    /// Opens the tree down to the folder that is shown. Goes on when the
    /// folders on the way are read.
    fn follow(&self) {
        let View::Folder(path) = self.view.borrow().clone() else { return };
        self.following.set(true);
        let mut at = gtk::INVALID_LIST_POSITION;
        let mut i = 0;
        while let Some(row) = self.tree.item(i).and_downcast::<gtk::TreeListRow>() {
            let here = node(&row).map(|n| n.borrow::<Node>().folder.path.clone()).unwrap_or_default();
            if reg::within(&path, &here) {
                at = i;
                if here == path {
                    break;
                }
                row.set_expanded(true);
            }
            i += 1;
        }
        self.tree.set_selected(at);
        if at != gtk::INVALID_LIST_POSITION {
            self.tree_view.scroll_to(at, gtk::ListScrollFlags::NONE, None);
        }
        self.following.set(false);
    }

    fn ask(&self, args: &[&str], done: impl FnOnce(Out) + 'static) {
        self.run(&self.cfg.registry, args, done);
    }

    fn run(&self, program: &[String], args: &[&str], done: impl FnOnce(Out) + 'static) {
        let argv: Vec<&str> = program.iter().map(String::as_str).chain(["--json"]).chain(args.iter().copied()).collect();
        self.cfg.spawn(&argv, done);
    }

    fn shown_folder(&self) -> String {
        Some(self.path.text().to_string()).filter(|p| p.starts_with('/')).unwrap_or_else(|| HOME.into())
    }

    fn leave_search(&self) {
        // (its handler looks at the view, which is another one already)
        if self.search_bar.is_search_mode() {
            self.view.replace(View::Folder(self.shown_folder()));
            self.search_bar.set_search_mode(false);
        }
    }

    pub fn go(&self, path: &str) {
        self.leave_search();
        self.open(View::Folder(path.into()));
    }

    fn go_up(&self) {
        let path = match &*self.view.borrow() {
            View::Folder(p) => reg::parent(p).to_string(),
            _ => self.shown_folder(),
        };
        self.go(&path);
    }

    pub fn open(&self, view: View) {
        let other = *self.view.borrow() != view;
        self.view.replace(view);
        if other {
            self.scroll.vadjustment().set_value(0.0);
        }
        self.unlocked.set(false);
        self.load(false);
        self.follow();
    }

    /// Reads what is shown again.
    pub fn refresh(&self) {
        if self.roots.n_items() == 0 {
            self.grow(&self.roots, HOME.into(), None);
        }
        self.load(self.unlocked.get());
    }

    fn load(&self, as_admin: bool) {
        let view = self.view.borrow().clone();
        self.asked.set(self.asked.get() + 1);
        let (n, me, v) = (self.asked.get(), self.me.clone(), view.clone());
        let done = move |out: Out| {
            if let Some(r) = me.upgrade().filter(|r| r.asked.get() == n) {
                r.show(&v, &out, as_admin);
            }
        };
        match &view {
            View::Folder(p) if as_admin => self.run(&["pkexec".into(), "/usr/bin/registry".into()], &["list", p], done),
            View::Folder(p) => self.ask(&["list", p], done),
            View::Found(text) => self.ask(&["search", text], done),
            View::Changes => self.ask(&["changes"], done),
        }
    }

    fn say(&self, icon: &str, title: &str, description: &str, unlock: bool) {
        self.status.set_icon_name(Some(icon));
        self.status.set_title(title);
        self.status.set_description(Some(&glib::markup_escape_text(description)));
        self.unlock.set_visible(unlock);
        self.stack.set_visible_child_name("status");
    }

    fn show(&self, view: &View, out: &Out, as_admin: bool) {
        let l = match view {
            View::Folder(p) => {
                if self.path.text() != *p {
                    self.path.set_text(p);
                }
                self.path.set_position(-1);
                reg::listing(&out.stdout)
            }
            View::Found(_) => reg::found(&out.stdout).map(|(mut l, more)| {
                if more {
                    l.description = "There are more. Type more words to find less.".into();
                }
                l
            }),
            View::Changes => reg::values(&out.stdout).map(|values| Listing { description: "Every setting that is not what it was, of the system and of you.".into(), values, ..Listing::default() }),
        };
        let folder = matches!(view, View::Folder(_));
        self.up.set_sensitive(*view != View::Folder(HOME.into()));
        self.add.set_enabled(folder && l.as_ref().is_some_and(|l| l.extensible && !l.locked));
        let Some(l) = l else {
            if as_admin {
                // the question was closed: still locked
                gui::toast(&self.page, "It is still locked");
                return;
            }
            let why = reg::problem(&out.stderr);
            return self.say("dialog-warning-symbolic", if folder && why.starts_with("There is no") { "Folder Not Found" } else { "Not Available" }, &why, false);
        };
        if l.locked {
            self.shown.replace(l);
            return self.say("system-lock-screen-symbolic", "Administrator Needed", "Only an administrator can read these settings", true);
        }
        if l.values.is_empty() && l.folders.is_empty() {
            match view {
                View::Folder(_) => self.say("folder-symbolic", "No Settings", "Nothing is set here", false),
                View::Found(_) => self.say("edit-find-symbolic", "No Results Found", "Try a different search", false),
                View::Changes => self.say("object-select-symbolic", "No Changes", "Every setting is what it was", false),
            }
            self.shown.replace(l);
            return;
        }
        self.unlocked.set(as_admin);
        self.fill(&l, folder);
        self.shown.replace(l);
        self.stack.set_visible_child_name("list");
    }

    fn fill(&self, l: &Listing, folder: bool) {
        // The row with the focus goes away. Say where the focus goes, or GTK picks the
        // text at the top, selects it, and (4.24) can crash on the row that is gone.
        let focus = self.list.root().and_then(|r| r.focus()).filter(|f| f.is_ancestor(&self.list));
        let row = focus.as_ref().map(|f| {
            let same = self.shown.borrow().path == l.path;
            self.rows.borrow().iter().position(|r| f == r || f.is_ancestor(r)).filter(|_| same).unwrap_or(0)
        });
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        let mut rows = Vec::new();
        let about = gtk::Box::new(gtk::Orientation::Vertical, 6);
        if folder && l.path != HOME {
            about.append(&label(&l.name, &["title-2"]));
        }
        if !l.description.is_empty() {
            about.append(&label(&l.description, &["dim-label"]));
        }
        for (what, text) in [("Cannot be changed", &l.readonly), ("A change counts", &l.effect)] {
            if !text.is_empty() {
                about.append(&label(&format!("{what}: {text}"), &["dim-label"]));
            }
        }
        let from: Vec<&str> = [&l.source, &l.documentation].into_iter().map(String::as_str).filter(|t| !t.is_empty()).collect();
        if !from.is_empty() {
            let from = label(&from.join("  ·  "), &["caption", "dim-label"]);
            from.set_selectable(true);
            about.append(&from);
        }
        if about.first_child().is_some() {
            self.list.append(&about);
        }
        let boxed = || gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        if !l.folders.is_empty() {
            let list = boxed();
            for f in &l.folders {
                let row = adw::ActionRow::builder().use_markup(false).title(&f.name).subtitle(if folder { &f.description } else { &f.path }).subtitle_lines(2).activatable(true).build();
                row.add_prefix(&gtk::Image::from_icon_name("folder-symbolic"));
                row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                let (me, path) = (self.me.clone(), f.path.clone());
                row.connect_activated(move |_| {
                    if let Some(r) = me.upgrade() {
                        r.go(&path);
                    }
                });
                list.append(&row);
                rows.push(row);
            }
            self.list.append(&list);
        }
        if !l.values.is_empty() {
            let list = boxed();
            for v in &l.values {
                let row = self.row(v, folder);
                list.append(&row);
                rows.push(row);
            }
            self.list.append(&list);
        }
        if let Some(r) = row.and_then(|n| rows.get(n).or(rows.first())) {
            r.grab_focus();
        }
        self.rows.replace(rows);
    }

    fn row(&self, v: &Value, folder: bool) -> adw::ActionRow {
        let row = adw::ActionRow::builder().use_markup(false).title(&v.name).title_lines(1).subtitle_lines(if folder { 1 } else { 2 }).tooltip_text(first_line(&v.description)).build();
        let switch = v.switch().filter(|_| folder && v.writable);
        row.set_subtitle(&match (folder, switch) {
            (true, Some(_)) => first_line(&v.description).to_string(),
            (true, None) => v.shown(),
            (false, _) => format!("{}\n{}", v.shown(), reg::parent(&v.path)),
        });
        if v.changed {
            let b = gtk::Button::builder().icon_name("edit-undo-symbolic").tooltip_text("Reset").valign(gtk::Align::Center).css_classes(["flat"]).build();
            let (me, path) = (self.me.clone(), v.path.clone());
            b.connect_clicked(move |b| {
                if let Some(r) = me.upgrade() {
                    b.set_sensitive(false);
                    r.change(vec!["reset".into(), path.clone()], |_| {});
                }
            });
            row.add_suffix(&b);
        }
        let me = self.me.clone();
        let value = v.clone();
        if let Some(on) = switch {
            let s = gtk::Switch::builder().active(on).valign(gtk::Align::Center).build();
            row.add_suffix(&s);
            s.update_property(&[gtk::accessible::Property::Label(&v.name)]);
            s.connect_active_notify(move |s| {
                if let Some(r) = me.upgrade() {
                    s.set_sensitive(false);
                    r.change(vec!["set".into(), value.path.clone(), value.choices[usize::from(!s.is_active())].clone()], |_| {});
                }
            });
        }
        let info = gtk::Image::from_icon_name("go-next-symbolic");
        row.add_suffix(&info);
        row.set_activatable(true);
        let (me, v) = (self.me.clone(), v.clone());
        row.connect_activated(move |_| {
            let Some(r) = me.upgrade() else { return };
            if folder {
                Edit::open(&r, &v);
                return;
            }
            // a change is only a name and a value: ask for the rest
            let (me, v) = (r.me.clone(), v.clone());
            r.ask(&["get", &v.path.clone()], move |out| {
                if let Some(r) = me.upgrade() {
                    Edit::open(&r, &reg::value(&out.stdout).unwrap_or(v));
                }
            });
        });
        row
    }

    /// `set` or `reset`, then everything is read again. `done`: what went
    /// wrong, or nothing.
    pub fn change(&self, args: Vec<String>, done: impl FnOnce(Option<String>) + 'static) {
        let me = self.me.clone();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.ask(&args, move |out| {
            let why = (!out.ok).then(|| reg::problem(&out.stderr));
            if let Some(r) = me.upgrade() {
                // a dialog says it itself
                let dialog = r.page.root().and_downcast::<adw::ApplicationWindow>().is_some_and(|w| w.visible_dialog().is_some());
                if (why.is_some() && !dialog) || out.ok && out.stderr.contains("registry: saved, but") {
                    gui::toast(&r.page, &reg::problem(&out.stderr));
                }
                r.refresh();
            }
            done(why);
        });
    }

    fn add_setting(&self) {
        let View::Folder(folder) = self.view.borrow().clone() else { return };
        let dialog = adw::AlertDialog::new(Some("Add Setting"), Some("Names are not checked: a program does nothing with one that it does not know"));
        let name = adw::EntryRow::builder().title("Name").build();
        let value = adw::EntryRow::builder().title("Value").activates_default(true).build();
        let group = adw::PreferencesGroup::new();
        group.add(&name);
        group.add(&value);
        dialog.set_extra_child(Some(&group));
        dialog.add_responses(&[("cancel", "_Cancel"), ("add", "_Add")]);
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("add"));
        dialog.set_close_response("cancel");
        dialog.set_response_enabled("add", false);
        dialog.set_focus(Some(&name));
        let d = dialog.downgrade();
        name.connect_changed(move |n| {
            if let Some(d) = d.upgrade() {
                d.set_response_enabled("add", !n.text().trim().is_empty());
            }
        });
        let me = self.me.clone();
        dialog.connect_response(Some("add"), move |_, _| {
            if let Some(r) = me.upgrade() {
                r.change(vec!["set".into(), reg::child(&folder, name.text().trim()), value.text().trim().into()], |_| {});
            }
        });
        dialog.present(Some(&self.page));
    }
}

fn text_is_gone(r: &Registry) -> bool {
    r.search.text().trim().is_empty() || !r.search_bar.is_search_mode()
}

/// One setting: what it is for, and its value.
pub struct Edit;

impl Edit {
    fn open(r: &Rc<Registry>, v: &Value) {
        let dialog = adw::Dialog::builder().title(&v.name).content_width(460).build();
        let cancel = gtk::Button::builder().label("_Cancel").use_underline(true).build();
        let save = gtk::Button::builder().label("_Save").use_underline(true).css_classes(["suggested-action"]).sensitive(false).build();
        let header = adw::HeaderBar::new();
        if v.writable {
            header.set_show_end_title_buttons(false);
            header.set_show_start_title_buttons(false);
            header.pack_start(&cancel);
            header.pack_end(&save);
        }
        let content = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::new();
        content.add(&group);
        let now = v.value.clone().unwrap_or_default();
        let index = |v: &Value| v.choices.iter().position(|c| *c == now).map_or(gtk::INVALID_LIST_POSITION, |i| i as u32);
        // the control that fits, and how to read it
        let read: Rc<dyn Fn() -> String> = if !v.writable {
            group.add(&gui::info_row("Value", &glib::markup_escape_text(&v.shown())));
            Rc::new(String::new)
        } else if v.strict && !v.choices.is_empty() {
            let names: Vec<&str> = v.choices.iter().map(String::as_str).collect();
            let row = adw::ComboRow::builder().title("Value").model(&gtk::StringList::new(&names)).selected(index(v)).build();
            group.add(&row);
            dialog.set_focus(Some(&row));
            let s = save.clone();
            row.connect_selected_notify(move |_| s.set_sensitive(true));
            let choices = v.choices.clone();
            Rc::new(move || choices.get(row.selected() as usize).cloned().unwrap_or_default())
        } else {
            let row = adw::EntryRow::builder().title("Value").text(&now).build();
            if matches!(v.kind, Kind::Integer | Kind::Number) {
                row.set_input_purpose(gtk::InputPurpose::Number);
            }
            group.add(&row);
            dialog.set_focus(Some(&row));
            let (s, old) = (save.clone(), v.value.clone());
            row.connect_changed(move |r| s.set_sensitive(old.as_deref() != Some(r.text().trim())));
            let s = save.clone();
            row.connect_entry_activated(move |_| {
                s.emit_clicked();
            });
            let suggested: Vec<&String> = v.choices.iter().chain(v.example.iter().filter(|e| !v.choices.contains(e))).collect();
            if !suggested.is_empty() {
                let line = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).max_children_per_line(6).margin_top(12).build();
                for c in suggested {
                    let b = gtk::Button::builder().child(&gtk::Label::builder().label(c).ellipsize(gtk::pango::EllipsizeMode::End).build()).build();
                    let (row, c) = (row.clone(), c.clone());
                    b.connect_clicked(move |_| row.set_text(&c));
                    line.append(&b);
                }
                group.add(&line);
            }
            Rc::new(move || row.text().trim().to_string())
        };
        let wrong = label("", &["error"]);
        wrong.set_visible(false);
        wrong.set_margin_top(12);
        group.add(&wrong);
        if !v.description.is_empty() {
            let about = adw::PreferencesGroup::new();
            about.add(&label(&v.description, &[]));
            content.add(&about);
        }
        let facts = adw::PreferencesGroup::new();
        let fact = |title: &str, text: &str| facts.add(&gui::info_row(title, &glib::markup_escape_text(text)));
        if let Some(d) = &v.default {
            fact(if v.changed { "Before the Change" } else { "Default" }, if d.is_empty() { "Empty" } else { d });
        }
        if let (Some(min), Some(max)) = (v.min, v.max) {
            // the whole range of the type says nothing
            if max < 2e9 {
                fact("Range", &format!("{min} to {max}"));
            }
        }
        fact("Path", &v.path);
        content.add(&facts);
        if v.changed {
            let last = adw::PreferencesGroup::new();
            let reset = gtk::Button::builder().label("_Reset").use_underline(true).halign(gtk::Align::Center).css_classes(["pill"]).build();
            last.add(&reset);
            content.add(&last);
            Edit::act(r, &reset, &dialog, &wrong, {
                let p = v.path.clone();
                move || vec!["reset".into(), p.clone()]
            });
        }
        Edit::act(r, &save, &dialog, &wrong, {
            let p = v.path.clone();
            move || vec!["set".into(), p.clone(), read()]
        });
        let d = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(d) = d.upgrade() {
                d.close();
            }
        });
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&content));
        dialog.set_child(Some(&view));
        dialog.present(Some(&r.page));
    }

    /// The button does it; the dialog stays open when it did not work.
    fn act(r: &Rc<Registry>, b: &gtk::Button, dialog: &adw::Dialog, wrong: &gtk::Label, args: impl Fn() -> Vec<String> + 'static) {
        let (me, dialog, wrong) = (r.me.clone(), dialog.downgrade(), wrong.downgrade());
        b.connect_clicked(move |b| {
            let Some(r) = me.upgrade() else { return };
            b.set_sensitive(false);
            let (dialog, wrong, b) = (dialog.clone(), wrong.clone(), b.downgrade());
            r.change(args(), move |why| match (why, wrong.upgrade(), b.upgrade()) {
                (Some(why), Some(l), Some(b)) => {
                    l.set_label(&why);
                    l.set_visible(true);
                    b.set_sensitive(true);
                }
                _ => {
                    if let Some(d) = dialog.upgrade() {
                        d.force_close();
                    }
                }
            });
        });
    }
}
