//! Небольшой набор виджетов: мышь, клавиатура (Tab, Enter, пробел), отклик на нажатие.

use crate::bubble::Spring;
use crate::gfx::{Align, Gfx, Rect};
use crate::theme::*;
use std::collections::HashMap;

#[derive(Default, Clone, Copy)]
struct Anim {
    hover: f32,
    on: f32,
    press: Spring,
    hold: f32,
}

#[derive(Default)]
pub struct Ui {
    // Ввод
    pub mx: f32,
    pub my: f32,
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    /// Где именно нажали и отпустили: к следующему кадру курсор может уйти.
    pub press_at: (f32, f32),
    pub release_at: (f32, f32),
    pub wheel: f32,
    pub tab: i32,
    pub enter: bool,
    pub chars: String,
    pub backspace: bool,
    // Состояние
    pub active: u32,
    pub focus: u32,
    pub kbd: bool,
    pub dt: f32,
    pub still: bool,
    pub enabled: bool,
    pub hand: bool,
    pub clip: Option<Rect>,
    /// Прямоугольник элемента в фокусе, чтобы прокрутка могла его показать.
    pub focus_rect: Option<Rect>,
    /// Интерактивные зоны прошлого кадра: за них окно не перетаскивается.
    pub zones: Vec<Rect>,
    next_zones: Vec<Rect>,
    order: Vec<u32>,
    anims: HashMap<u32, Anim>,
    edit: Option<(u32, String)>,
    repeat: f32,
}

pub struct Act {
    pub clicked: bool,
    pub held: bool,
    pub hover: f32,
    pub scale: f32,
}

pub enum Kind {
    Primary,
    Ghost,
}

impl Ui {
    pub fn begin(&mut self, dt: f32, still: bool) {
        self.dt = dt;
        self.still = still;
        self.hand = false;
        self.focus_rect = None;
        self.order.clear();
        self.next_zones.clear();
        self.clip = None;
    }

    pub fn end(&mut self) {
        std::mem::swap(&mut self.zones, &mut self.next_zones);
        if self.tab != 0 && !self.order.is_empty() {
            self.commit_drop();
            let n = self.order.len() as i32;
            let i = match self.order.iter().position(|x| *x == self.focus) {
                Some(i) => (i as i32 + self.tab).rem_euclid(n),
                None if self.tab > 0 => 0,
                None => n - 1,
            };
            self.focus = self.order[i as usize];
            self.kbd = true;
        }
        if self.released || !self.down {
            self.active = 0;
        }
        self.pressed = false;
        self.released = false;
        self.wheel = 0.0;
        self.tab = 0;
        self.enter = false;
        self.backspace = false;
        self.chars.clear();
    }

    fn commit_drop(&mut self) {
        self.edit = None;
    }

    pub fn press(&mut self, x: f32, y: f32) {
        (self.mx, self.my) = (x, y);
        self.press_at = (x, y);
        self.down = true;
        self.pressed = true;
    }

    pub fn release(&mut self, x: f32, y: f32) {
        (self.mx, self.my) = (x, y);
        self.release_at = (x, y);
        self.released = self.down;
        self.down = false;
    }

    /// Есть ввод, на который нужно ответить сразу, не дожидаясь очередного кадра.
    pub fn pending(&self) -> bool {
        self.pressed || self.released || self.wheel != 0.0 || self.tab != 0 || self.enter || self.backspace || !self.chars.is_empty()
    }

    pub fn editing(&self) -> bool {
        self.edit.is_some()
    }

    pub fn cancel_edit(&mut self) {
        self.edit = None;
    }

    pub fn clear_focus(&mut self) {
        self.focus = 0;
        self.active = 0;
        self.edit = None;
    }

