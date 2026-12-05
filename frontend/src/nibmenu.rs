//! the pause menu on nibOS, drawn and worked as its other emulators' and
//! DSlot's own: nibkit's menu on the touch screen, the game dimmed with
//! "Paused" on the top one. The settings are the stock menu's, its fields,
//! names, values and help, sorted onto tabs.
//!
//! The handheld's Back key opens and closes it (L3 with R2 too). A tap of
//! Menu, which leaves a game on nibOS, asks once before it quits: there is no
//! resume point to come back to, only what the game saved itself.

use std::collections::HashSet;

use nibkit::menu::raster::{Canvas, Fonts};
use nibkit::menu::{colour, layout, top, Draw, Effect, Key, Menu, Row, Slot, Status, Value};
use nibkit::screens::Screen;
use zakuro_gpu::{Overlay, OverlayMesh, OverlayTexture, OverlayVertex};

use super::{change, help, label, sections, Action, Field, Page};
use crate::input::{A, B, DOWN, L1, LEFT, R1, RIGHT, UP};
use crate::profile::Profile;
use crate::settings::{GameSettings, Settings};

const TABS: [&str; 5] = ["Game", "Display", "Controls", "Advanced", "System"];
const CONTROLS: usize = 2;
/// what the top screen says while Quit waits for its second press.
const NO_RESUME: &str = "Nintendo 3DS games can't be resumed. Make sure your game is saved, then press Menu again to quit.";
/// the two panels' pictures among the overlay's textures.
const TOP_ID: u64 = 0x6e69_6201;
const BOTTOM_ID: u64 = 0x6e69_6202;
const SEP: &str = "   \u{b7}   ";

/// what a row changes or does.
#[derive(Clone, Copy, PartialEq)]
enum Does {
    Nothing,
    Field(Field),
    Brightness(Screen),
    Volume,
}

pub struct Pause {
    pub open: bool,
    tab: usize,
    /// each tab's highlighted row and first row on screen.
    places: [(usize, usize); TABS.len()],
    /// the game's button mapping, a page over the Controls tab.
    mapping: Option<(usize, usize)>,
    /// Reset or Quit waiting for A again.
    confirm: Option<Field>,
    last: HashSet<u16>,
    held: u32,
    touching: bool,
    /// the panels' brightness and the volume, as read when the menu opened.
    levels: [Option<u8>; 3],
    /// a brightness changed, to keep once the menu closes.
    slid: bool,
    /// the minute the bar's clock shows.
    minute: i32,
    fonts: Fonts,
}

fn now() -> libc::tm {
    // SAFETY: time and localtime_r fill a tm of this function's
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    }
}

fn status() -> Status {
    let tm = now();
    Status {
        clock: nibkit::clock::format(tm.tm_hour as u32, tm.tm_min as u32, nibkit::clock::hour12()),
        battery: nibkit::battery::read().map(|battery| (battery.percent, battery.state == nibkit::battery::State::Charging)),
        slot: Slot::One,
    }
}

/// the panels' pictures over the whole layout, the top panel's on its upper
/// half and the touch panel's on its lower one. A panel with no pixels is
/// drawn with the picture it had.
fn overlay(parts: Vec<(u64, Option<Vec<u8>>)>) -> Overlay {
    let (width, height) = zakuro_gpu::layout_size();
    let (across, half) = (width as f32, height as f32 / 2.0);
    let mut out = Overlay { whole: true, ..Overlay::default() };
    for (id, pixels) in parts {
        let y = if id == TOP_ID { 0.0 } else { half };
        if let Some(pixels) = pixels {
            out.textures.push(OverlayTexture { id, offset: Some([0, 0]), size: [nibkit::menu::W as u32, nibkit::menu::H as u32], pixels, linear: true });
        }
        let corners = [([0.0, y], [0.0, 0.0]), ([across, y], [1.0, 0.0]), ([across, y + half], [1.0, 1.0]), ([0.0, y + half], [0.0, 1.0])];
        out.meshes.push(OverlayMesh {
            texture: id,
            clip: [0, 0, width, height],
            vertices: corners.map(|(position, uv)| OverlayVertex { position, uv, color: [255; 4] }).to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3],
        });
    }
    out
}

/// the top panel's picture, drawn on black, as one over the game: the game
/// shows through the black at `dim` of 255, text keeps its own colour.
fn over_game(mut canvas: Canvas, dim: u8) -> Vec<u8> {
    for pixel in canvas.px.chunks_exact_mut(4) {
        pixel[3] = pixel[0].max(pixel[1]).max(pixel[2]).max(dim);
    }
    canvas.px
}

