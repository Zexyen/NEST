//! TODO: port from index.html.

use crate::gui::{NestApp, Stage};
use eframe::egui::Ui;

#[derive(Default)]
pub struct State {
    pub done: bool,
}

pub fn active(app: &NestApp) -> bool {
    !app.st.boot.done
}

pub fn skip(app: &mut NestApp) {
    app.st.boot.done = true;
}

pub fn skip_silently(app: &mut NestApp) {
    app.st.boot.done = true;
}

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let _ = (app, ui, stage);
}
