//! TODO: port from index.html.

use crate::gui::input::Nav;
use crate::gui::{NestApp, Stage};
use eframe::egui::Ui;

#[derive(Default)]
pub struct State {}

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    let acc = crate::gui::screens::common::acc_of(app.cur());
    crate::gui::chrome::topbar(app, ui, stage, acc);
    use crate::gui::chrome::Hint;
    use crate::gui::draw::Btn;
    crate::gui::chrome::hints(app, ui, stage, &[Hint::new(Btn::A, "Launch"), Hint::new(Btn::X, "Briefing"), Hint::new(Btn::Lb, ""), Hint::new(Btn::Rb, "Era"), Hint::new(Btn::Menu, "Menu"), Hint::new(Btn::B, "Title").right()]);
}

pub fn nav(app: &mut NestApp, a: Nav) {
    let _ = (app, a);
}