impl Pause {
    /// none but on nibOS, with a screen on each of the handheld's panels.
    pub fn new() -> Option<Pause> {
        (crate::nibos::active() && zakuro_gpu::stacked()).then(|| Pause {
            open: false,
            tab: 0,
            places: [(0, 0); TABS.len()],
            mapping: None,
            confirm: None,
            last: HashSet::new(),
            held: 0,
            touching: false,
            levels: [None; 3],
            slid: false,
            minute: -1,
            fonts: Fonts::new(),
        })
    }

    fn show(&mut self) {
        (self.open, self.tab, self.mapping, self.confirm) = (true, 0, None, None);
        self.places[0] = (0, 0);
        // a finger down as the menu opens is no tap on it
        self.touching = true;
        self.levels = [nibkit::backlight::get(Screen::Top), nibkit::backlight::get(Screen::Bottom), nibkit::device::volume()];
    }

    fn close(&mut self) -> Action {
        (self.open, self.confirm) = (false, None);
        if std::mem::take(&mut self.slid) {
            nibkit::backlight::save();
        }
        Action::Resume
    }

    fn row(&self, field: Field, settings: &Settings, game: &GameSettings, profile: &Profile) -> (Row, Does) {
        let (name, value) = label(field, settings, game, profile);
        let value = if self.confirm == Some(field) {
            let text = if field == Field::Quit { "A or Menu again to quit" } else { "A again to start over" };
            Value::Prompt { text: text.into(), warning: true }
        } else if matches!(field, Field::Mapping | Field::Name | Field::EditControls) {
            Value::More(value.trim_end_matches('→').trim().to_owned())
        } else if field.action() {
            Value::None
        } else {
            Value::Text(value)
        };
        (Row::new(name, value), Does::Field(field))
    }

    /// the page on show: its rows, and what each does.
    fn rows(&self, settings: &Settings, game: &GameSettings, profile: &Profile) -> Vec<(Row, Does)> {
        let mut rows = Vec::new();
        let mut group = |name: &str, fields: &[Field]| {
            if fields.is_empty() {
                return;
            }
            if !name.is_empty() {
                rows.push((Row::heading(name.to_uppercase()), Does::Nothing));
            }
            rows.extend(fields.iter().map(|&field| self.row(field, settings, game, profile)));
        };
        let main = sections(Page::Main, profile);
        let of = |name: &str| main.iter().find(|(section, _)| *section == name).map(|(_, fields)| fields.clone()).unwrap_or_default();
        match (self.tab, self.mapping) {
            (0, _) => {
                group("", &[Field::Resume, Field::Reset, Field::Quit]);
                group("Performance", &of("Performance"));
                group("This game", &of("This game"));
            }
            (1, _) => group("", &of("Display")),
            (CONTROLS, Some(_)) => {
                for (name, fields) in sections(Page::Buttons, profile) {
                    let fields: Vec<Field> = fields.into_iter().filter(|&field| field != Field::Back).collect();
                    group(if name.is_empty() { "All of them" } else { name }, &fields);
                }
            }
            (CONTROLS, None) => group("", &of("Controls")),
            (3, _) => {
                for (name, fields) in sections(Page::Advanced, profile) {
                    let fields: Vec<Field> = fields.into_iter().filter(|&field| field != Field::Back).collect();
                    group(if name.is_empty() { "All of them" } else { name }, &fields);
                }
            }
            _ => {
                let levels = [("Top screen", Does::Brightness(Screen::Top)), ("Bottom screen", Does::Brightness(Screen::Bottom)), ("Volume", Does::Volume)];
                for ((name, does), level) in levels.into_iter().zip(self.levels) {
                    if let Some(level) = level {
                        rows.push((Row::new(name, Value::Slider(level)), does));
                    }
                }
                if rows.is_empty() {
                    rows.push((Row::heading("NOTHING TO SET HERE"), Does::Nothing));
                }
            }
        }
        rows
    }

