//! Desktop client (egui). Closing the window leaves drives mounted.

#![windows_subsystem = "windows"]

use std::time::Duration;

use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, ComboBox, CornerRadius, Frame, Layout, Margin,
    RichText, Stroke, TextEdit, Ui,
};
use nocrate::container::Mode;
use nocrate::form::{Form, Level};

const BACKGROUND: Color32 = Color32::from_rgb(0x11, 0x13, 0x18);
const CARD: Color32 = Color32::from_rgb(0x1a, 0x1d, 0x24);
const FIELD: Color32 = Color32::from_rgb(0x0f, 0x11, 0x15);
const TEXT: Color32 = Color32::from_rgb(0xe5, 0xe7, 0xeb);
const BLUE: Color32 = Color32::from_rgb(0x60, 0xa5, 0xfa);
const GREEN: Color32 = Color32::from_rgb(0x34, 0xd3, 0x99);
const RED: Color32 = Color32::from_rgb(0xf8, 0x71, 0x71);
const GREY: Color32 = Color32::from_rgb(0x9c, 0xa3, 0xaf);

fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Dynamic => "Dynamic (Grows/shrinks)",
        Mode::Capped => "Dynamic + Cap (Max limit)",
        Mode::Fixed => "Fixed .img Size (Padded)",
    }
}

struct Gui {
    form: Form,
}

impl Gui {
    fn new(ctx: &egui::Context) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.override_text_color = Some(TEXT);
        visuals.panel_fill = BACKGROUND;
        visuals.extreme_bg_color = FIELD;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x37, 0x41, 0x51));
        ctx.set_theme(egui::Theme::Dark);
        ctx.set_visuals(visuals);
        Gui { form: Form::new() }
    }

    fn browse(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Select a .nocrate File")
            .add_filter("NoCrate Container", &["nocrate"])
            .add_filter("All Files", &["*"])
            .pick_file();
        if let Some(path) = picked {
            self.form.file = path.to_string_lossy().into_owned();
        }
    }

    fn fields(&mut self, ui: &mut Ui) {
        ui.label("Container File (.nocrate):");
        ui.horizontal(|ui| {
            let width = ui.available_width() - 96.0;
            ui.add(TextEdit::singleline(&mut self.form.file).desired_width(width));
            if ui.add_sized([80.0, 22.0], Button::new("Browse...")).clicked() {
                self.browse();
            }
        });
        ui.add_space(6.0);

        ui.label(if cfg!(windows) { "Drive Letter (e.g., Z:):" } else { "Mount Folder:" });
        ui.add(TextEdit::singleline(&mut self.form.mountpoint).desired_width(f32::INFINITY));
        ui.add_space(6.0);

        ui.columns(2, |columns| {
            columns[0].label("Storage Mode (Create New):");
            ComboBox::from_id_salt("mode")
                .width(columns[0].available_width())
                .selected_text(mode_label(self.form.mode))
                .show_ui(&mut columns[0], |ui| {
                    for mode in Mode::ALL {
                        ui.selectable_value(&mut self.form.mode, mode, mode_label(mode));
                    }
                });
            columns[1].label("Capacity (MB):");
            columns[1].add_enabled(
                self.form.mode.needs_size(),
                TextEdit::singleline(&mut self.form.size).desired_width(f32::INFINITY),
            );
        });
        ui.add_space(6.0);

        ui.label("Password:");
        ui.add(
            TextEdit::singleline(&mut self.form.password)
                .password(true)
                .desired_width(f32::INFINITY),
        );
    }

    fn buttons(&mut self, ui: &mut Ui) {
        let can_open = self.form.can_open();
        let can_unmount = self.form.can_unmount();
        ui.columns(3, |columns| {
            let mut button = |i: usize, label: &str, enabled: bool| {
                let ui: &mut Ui = &mut columns[i];
                let size = egui::vec2(ui.available_width(), 30.0);
                let button = Button::new(RichText::new(label).strong());
                ui.add_enabled_ui(enabled, |ui| ui.add_sized(size, button)).inner.clicked()
            };
            let create = button(0, "Create New", can_open);
            let mount = button(1, "Login & Mount", can_open);
            let unmount = button(2, "Lock & Unmount", can_unmount);
            if create {
                self.form.create();
            } else if mount {
                self.form.mount();
            } else if unmount {
                self.form.unmount();
            }
        });
    }

    fn status(&self, ui: &mut Ui) {
        let color = match self.form.level {
            Level::Info => GREY,
            Level::Busy => BLUE,
            Level::Ok => GREEN,
            Level::Error => RED,
        };
        Frame::new().fill(FIELD).corner_radius(CornerRadius::same(4)).inner_margin(8).show(
            ui,
            |ui| {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    ui.label(RichText::new(format!("Status: {}", self.form.status)).color(color));
                });
            },
        );
    }
}

impl eframe::App for Gui {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.form.poll();
        if self.form.busy() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        CentralPanel::default()
            .frame(Frame::new().fill(BACKGROUND).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                Frame::new().fill(CARD).inner_margin(20).show(ui, |ui| {
                    ui.set_min_height(ui.available_height());
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("NoCrate — Encrypted Container Manager")
                                .size(19.0)
                                .strong()
                                .color(BLUE),
                        );
                    });
                    ui.add_space(10.0);
                    self.fields(ui);
                    ui.add_space(14.0);
                    self.buttons(ui);
                    ui.add_space(10.0);
                    self.status(ui);
                });
            });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([520.0, 390.0])
            .with_resizable(false)
            .with_maximize_button(false),
        ..Default::default()
    };
    eframe::run_native(
        "NoCrate GUI (NoDaemon)",
        options,
        Box::new(|cc| Ok(Box::new(Gui::new(&cc.egui_ctx)))),
    )
}