    pub fn act(&mut self, id: u32, r: Rect) -> Act {
        let (enabled, clip) = (self.enabled, self.clip);
        let over = |(x, y): (f32, f32)| enabled && r.has(x, y) && clip.is_none_or(|c| c.has(x, y));
        let inside = over((self.mx, self.my));
        if self.enabled {
            self.order.push(id);
            self.next_zones.push(r);
        }
        if inside {
            self.hand = true;
        }
        if self.pressed && over(self.press_at) {
            self.active = id;
            self.focus = id;
            self.kbd = false;
        }
        let held = self.active == id && inside && self.down;
        let mut clicked = self.released && self.active == id && over(self.release_at);
        let focused = self.enabled && self.focus == id;
        if focused {
            self.focus_rect = Some(r);
            if self.kbd && self.enter && self.edit.is_none() {
                clicked = true;
            }
        }
        let a = self.anims.entry(id).or_default();
        let h = (inside && (self.active == 0 || self.active == id)) as u32 as f32;
        a.hover += (h - a.hover) * if self.still { 1.0 } else { 1.0 - (-self.dt * 22.0).exp() };
        // Короткий тап тоже должен быть виден: нажатие держится не меньше 90 мс.
        if held || clicked {
            a.hold = a.hold.max(0.09);
        }
        let down = held || a.hold > 0.0;
        a.hold -= self.dt;
        if self.still {
            a.press = Spring::at(0.0);
        } else if down {
            a.press.x += (1.0 - a.press.x) * (1.0 - (-self.dt * 45.0).exp());
            a.press.v = 0.0;
        } else {
            a.press.step(0.0, 420.0, 0.5, self.dt);
        }
        let depth = (8.0 / (r.w + r.h)).clamp(0.015, 0.10);
        Act { clicked, held, hover: a.hover, scale: 1.0 - depth * a.press.x }
    }

    fn ring(&self, g: &Gfx, id: u32, r: Rect, radius: f32) {
        if self.enabled && self.kbd && self.focus == id {
            g.stroke(r.grow(3.0), radius + 3.0, FOCUS, 1.0, 2.0);
        }
    }

    /// Плавное значение 0..1 для переключателей и вкладок.
    fn slide(&mut self, id: u32, target: f32, first: bool) -> f32 {
        let still = self.still;
        let k = 1.0 - (-self.dt * 18.0).exp();
        let a = self.anims.entry(id).or_default();
        if still || first {
            a.on = target;
        }
        a.on += (target - a.on) * k;
        a.on
    }

    pub fn button(&mut self, g: &Gfx, id: u32, r: Rect, label: &str, kind: Kind) -> bool {
        let a = self.act(id, r);
        let rad = r.h / 2.0;
        g.scale_about(r.cx(), r.cy(), a.scale);
        let st = if r.h < 36.0 { Style::Small } else { Style::Label };
        match kind {
            Kind::Primary => {
                g.fill(r, rad, ACTION, 1.0);
                g.fill(r, rad, ACTION_HOVER, a.hover);
                g.text(label, r, st, ON_ACTION, 1.0, Align::Center);
            }
            Kind::Ghost => {
                g.fill(r, rad, RAISED, 1.0);
                g.fill(r, rad, RAISED_HOVER, a.hover);
                g.text(label, r, st, TEXT, 1.0, Align::Center);
            }
        }
        g.reset();
        self.ring(g, id, r, rad);
        a.clicked
    }

    pub fn icon(&mut self, g: &Gfx, id: u32, r: Rect, glyph: &str, small: bool) -> bool {
        let a = self.act(id, r);
        g.scale_about(r.cx(), r.cy(), a.scale);
        g.fill(r, r.h / 2.0, RAISED_HOVER, a.hover);
        let st = if small { Style::IconSmall } else { Style::Icon };
        g.text(glyph, r, st, TEXT2, 1.0, Align::Center);
        g.text(glyph, r, st, TEXT, a.hover, Align::Center);
        g.reset();
        self.ring(g, id, r, r.h / 2.0);
        a.clicked
    }

    /// Главная кнопка с ходом выполнения внутри.
    pub fn progress_button(&mut self, g: &Gfx, id: u32, r: Rect, label: &str, progress: Option<f32>) -> bool {
        let Some(p) = progress else {
            return self.button(g, id, r, label, Kind::Primary);
        };
        self.act(id, r);
        let rad = r.h / 2.0;
        g.fill(r, rad, RAISED, 1.0);
        g.clip(Rect::new(r.x, r.y, r.w * p.clamp(0.0, 1.0), r.h));
        g.fill(r, rad, ACTION, 0.45);
        g.unclip();
        g.text(label, r, Style::Label, TEXT, 1.0, Align::Center);
        self.ring(g, id, r, rad);
        false
    }