    /// the page as nibkit's menu, with what each row does.
    fn page(&self, settings: &Settings, game: &GameSettings, profile: &Profile, title: &str) -> (Menu, Vec<Does>) {
        let (rows, does): (Vec<Row>, Vec<Does>) = self.rows(settings, game, profile).into_iter().unzip();
        let (row, scroll) = self.mapping.unwrap_or(self.places[self.tab]);
        let title = match (self.tab, self.mapping) {
            (0 | 3, _) => title.to_uppercase(),
            (CONTROLS, Some(_)) => "THIS GAME'S BUTTONS".into(),
            (1 | CONTROLS, _) => "EVERY GAME".into(),
            _ => "NIBOS".into(),
        };
        let mut menu = Menu {
            tabs: TABS.iter().enumerate().map(|(tab, name)| (name.to_string(), tab == self.tab)).collect(),
            sections: Vec::new(),
            title,
            row: row.min(rows.len().saturating_sub(1)),
            scroll,
            rows,
            hint: String::new(),
            reading: false,
        };
        menu.settle();
        let back = if self.mapping.is_some() { "back" } else { "resume" };
        menu.hint = match (self.confirm, does.get(menu.row)) {
            (Some(Field::Quit), _) => format!("A or Menu  quit{SEP}B  keep playing"),
            (Some(_), _) => format!("A  start the game over{SEP}B  keep playing"),
            (None, Some(Does::Field(field))) if field.action() => format!("A  choose{SEP}D-pad  move{SEP}L / R  page{SEP}B  {back}"),
            _ => format!("D-pad  change{SEP}L / R  page{SEP}B  {back}"),
        };
        (menu, does)
    }

    /// Menu, nibOS's button for leaving a game: asks, and quits when asked
    /// already.
    fn home(&mut self, settings: &Settings, game: &GameSettings, profile: &Profile) -> Action {
        if self.open && self.confirm == Some(Field::Quit) {
            self.close();
            return Action::Quit;
        }
        if !self.open {
            self.show();
        }
        (self.tab, self.mapping, self.confirm) = (0, None, Some(Field::Quit));
        let (_, does) = self.page(settings, game, profile, "");
        if let Some(at) = does.iter().position(|does| *does == Does::Field(Field::Quit)) {
            self.places[0] = (at, 0);
        }
        Action::Redraw
    }

    fn choose(&mut self, field: Field, settings: &mut Settings, game: &mut GameSettings, profile: &Profile) -> Action {
        match field {
            Field::Resume => self.close(),
            Field::Mapping => {
                self.mapping = Some((0, 0));
                Action::Redraw
            }
            Field::EditControls => {
                self.open = false;
                Action::EditControls
            }
            Field::Reset | Field::Quit | Field::Restart if self.confirm != Some(field) => {
                self.confirm = Some(field);
                Action::Redraw
            }
            Field::Reset | Field::Restart => Action::Reset,
            Field::Quit => {
                self.close();
                Action::Quit
            }
            Field::Name => Action::EditName,
            field => {
                change(field, 1, settings, game, profile);
                Action::Changed
            }
        }
    }

    /// a frame of the menu: `home` for a tap of Menu, `back` for the Back
    /// key, which opens and closes it, else the keys held, d-pad presses
    /// repeating, and the fingers down.
    #[allow(clippy::too_many_arguments)]
    pub fn act(&mut self, home: bool, back: bool, keys: &HashSet<u16>, fingers: &[(i32, f32, f32)], settings: &mut Settings, game: &mut GameSettings, profile: &Profile) -> Action {
        let was = std::mem::replace(&mut self.last, keys.clone());
        // a finger on the touch panel, the layout's lower half, in the menu's units
        let (width, height) = zakuro_gpu::layout_size();
        let half = height as f32 / 2.0;
        let finger = fingers.iter().find(|finger| finger.2 >= half).map(|&(_, x, y)| (x * nibkit::menu::W / width as f32, (y - half) * nibkit::menu::H / half));
        let tapped = finger.filter(|_| !self.touching);
        self.touching = finger.is_some();
        if home {
            return self.home(settings, game, profile);
        }
        if back || !self.open {
            if self.open {
                return self.close();
            }
            self.show();
            return Action::Redraw;
        }
        let direction = [UP, DOWN, LEFT, RIGHT].into_iter().find(|key| keys.contains(key));
        self.held = if direction.is_some_and(|key| was.contains(&key)) { self.held + 1 } else { 0 };
        let repeat = self.held == 0 || (self.held >= 18 && self.held.is_multiple_of(5));
        let pressed = |key: u16| keys.contains(&key) && !was.contains(&key);
        let key = match direction.filter(|_| repeat) {
            Some(UP) => Some(Key::Up),
            Some(DOWN) => Some(Key::Down),
            Some(LEFT) => Some(Key::Left),
            Some(RIGHT) => Some(Key::Right),
            _ => [(A, Key::A), (B, Key::B), (L1, Key::L), (R1, Key::R)].into_iter().find(|&(key, _)| pressed(key)).map(|(_, key)| key),
        };
        let (mut menu, does) = self.page(settings, game, profile, "");
        let before = menu.row;
        let effect = match (key, tapped) {
            (Some(key), _) => menu.key(key),
            (None, Some((x, y))) => menu.touch(x, y),
            (None, None) => {
                // the bar's clock, as the minute turns
                let minute = now().tm_min;
                return if std::mem::replace(&mut self.minute, minute) != minute { Action::Redraw } else { Action::None };
            }
        };
        match &mut self.mapping {
            Some(place) => *place = (menu.row, menu.scroll),
            None => self.places[self.tab] = (menu.row, menu.scroll),
        }
        let Some(effect) = effect else {
            if menu.row != before {
                self.confirm = None;
            }
            return Action::Redraw;
        };
        match effect {
            Effect::Page(tab) => {
                (self.tab, self.mapping, self.confirm) = (tab, None, None);
                Action::Redraw
            }
            Effect::Back => {
                if self.confirm.take().is_some() || self.mapping.take().is_some() {
                    Action::Redraw
                } else {
                    self.close()
                }
            }
            Effect::Change { row, step } => match does.get(row) {
                Some(&Does::Field(field)) => {
                    change(field, step as isize, settings, game, profile);
                    Action::Changed
                }
                Some(&Does::Brightness(screen)) => {
                    let level = &mut self.levels[usize::from(screen == Screen::Bottom)];
                    let to = nibkit::backlight::step(level.unwrap_or(50), step);
                    nibkit::backlight::set(screen, to);
                    (*level, self.slid) = (Some(to), true);
                    Action::Redraw
                }
                Some(Does::Volume) => {
                    let to = (i32::from(self.levels[2].unwrap_or(50)) / 5 * 5 + 5 * step).clamp(0, 100) as u8;
                    nibkit::device::set_volume(to);
                    self.levels[2] = Some(to);
                    Action::Redraw
                }
                _ => Action::None,
            },
            Effect::Choose(row) => match does.get(row) {
                Some(&Does::Field(field)) => self.choose(field, settings, game, profile),
                _ => Action::None,
            },
            Effect::Use(_) | Effect::Card { .. } => Action::None,
        }
    }

