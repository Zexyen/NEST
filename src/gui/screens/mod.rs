//! The NEST screens, each a port of one `<section>` of the old `index.html`.

pub mod boot;
pub mod briefing;
pub mod collection;
pub mod common;
pub mod discs;
pub mod mods;
pub mod settings;
pub mod title;

use super::{NestApp, Screen, Stage};
use eframe::egui::Ui;

/// Per-screen UI state that isn't launcher state (animations, text field buffers).
#[derive(Default)]
pub struct States {
    pub boot: boot::State,
    pub title: title::State,
    pub coll: collection::State,
    pub mis: briefing::State,
    pub mods: mods::State,
    pub settings: settings::State,
    pub discs: discs::State,
}

/// Draw the current screen (background, content, top bar and hint bar).
pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    match app.screen {
        Screen::Title => title::show(app, ui, stage),
        Screen::Coll => collection::show(app, ui, stage),
        Screen::Mis => briefing::show(app, ui, stage),
        Screen::Mods => mods::show(app, ui, stage),
        Screen::Settings => settings::show(app, ui, stage),
    }
}