    pub fn toggle(&mut self, g: &Gfx, id: u32, right: f32, cy: f32, on: &mut bool) {
        let r = Rect::new(right - 44.0, cy - 12.0, 44.0, 24.0);
        let first = !self.anims.contains_key(&id);
        let a = self.act(id, r.grow(6.0));
        if a.clicked {
            *on = !*on;
        }
        let t = self.slide(id, *on as u32 as f32, first);
        g.fill(r, 12.0, RAISED_HOVER, 1.0);
        g.stroke(Rect::new(r.x + 0.75, r.y + 0.75, r.w - 1.5, r.h - 1.5), 11.25, CONTROL_OFF, 1.0 - t, 1.5);
        g.fill(r, 12.0, ACTION, t);
        let squash = (1.0 - a.scale) * 40.0;
        let d = 16.0;
        let x = r.x + 4.0 + (r.w - d - 8.0 - squash) * t;
        let knob = Rect::new(x, r.cy() - d / 2.0, d + squash, d);
        g.fill(knob, d / 2.0, TEXT, 1.0 - t);
        g.fill(knob, d / 2.0, ON_ACTION, t);
        self.ring(g, id, r, 12.0);
    }

    pub fn segmented(&mut self, g: &Gfx, id: u32, r: Rect, labels: &[&str], sel: usize) -> Option<usize> {
        let n = labels.len() as f32;
        let w = (r.w - 6.0) / n;
        let first = !self.anims.contains_key(&id);
        let t = self.slide(id, sel as f32, first);
        g.fill(r, r.h / 2.0, RAISED, 1.0);
        let thumb = Rect::new(r.x + 3.0 + w * t, r.y + 3.0, w, r.h - 6.0);
        g.fill(thumb, thumb.h / 2.0, USED, 1.0);
        let mut out = None;
        for (i, l) in labels.iter().enumerate() {
            let cell = Rect::new(r.x + 3.0 + w * i as f32, r.y + 3.0, w, r.h - 6.0);
            let cid = id + 1 + i as u32;
            let a = self.act(cid, cell);
            let on = (1.0 - (t - i as f32).abs()).clamp(0.0, 1.0).max(a.hover);
            g.scale_about(cell.cx(), cell.cy(), a.scale);
            g.text(l, cell, Style::Small, TEXT2, 1.0 - on, Align::Center);
            g.text(l, cell, Style::Small, TEXT, on, Align::Center);
            g.reset();
            self.ring(g, cid, cell, cell.h / 2.0);
            if a.clicked && i != sel {
                out = Some(i);
            }
        }
        out
    }

