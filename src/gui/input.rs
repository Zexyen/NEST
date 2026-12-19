//! Keyboard and gamepad input mapped to navigation actions (the old `handleNav` actions).

use super::draw::PromptMode;
use eframe::egui::{self, Key};
use gilrs::{Axis, Button, Gilrs};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    /// A / Enter / Space
    Select,
    /// B / Esc / Backspace
    Back,
    /// X (gamepad West / keyboard X)
    Briefing,
    /// Y (gamepad North / keyboard Y or Delete)
    Secondary,
    Lb,
    Rb,
    /// Start / Tab: focus the top bar
    Menu,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputKind {
    Keyboard,
    Gamepad,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PadStyle {
    Xbox,
    PlayStation,
    Switch,
}

pub struct Input {
    gilrs: Option<Gilrs>,
    held: HashMap<(usize, Nav), Instant>,
    pub kind: InputKind,
    pub pad_style: Option<PadStyle>,
}

const PAD: &[(Nav, &[Button])] = &[
    (Nav::Up, &[Button::DPadUp]),
    (Nav::Down, &[Button::DPadDown]),
    (Nav::Left, &[Button::DPadLeft]),
    (Nav::Right, &[Button::DPadRight]),
    (Nav::Select, &[Button::South]),
    (Nav::Back, &[Button::East]),
    (Nav::Briefing, &[Button::West]),
    (Nav::Secondary, &[Button::North]),
    (Nav::Lb, &[Button::LeftTrigger]),
    (Nav::Rb, &[Button::RightTrigger]),
    (Nav::Menu, &[Button::Start]),
];

fn detect_style(name: &str, vendor: Option<u16>) -> PadStyle {
    let s = name.to_ascii_lowercase();
    if vendor == Some(0x057e) || ["nintendo", "switch", "joy-con", "joycon", "pro controller"].iter().any(|k| s.contains(k)) {
        PadStyle::Switch
    } else if vendor == Some(0x054c) || ["playstation", "dualshock", "dualsense", "sony"].iter().any(|k| s.contains(k)) {
        PadStyle::PlayStation
    } else {
        PadStyle::Xbox
    }
}

impl Input {
    pub fn new() -> Self {
        Self { gilrs: Gilrs::new().ok(), held: HashMap::new(), kind: InputKind::Keyboard, pad_style: None }
    }

    /// Prompt glyph style: the `button_prompts` setting wins, else the last pad, else Xbox.
    pub fn prompt_mode(&self, pref: &str) -> PromptMode {
        match pref.to_ascii_lowercase().as_str() {
            "playstation" => PromptMode::PlayStation,
            "xbox" => PromptMode::Xbox,
            "switch" => PromptMode::Switch,
            "keyboard" => PromptMode::Keyboard,
            _ => match (self.kind, self.pad_style) {
                (InputKind::Gamepad, Some(PadStyle::PlayStation)) => PromptMode::PlayStation,
                (InputKind::Gamepad, Some(PadStyle::Switch)) => PromptMode::Switch,
                _ => PromptMode::Xbox,
            },
        }
    }

    pub fn has_gamepad(&self) -> bool {
        self.gilrs.as_ref().is_some_and(|g| g.gamepads().next().is_some())
    }

    /// A pad button or direction is down (auto-repeat needs frequent polling).
    pub fn any_held(&self) -> bool {
        !self.held.is_empty()
    }

    /// Collect this frame's actions. Keyboard is skipped while a text field has focus or
    /// `capture_keys` is set (key binding), so screens can read raw keys themselves. Pads only
    /// act while the window has focus (gilrs sees them globally).
    pub fn poll(&mut self, ctx: &egui::Context, capture_keys: bool) -> Vec<Nav> {
        let mut out = Vec::new();
        if !capture_keys && !ctx.text_edit_focused() {
            // These keys are NEST's: keep egui's own Tab/arrow focus traversal from moving the
            // keyboard into a widget (it would land in a text field and swallow navigation).
            ctx.memory_mut(|m| {
                m.move_focus(egui::FocusDirection::None);
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
            let map: &[(Key, Nav)] = &[
                (Key::ArrowUp, Nav::Up),
                (Key::ArrowDown, Nav::Down),
                (Key::ArrowLeft, Nav::Left),
                (Key::ArrowRight, Nav::Right),
                (Key::Enter, Nav::Select),
                (Key::Space, Nav::Select),
                (Key::Escape, Nav::Back),
                (Key::Backspace, Nav::Back),
                (Key::X, Nav::Briefing),
                (Key::Y, Nav::Secondary),
                (Key::Delete, Nav::Secondary),
                (Key::OpenBracket, Nav::Lb),
                (Key::PageUp, Nav::Lb),
                (Key::Q, Nav::Lb),
                (Key::CloseBracket, Nav::Rb),
                (Key::PageDown, Nav::Rb),
                (Key::E, Nav::Rb),
                (Key::Tab, Nav::Menu),
            ];
            ctx.input_mut(|i| {
                if i.modifiers.ctrl || i.modifiers.alt || i.modifiers.mac_cmd {
                    return;
                }
                for (k, a) in map {
                    while i.consume_key(egui::Modifiers::NONE, *k) {
                        out.push(*a);
                    }
                }
            });
            if !out.is_empty() {
                self.kind = InputKind::Keyboard;
            }
        }
        let focused = ctx.input(|i| i.focused);
        self.poll_pads(&mut out, focused);
        out
    }

    /// With `emit` false, presses are still tracked (so a button held across a focus change
    /// doesn't fire on refocus) but produce no actions.
    fn poll_pads(&mut self, out: &mut Vec<Nav>, emit: bool) {
        let Some(g) = self.gilrs.as_mut() else { return };
        while g.next_event().is_some() {}
        let now = Instant::now();
        for (id, pad) in g.gamepads() {
            let idx: usize = id.into();
            let (ax, ay) = (pad.value(Axis::LeftStickX), pad.value(Axis::LeftStickY));
            for (act, btns) in PAD {
                let stick = match act {
                    Nav::Up => ay > 0.5, // gilrs: up is positive
                    Nav::Down => ay < -0.5,
                    Nav::Left => ax < -0.5,
                    Nav::Right => ax > 0.5,
                    _ => false,
                };
                let on = stick || btns.iter().any(|b| pad.is_pressed(*b));
                let key = (idx, *act);
                let dir = matches!(act, Nav::Up | Nav::Down | Nav::Left | Nav::Right);
                match (on, self.held.get(&key).copied()) {
                    (true, None) => {
                        self.held.insert(key, now + Duration::from_millis(380));
                        if emit {
                            self.kind = InputKind::Gamepad;
                            self.pad_style = Some(detect_style(pad.name(), pad.vendor_id()));
                            out.push(*act);
                        }
                    }
                    (true, Some(next)) if dir && now >= next => {
                        self.held.insert(key, now + Duration::from_millis(115));
                        if emit {
                            out.push(*act);
                        }
                    }
                    (false, Some(_)) => {
                        self.held.remove(&key);
                    }
                    _ => {}
                }
            }
        }
    }
}
