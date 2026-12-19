//! TODO: port from index.html.

use crate::gui::input::Nav;
use crate::gui::{NestApp, Stage};
use eframe::egui::Ui;

#[derive(Default)]
pub struct State {}

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let _ = (app, ui, stage);
}

pub fn nav(app: &mut NestApp, a: Nav) {
    let _ = (app, a);
}