    /// Число с кнопками − и +; по щелчку на значение его можно ввести с клавиатуры.
    #[allow(clippy::too_many_arguments)]
    pub fn stepper(&mut self, g: &Gfx, id: u32, r: Rect, v: &mut u32, min: u32, max: u32, step: u32, unit: &str, dim: f32) {
        g.fill(r, r.h / 2.0, RAISED, 1.0);
        let old = *v;
        let b = r.h;
        let mid = Rect::new(r.x + b, r.y, r.w - 2.0 * b, r.h);
        for (k, dir) in [(1u32, -1i64), (2, 1)] {
            let cell = Rect::new(if dir < 0 { r.x } else { r.right() - b }, r.y, b, b);
            let cid = id + k;
            let a = self.act(cid, cell);
            let mut fire = a.clicked;
            if a.held {
                // Удержание: пауза, затем быстрый повтор.
                if self.pressed {
                    self.repeat = 0.0;
                }
                self.repeat += self.dt;
                if self.repeat > 0.42 {
                    self.repeat -= 0.055;
                    fire = true;
                }
            }
            if a.clicked && self.repeat > 0.36 {
                fire = false;
            }
            if fire {
                self.edit = None;
                let s = if step > 0 { step as i64 } else { smart(*v, dir) };
                let next = if dir > 0 { (*v as i64 / s + 1) * s } else { (*v as i64 - 1).div_euclid(s) * s };
                *v = next.clamp(min as i64, max as i64) as u32;
            }
            g.scale_about(cell.cx(), cell.cy(), a.scale);
            g.fill(cell, b / 2.0, RAISED_HOVER, a.hover);
            g.text(if dir < 0 { icon::MINUS } else { icon::PLUS }, cell, Style::IconSmall, TEXT, 1.0, Align::Center);
            g.reset();
            self.ring(g, cid, cell, b / 2.0);
        }
        let a = self.act(id, mid);
        let mine = self.edit.as_ref().is_some_and(|e| e.0 == id);
        if a.clicked && !mine {
            self.edit = Some((id, String::new()));
        } else if mine {
            let mut s = self.edit.take().unwrap().1;
            for c in self.chars.chars().filter(|c| c.is_ascii_digit()) {
                if s.len() < 5 {
                    s.push(c);
                }
            }
            if self.backspace {
                s.pop();
            }
            let done = self.enter || self.focus != id;
            if let (true, Ok(n)) = (done, s.parse::<u32>()) {
                *v = n.clamp(min, max);
            }
            if !done {
                self.edit = Some((id, s));
            }
        }
        match &self.edit {
            Some((e, s)) if *e == id => {
                g.stroke(mid, 6.0, FOCUS, 1.0, 1.5);
                let shown = if s.is_empty() { format!("{v}") } else { format!("{s}|") };
                g.text(&shown, mid, Style::Body, TEXT, if s.is_empty() { 0.5 } else { 1.0 }, Align::Center);
            }
            _ => {
                g.text(&format!("{v}\u{a0}{unit}"), mid, Style::Body, TEXT, dim.max(a.hover), Align::Center);
                self.ring(g, id, mid, 6.0);
            }
        }
        debug_assert!(old == *v || (*v >= min && *v <= max));
    }
}

/// Шаг растёт вместе со значением: 1, 5, 10, 30, 60…
fn smart(v: u32, dir: i64) -> i64 {
    let v = if dir < 0 { v.saturating_sub(1) } else { v };
    match v {
        0..=9 => 1,
        10..=29 => 5,
        30..=59 => 10,
        60..=239 => 30,
        _ => 60,
    }
}

#[cfg(test)]
mod tests {
    use super::{smart, Rect, Ui};

    fn frame(ui: &mut Ui, r: Rect) -> bool {
        ui.begin(0.016, true);
        ui.enabled = true;
        let clicked = ui.act(1, r).clicked;
        ui.end();
        clicked
    }

    #[test]
    fn click_survives_cursor_leaving_before_the_frame() {
        let r = Rect::new(10.0, 10.0, 40.0, 40.0);
        // Нажали и отпустили между кадрами, курсор уже ушёл.
        let mut ui = Ui::default();
        ui.press(20.0, 20.0);
        ui.release(22.0, 20.0);
        (ui.mx, ui.my) = (-1000.0, -1000.0);
        assert!(ui.pending());
        assert!(frame(&mut ui, r));
        assert!(!ui.pending() && !frame(&mut ui, r), "клик срабатывает один раз");
        // То же, но кадр успел пройти между нажатием и отпусканием.
        ui.press(20.0, 20.0);
        (ui.mx, ui.my) = (-1000.0, -1000.0);
        assert!(!frame(&mut ui, r));
        ui.release(22.0, 20.0);
        (ui.mx, ui.my) = (-1000.0, -1000.0);
        assert!(frame(&mut ui, r));
        // Увели курсор и отпустили снаружи: это отмена, а не клик.
        ui.press(20.0, 20.0);
        assert!(!frame(&mut ui, r));
        ui.release(200.0, 200.0);
        assert!(!frame(&mut ui, r));
    }

    #[test]
    fn smart_steps_are_reversible() {
        let up = |v: u32| (v as i64 / smart(v, 1) + 1) * smart(v, 1);
        let down = |v: u32| (v as i64 - 1).div_euclid(smart(v, -1)) * smart(v, -1);
        assert_eq!((up(9), up(10), up(30), up(60)), (10, 15, 40, 90));
        assert_eq!((down(10), down(15), down(40), down(90)), (9, 10, 30, 60));
    }
}
