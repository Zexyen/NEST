//! TODO: port from index.html.

use crate::gui::audio::Sfx;
use crate::gui::input::Nav;
use crate::gui::{NestApp, Stage};
use eframe::egui::Ui;

#[derive(Default)]
pub struct State {}

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let _ = (app, ui, stage);
}

pub fn nav(app: &mut NestApp, a: Nav) {
    if a == Nav::Back {
        app.disc_modal = false;
        app.sfx(Sfx::Back);
    }
}