    /// the menu on the touch panel and the game paused under its name on the
    /// top one, with what the highlighted row is for.
    pub fn draw(&mut self, settings: &Settings, game: &GameSettings, profile: &Profile, title: &str) -> Overlay {
        let (menu, does) = self.page(settings, game, profile, title);
        self.minute = now().tm_min;
        let fonts = &self.fonts;
        let width = |text: &str, size: f32, bold: bool| fonts.width(text, size, bold);
        let mut below = Canvas::new(1.0);
        below.draw(fonts, &layout::menu_measured(&menu, &status(), width), |_| None);
        let mut above = Canvas::new(1.0);
        above.draw(fonts, &top::paused_measured("Paused", title, width), |_| None);
        if self.confirm == Some(Field::Quit) {
            // asked to leave: said plainly, where the other systems' games
            // would save a place to come back to
            let (lines, size) = top::fit(NO_RESUME, &[32.0], false, nibkit::menu::W - 200.0, 3, &width);
            for (line, text) in lines.iter().enumerate() {
                above.text(fonts, text, (size, false), (nibkit::menu::W / 2.0, 530.0 + line as f32 * 44.0), 0.5, colour::WHITE);
            }
        } else if let Some(&Does::Field(field)) = does.get(menu.row) {
            let (lines, size) = top::fit(help(field, profile), &[26.0], false, nibkit::menu::W - 240.0, 3, &width);
            for (line, text) in lines.iter().enumerate() {
                above.text(fonts, text, (size, false), (nibkit::menu::W / 2.0, 540.0 + line as f32 * 36.0), 0.5, colour::DIM);
            }
        }
        overlay(vec![(TOP_ID, Some(over_game(above, 140))), (BOTTOM_ID, Some(below.px))])
    }

    /// the menu's pictures let go of, for the frame after it closed.
    pub fn closed(&mut self) -> Overlay {
        Overlay { free: vec![TOP_ID, BOTTOM_ID], whole: true, ..Overlay::default() }
    }

    /// the top panel while the game is left with its saves still being
    /// written: its name, and that it is saving.
    pub fn leaving(&mut self, title: &str) -> Overlay {
        let fonts = &self.fonts;
        let mut draws = top::paused_measured(title, "Saving\u{2026}", |text, size, bold| fonts.width(text, size, bold));
        for draw in &mut draws {
            if let Draw::Text { colour, bold, .. } = draw {
                if *colour == colour::DIM {
                    (*colour, *bold) = (colour::GOLD, true);
                }
            }
        }
        let mut above = Canvas::new(1.0);
        above.draw(fonts, &draws, |_| None);
        overlay(vec![(TOP_ID, Some(over_game(above, 210)))])
    }

    /// the same once it is up: drawn with the picture it has.
    pub fn left(&mut self) -> Overlay {
        overlay(vec![(TOP_ID, None)])
    }
}
