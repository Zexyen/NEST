//! The DISC LIBRARY modal (`#modal-discs`): scan a disc folder, or PICK a disc per title.

use crate::gui::audio::Sfx;
use crate::gui::chrome::{self, Hint};
use crate::gui::draw::{self, Btn};
use crate::gui::input::Nav;
use crate::gui::screens::common::{self, s};
use crate::gui::theme::{self, alpha, hex, rgba, Face};
use crate::gui::{NestApp, Stage};
use eframe::egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2};
use serde_json::json;

#[derive(Default)]
pub struct State {
    /// The folder field (`#modal-discfolder`), seeded from `S.disc_folder` on open.
    folder: String,
    /// Controller-highlighted title; none until a direction is pressed.
    focus: Option<usize>,
    /// Scroll the grid so `focus` is visible on the next frame.
    reveal: bool,
    scroll: f32,
    /// Last pass the modal was drawn, to notice it being (re)opened.
    last_pass: Option<u64>,
}

const INTRO: &str = "Choose a folder containing your legally dumped PS1, PS2, and PSP Armored Core images (.iso, .chd, .cue/.bin). NEST inspects each disc's SYSTEM.CNF or PARAM.SFO and verifies SHA-256 hashes for active ports.";
const PAD_X: f32 = 30.0;
const PAD_Y: f32 = 26.0;
const GAP: f32 = 16.0;
const ROW_H: f32 = 46.0;
const ROW_GAP: f32 = 8.0;
const COL_GAP: f32 = 18.0;
const GRID_MAX_H: f32 = 460.0;

