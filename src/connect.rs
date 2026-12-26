//! The Telescope / Connect... dialog: pick one of the telescopes on the network, or
//! type the address of one that the search cannot find.

use std::net::IpAddr;

use eframe::egui::{self, Color32, RichText};
use seestar::Discovered;

use crate::style::{primary, DIM, RED};

#[derive(Default)]
pub struct ConnectDialog {
    selected: Option<IpAddr>,
    /// Typed by hand; empty while a telescope in the list is selected.
    address: String,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Search,
    /// An IP address or host name.
    Connect(String),
    Cancel,
}

impl ConnectDialog {
    /// Start with `address` filled in, usually the last one used.
    pub fn new(address: &str) -> Self {
        ConnectDialog { selected: None, address: address.into() }
    }

    /// Draw the dialog over everything else. `found` is `None` until a search
    /// has succeeded; `current` is the telescope in use, if any.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        found: Option<&[Discovered]>,
        searching: bool,
        current: Option<IpAddr>,
    ) -> Option<Action> {
        let mut action = None;
        let screen = ctx.screen_rect();
        // One layer for backdrop and dialog, so that a click on the backdrop
        // is swallowed and cannot raise it above the dialog.
        egui::Area::new(egui::Id::new("connect_dialog"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.allocate_rect(screen, egui::Sense::click_and_drag());
                ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(120));
                let size = egui::vec2(380.0, 320.0);
                let rect = egui::Rect::from_center_size(screen.center(), size);
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
                    egui::Frame::window(ui.style()).inner_margin(12.0).show(ui, |ui| {
                        action = self.contents(ui, found, searching, current);
                    });
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            action = Some(Action::Cancel);
        }
        action
    }

    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        found: Option<&[Discovered]>,
        searching: bool,
        current: Option<IpAddr>,
    ) -> Option<Action> {
        let mut action = None;
        let failed = found.is_none();
        let found = found.unwrap_or_default();
        ui.heading("Connect to a telescope");
        ui.add_space(4.0);
        egui::Frame::canvas(ui.style()).inner_margin(4.0).show(ui, |ui| {
            ui.set_height(150.0);
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for d in found {
                    let model = if d.model.is_empty() { "Seestar" } else { &d.model };
                    let mut text = format!("{model}  ({})\n{}", d.ip, d.serial);
                    if current == Some(d.ip) {
                        text += "  ·  connected";
                    }
                    let was_selected = self.selected == Some(d.ip);
                    let r = ui.selectable_label(was_selected, text);
                    if r.clicked() {
                        self.selected = Some(d.ip);
                        self.address.clear();
                    }
                    // egui also counts quick clicks on two different rows.
                    if r.double_clicked() && was_selected {
                        action = Some(Action::Connect(d.ip.to_string()));
                    }
                }
                if searching {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Searching...").color(DIM));
                    });
                } else if failed {
                    ui.label(RichText::new("The search failed").color(RED));
                } else if found.is_empty() {
                    ui.label(RichText::new("No telescopes found on this network").color(DIM));
                }
            });
        });
        ui.add_space(4.0);
        let mut entered = false;
        ui.horizontal(|ui| {
            ui.label("Address");
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.address)
                    .desired_width(150.0)
                    .hint_text("192.168.1.55"),
            );
            if r.changed() {
                self.selected = None;
            }
            entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!searching, egui::Button::new("Search again")).clicked() {
                action = Some(Action::Search);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // The selected telescope may have gone since the last search.
                let selected = self.selected.filter(|ip| found.iter().any(|d| d.ip == *ip));
                let host = match self.address.trim() {
                    "" => selected.map(|ip| ip.to_string()),
                    address => Some(address.to_owned()),
                };
                let connect = ui.add_enabled(host.is_some(), primary("Connect"));
                if let (true, Some(host)) = (connect.clicked() || entered, host) {
                    action = Some(Action::Connect(host));
                }
                if ui.button("Cancel").clicked() {
                    action = Some(Action::Cancel);
                }
            });
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, PointerButton, Pos2, RawInput, Rect};

    const SCREEN: Rect = Rect { min: Pos2::ZERO, max: Pos2::new(1000.0, 600.0) };

    struct Bench {
        ctx: egui::Context,
        dialog: ConnectDialog,
        found: Vec<Discovered>,
        behind_clicked: bool,
    }

    impl Bench {
        fn new() -> Self {
            let scope = |serial: &str, ip: [u8; 4]| Discovered {
                serial: serial.into(),
                ip: ip.into(),
                model: "Seestar S50".into(),
                ssid: None,
                clients: None,
            };
            let mut bench = Bench {
                ctx: egui::Context::default(),
                dialog: ConnectDialog::default(),
                found: vec![scope("aaa", [10, 0, 0, 5]), scope("bbb", [10, 0, 0, 6])],
                behind_clicked: false,
            };
            bench.frame(vec![]);
            bench.frame(vec![]);
            bench
        }

        /// One frame, with a full-window button behind the dialog.
        fn frame(&mut self, events: Vec<Event>) -> (Option<Action>, egui::FullOutput) {
            let input = RawInput { screen_rect: Some(SCREEN), events, ..Default::default() };
            let mut action = None;
            let output = self.ctx.clone().run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let button = egui::Button::new("behind").min_size(ui.available_size());
                    self.behind_clicked |= ui.add(button).clicked();
                });
                action = self.dialog.show(ctx, Some(&self.found), false, None);
            });
            (action, output)
        }

        fn click(&mut self, pos: Pos2) -> Option<Action> {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]).0
        }

        /// Click the last text drawn that contains `text`.
        fn click_text(&mut self, text: &str) -> Option<Action> {
            let shapes = self.frame(vec![]).1.shapes;
            let pos = shapes.iter().rev().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().contains(text) => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            });
            self.click(pos.unwrap_or_else(|| panic!("{text:?} is not shown")))
        }
    }

    #[test]
    fn connects_to_the_selected_telescope() {
        let mut b = Bench::new();
        assert_eq!(b.click_text("Connect"), None, "nothing is selected yet");
        assert_eq!(b.click_text("bbb"), None);
        assert_eq!(b.click_text("Connect"), Some(Action::Connect("10.0.0.6".into())));
    }

    #[test]
    fn connects_to_a_typed_address_until_a_telescope_is_picked() {
        let mut b = Bench::new();
        b.click_text("192.168.1.55"); // the hint
        b.frame(vec![Event::Text("127.0.0.1".into())]);
        assert_eq!(b.click_text("Connect"), Some(Action::Connect("127.0.0.1".into())));
        b.click_text("bbb");
        assert_eq!(b.click_text("Connect"), Some(Action::Connect("10.0.0.6".into())));
    }

    #[test]
    fn double_click_connects_but_not_across_rows() {
        let mut b = Bench::new();
        assert_eq!(b.click_text("aaa"), None);
        assert_eq!(b.click_text("bbb"), None);
        let mut b = Bench::new();
        assert_eq!(b.click_text("bbb"), None);
        assert_eq!(b.click_text("bbb"), Some(Action::Connect("10.0.0.6".into())));
    }

    #[test]
    fn cannot_connect_to_a_telescope_that_has_gone() {
        let mut b = Bench::new();
        b.click_text("bbb");
        b.found.pop();
        assert_eq!(b.click_text("Connect"), None);
    }

    #[test]
    fn cancels_and_searches_again() {
        let mut b = Bench::new();
        assert_eq!(b.click_text("Cancel"), Some(Action::Cancel));
        assert_eq!(b.click_text("Search again"), Some(Action::Search));
        let escape = Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        assert_eq!(b.frame(vec![escape]).0, Some(Action::Cancel));
    }

    #[test]
    fn blocks_the_window_behind_it() {
        let mut b = Bench::new();
        assert_eq!(b.click(Pos2::new(20.0, 300.0)), None);
        assert!(!b.behind_clicked);
        // The dialog is still on top afterwards.
        assert_eq!(b.click_text("Cancel"), Some(Action::Cancel));
    }
}