pub fn show(app: &mut NestApp, ui: &mut Ui, stage: &Stage) {
    // Own id scope so button/hint ids don't collide with the screen underneath.
    let ui = &mut ui.new_child(UiBuilder::new().id_salt("discs-modal").max_rect(stage.rect));
    let pass = ui.ctx().cumulative_pass_nr();
    if app.st.discs.last_pass.is_none_or(|l| l + 1 < pass) {
        app.st.discs = State { folder: s(&app.s["disc_folder"]).into(), ..Default::default() };
    }
    app.st.discs.last_pass = Some(pass);

    // Backdrop: dims the stage and swallows every click (the old UI ignored backdrop clicks).
    let p = ui.painter().clone();
    p.rect_filled(stage.rect, 0.0, rgba(2, 5, 12, 0.86));
    ui.interact(stage.rect, ui.scope_id().with("discs-backdrop"), Sense::click_and_drag());

    let acc = theme::ACC;
    let titles = app.titles().to_vec();
    let bw = (stage.w - 96.0).min(1140.0);
    let iw = bw - 2.0 * PAD_X;
    let intro = draw::galley(&p, INTRO, theme::font(Face::Raj500, 16.0), hex(0xa9bad0), 0.0, Some(iw));
    let msg = s(&app.s["scan"]["message"]);
    let msg = (!msg.is_empty()).then(|| draw::galley(&p, msg, theme::font(Face::Raj600, 14.0), theme::OK, 0.0, Some(iw)));
    let msg_h = msg.as_ref().map_or(0.0, |g| GAP + 8.0 + g.size().y.max(20.0));
    let rows = titles.len().div_ceil(2);
    let content_h = (rows as f32 * (ROW_H + ROW_GAP) - ROW_GAP).max(0.0);
    let fixed = PAD_Y + 36.0 + GAP + intro.size().y + GAP + 10.0 + 36.0 + msg_h + GAP + PAD_Y;
    let grid_h = content_h.min(GRID_MAX_H).min(stage.h - 140.0 - fixed).max(0.0);
    let bx = Rect::from_center_size(stage.rect.center(), Vec2::new(bw, fixed + grid_h));

    draw::glow(&p, bx.translate(Vec2::new(0.0, 28.0)), rgba(0, 0, 0, 0.85), 90.0, 0.0);
    p.rect_filled(bx, 0.0, hex(0x060f20));
    p.rect_stroke(bx, 0.0, Stroke::new(1.0, common::lerp_color(hex(0x274368), acc, 0.55)), StrokeKind::Inside);
    let corner = Stroke::new(2.0, acc);
    p.line_segment([bx.min + Vec2::new(0.0, 22.0), bx.min], corner);
    p.line_segment([bx.min, bx.min + Vec2::new(22.0, 0.0)], corner);

    // Head.
    let (x, right) = (bx.min.x + PAD_X, bx.max.x - PAD_X);
    let mut y = bx.min.y + PAD_Y;
    let sum = &app.s["summary"];
    let head = format!("DISC LIBRARY · {} / {} VERIFIED", sum["discs_verified"], sum["total_titles"]);
    draw::text(&p, Pos2::new(x, y + 18.0), Align2::LEFT_CENTER, &head, Face::Orb900, 22.0, theme::TXT, 0.12);
    let cw = common::smbtn_width(&p, "CLOSE (ESC)", 12.0, 14.0);
    if button(ui, Rect::from_min_size(Pos2::new(right - cw, y), Vec2::new(cw, 36.0)), "CLOSE (ESC)", false, acc, 12.0) {
        close(app);
    }
    y += 36.0 + GAP;

    let intro_h = intro.size().y;
    p.galley(Pos2::new(x, y), intro, Color32::WHITE);
    y += intro_h + GAP + 10.0;

    // Folder field + BROWSE + SCAN FOLDER.
    let (brw, scw) = (common::smbtn_width(&p, "BROWSE", 12.0, 14.0), common::smbtn_width(&p, "SCAN FOLDER", 12.0, 14.0));
    let field = Rect::from_min_max(Pos2::new(x, y), Pos2::new(right - brw - scw - 16.0, y + 36.0));
    if common::text_field(ui, field, &mut app.st.discs.folder, "Path to your disc images folder", "modal-discfolder") {
        scan_field(app);
    }
    if button(ui, Rect::from_min_size(Pos2::new(field.max.x + 8.0, y), Vec2::new(brw, 36.0)), "BROWSE", false, acc, 12.0) {
        browse_folder(app);
    }
    if button(ui, Rect::from_min_size(Pos2::new(right - scw, y), Vec2::new(scw, 36.0)), "SCAN FOLDER", true, acc, 12.0) {
        scan_field(app);
    }
    y += 36.0;
    if let Some(g) = msg {
        p.galley(Pos2::new(x, y + GAP + 8.0), g, Color32::WHITE);
        y += msg_h;
    }
    y += GAP;

    // Disc grid (scrolls when it outgrows its 460px).
    let grid = Rect::from_min_size(Pos2::new(x, y), Vec2::new(iw, grid_h));
    let st = &mut app.st.discs;
    if st.reveal {
        if let Some(f) = st.focus {
            let top = (f / 2) as f32 * (ROW_H + ROW_GAP);
            st.scroll = st.scroll.min(top).max(top + ROW_H - grid_h);
        }
        st.reveal = false;
    }
    if ui.rect_contains_pointer(grid) {
        st.scroll -= ui.input(|i| i.smooth_scroll_delta.y);
    }
    st.scroll = st.scroll.clamp(0.0, (content_h - grid_h).max(0.0));
    let (scroll, focus) = (st.scroll, st.focus);

    let mut gui = ui.new_child(UiBuilder::new().max_rect(grid));
    gui.set_clip_rect(grid.intersect(ui.clip_rect()));
    let gp = gui.painter().clone();
    let col_w = (iw - 6.0 - COL_GAP) / 2.0;
    let pick_w = common::smbtn_width(&gp, "PICK", 11.0, 10.0);
    let mut picked = None;
    for (i, t) in titles.iter().enumerate() {
        let (col, row) = ((i % 2) as f32, (i / 2) as f32);
        let r = Rect::from_min_size(Pos2::new(x + col * (col_w + COL_GAP), y + row * (ROW_H + ROW_GAP) - scroll), Vec2::new(col_w, ROW_H));
        if !r.intersects(grid) {
            continue;
        }
        let on = focus == Some(i);
        gp.rect_filled(r, 0.0, if on { alpha(acc, 0.14) } else { rgba(2, 8, 18, 0.6) });
        gp.rect_stroke(r, 0.0, Stroke::new(1.0, if on { acc } else { rgba(255, 255, 255, 0.08) }), StrokeKind::Inside);
        let cy = r.center().y;
        let mut lx = r.min.x + 11.0;

        let plat = s(&t["plat"]);
        let chip_col = match plat {
            "PS1" => hex(0xff9b3a),
            "PS2" => hex(0x5fa8ff),
            _ => hex(0xd7dee6),
        };
        let chip_w = draw::text_width(&gp, plat, Face::Orb700, 11.0, 0.12) + 16.0;
        let chip = Rect::from_min_size(Pos2::new(lx, cy - 9.0), Vec2::new(chip_w, 18.0));
        gp.rect_stroke(chip, 2.0, Stroke::new(1.0, chip_col), StrokeKind::Inside);
        draw::text(&gp, chip.center() + Vec2::new(0.0, 0.5), Align2::CENTER_CENTER, plat, Face::Orb700, 11.0, chip_col, 0.12);
        lx = chip.max.x + 10.0;

        let pick = Rect::from_min_size(Pos2::new(r.max.x - 11.0 - pick_w, cy - 14.0), Vec2::new(pick_w, 28.0));
        if button(&mut gui, pick, "PICK", false, acc, 11.0) {
            picked = Some(i);
        }
        let ok = t["disc"]["status"] == "verified";
        let status = if ok { format!("{} ✓", s(&t["disc"]["boot"])) } else { "MISSING".into() };
        let sr = draw::text(&gp, Pos2::new(pick.min.x - 10.0, cy), Align2::RIGHT_CENTER, &status, Face::Orb700, 12.0, if ok { theme::OK } else { hex(0x7f93b0) }, 0.1);
        let name = ellipsize(&gp, s(&t["name"]), sr.min.x - 10.0 - lx);
        draw::text(&gp, Pos2::new(lx, cy), Align2::LEFT_CENTER, &name, Face::Raj700, 16.0, theme::TXT, 0.0);
    }
    if let Some(i) = picked {
        pick(app, i);
    }

    let hints = [Hint::new(Btn::A, "Pick disc"), Hint::new(Btn::X, "Browse folder"), Hint::new(Btn::Y, "Scan folder"), Hint::new(Btn::B, "Close").right()];
    // Cover the dimmed hint bar of the screen underneath so the two don't ghost.
    draw::gradient(&p, stage.r(0.0, stage.h - 56.0, stage.w, 56.0), true, &[(0.0, Color32::TRANSPARENT), (0.4, hex(0x02050c)), (1.0, hex(0x02050c))]);
    if let Some(i) = chrome::hints(app, ui, stage, &hints) {
        nav(app, [Nav::Select, Nav::Briefing, Nav::Secondary, Nav::Back][i]);
    }
}

/// `.smbtn`. Local stand-in for `common::smbtn_sized`, whose `alpha(bg, o)` overrides the
/// translucent fills with opaque ones.
fn button(ui: &mut Ui, rect: Rect, label: &str, accent: bool, acc: Color32, size: f32) -> bool {
    let r = common::hit(ui, rect, ("smbtn", label, rect.min.x as i32, rect.min.y as i32));
    let (bg, border, col) = if accent {
        (acc, acc, hex(0x02050c))
    } else if r.hovered() {
        (alpha(acc, 0.28), acc, Color32::WHITE)
    } else {
        (rgba(255, 255, 255, 0.07), rgba(255, 255, 255, 0.18), hex(0xdce8f8))
    };
    let p = ui.painter();
    p.rect_filled(rect, 0.0, bg);
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, border), StrokeKind::Inside);
    draw::text(p, rect.center(), Align2::CENTER_CENTER, label, Face::Orb700, size, col, 0.14);
    r.clicked()
}

/// `text-overflow: ellipsis` for a single line of Rajdhani 700 16px.
fn ellipsize(p: &eframe::egui::Painter, name: &str, max_w: f32) -> String {
    let fits = |s: &str| draw::text_width(p, s, Face::Raj700, 16.0, 0.0) <= max_w;
    if fits(name) {
        return name.into();
    }
    let mut chars: Vec<char> = name.chars().collect();
    while chars.pop().is_some() {
        let s = format!("{}…", chars.iter().collect::<String>().trim_end());
        if fits(&s) {
            return s;
        }
    }
    "…".into()
}

/// Controller: directions move the highlight across the two-column grid, Select picks its
/// disc, X browses for a folder, Y rescans the folder field, Back closes.
pub fn nav(app: &mut NestApp, a: Nav) {
    let n = app.titles().len();
    match a {
        Nav::Up | Nav::Down | Nav::Left | Nav::Right | Nav::Select if n > 0 => {
            let st = &mut app.st.discs;
            let Some(f) = st.focus.map(|f| f.min(n - 1)) else {
                // The first press only reveals the highlight, on the selected title.
                st.focus = Some(app.sel_idx.min(n - 1));
                st.reveal = true;
                app.sfx(Sfx::Move);
                return;
            };
            let next = match a {
                Nav::Up => f.saturating_sub(2).max(f % 2),
                Nav::Down if f + 2 < n => f + 2,
                Nav::Left => f - f % 2,
                Nav::Right if f % 2 == 0 && f + 1 < n => f + 1,
                Nav::Select => return pick(app, f),
                _ => f,
            };
            if next != f {
                st.focus = Some(next);
                st.reveal = true;
                app.sfx(Sfx::Move);
            }
        }
        Nav::Briefing => browse_folder(app),
        Nav::Secondary => scan_field(app),
        Nav::Back => close(app),
        _ => {}
    }
}

fn close(app: &mut NestApp) {
    app.disc_modal = false;
    app.sfx(Sfx::Back);
}

/// `[data-pick-disc]`: choose a disc image for one title and verify it.
fn pick(app: &mut NestApp, i: usize) {
    let Some(id) = app.titles().get(i).map(|t| s(&t["id"]).to_string()) else { return };
    app.sfx(Sfx::Confirm);
    common::browse_disc(app, &id);
}

/// `modal-folder-browse`: pick a folder, then scan it.
fn browse_folder(app: &mut NestApp) {
    app.sfx(Sfx::Confirm);
    app.api_bg("disc-folder/browse", json!({}), |app, j| {
        if let Some(path) = j["path"].as_str().filter(|p| !p.is_empty()) {
            app.st.discs.folder = path.to_string();
            common::scan_disc_folder(app, path);
        }
    });
}

/// `modal-folder-scan`: scan the folder typed in the field.
fn scan_field(app: &mut NestApp) {
    let path = app.st.discs.folder.trim().to_string();
    if path.is_empty() {
        app.sfx(Sfx::Denied);
        app.toast("Choose a Disc Folder first.", true);
        return;
    }
    app.sfx(Sfx::Confirm);
    common::scan_disc_folder(app, &path);
}
