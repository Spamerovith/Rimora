//! Движение: пружины и физика пузырей внутри большого пузыря.

use crate::gfx::{Scene, MAX_ITEMS};
use crate::theme::Rgb;

#[derive(Clone, Copy, Default)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
}

impl Spring {
    pub fn at(x: f32) -> Self {
        Spring { x, v: 0.0 }
    }
    /// Полунеявный Эйлер с дроблением шага: устойчив при просадках кадров.
    pub fn step(&mut self, target: f32, k: f32, zeta: f32, dt: f32) {
        let n = (dt / 0.004).ceil().max(1.0);
        let h = dt / n;
        let c = 2.0 * zeta * k.sqrt();
        for _ in 0..n as u32 {
            self.v += ((target - self.x) * k - self.v * c) * h;
            self.x += self.v * h;
        }
    }
}

/// Что показать пузырём: ключ, вес, цвет.
#[derive(Clone)]
pub struct Want {
    pub key: String,
    pub weight: f64,
    pub color: Rgb,
}

pub struct Ball {
    pub key: String,
    pub x: f32,
    pub y: f32,
    vx: f32,
    vy: f32,
    pub r: Spring,
    target: f32,
    pub glow: f32,
    color: Rgb,
    phase: f32,
}

#[derive(Default)]
pub struct Field {
    pub balls: Vec<Ball>,
    seq: u32,
}

/// Радиусы, у которых суммарная площадь занимает заданную долю круга R.
fn radii(weights: &[f64], big: f32) -> Vec<f32> {
    let (min, max) = (big * 0.085, big * 0.46);
    let goal = big * big * 0.56;
    let at = |k: f32| -> Vec<f32> { weights.iter().map(|w| (k * (*w as f32).sqrt()).clamp(min, max)).collect() };
    let (mut lo, mut hi) = (0.0f32, big * 4.0 / (weights.iter().cloned().fold(1e-9, f64::max) as f32).sqrt());
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if at(mid).iter().map(|r| r * r).sum::<f32>() > goal {
            hi = mid
        } else {
            lo = mid
        }
    }
    at(lo)
}

impl Field {
    pub fn set(&mut self, want: &[Want], big: f32) {
        let rs = radii(&want.iter().map(|w| w.weight).collect::<Vec<_>>(), big);
        for b in &mut self.balls {
            b.target = 0.0;
        }
        for (w, r) in want.iter().zip(rs) {
            if let Some(b) = self.balls.iter_mut().find(|b| b.key == w.key) {
                b.target = r;
                b.color = w.color;
            } else if self.balls.len() < MAX_ITEMS {
                self.seq += 1;
                let a = self.seq as f32 * 2.399963;
                let d = big * 0.5;
                self.balls.push(Ball {
                    key: w.key.clone(),
                    x: a.cos() * d,
                    y: a.sin() * d,
                    vx: 0.0,
                    vy: 0.0,
                    r: Spring::at(0.5),
                    target: r,
                    glow: 0.0,
                    color: w.color,
                    phase: a,
                });
            }
        }
    }

    /// `big` — радиус большого пузыря, `stir` — сила перемешивания.
    pub fn step(&mut self, dt: f32, big: f32, time: f32, stir: f32, hot: Option<&str>, still: bool) {
        let wall = big * 0.91;
        for b in &mut self.balls {
            b.r.step(b.target, 110.0, 0.62, dt);
            let on = hot == Some(b.key.as_str());
            b.glow += ((on as u32 as f32) - b.glow) * (1.0 - (-dt * 14.0).exp());
            let hold = if on || still { 0.0 } else { 1.0 };
            // Медленный водоворот, дрейф и слабое притяжение к центру.
            let ax = -b.x * 1.1 - b.y * (0.35 + stir) + 16.0 * (time * 0.5 + b.phase).sin();
            let ay = -b.y * 1.1 + b.x * (0.35 + stir) + 16.0 * (time * 0.43 + b.phase * 1.7).cos();
            b.vx += ax * dt * hold;
            b.vy += ay * dt * hold;
            let damp = (-dt * if on { 12.0 } else { 1.6 }).exp();
            b.vx *= damp;
            b.vy *= damp;
            b.x += b.vx * dt;
            b.y += b.vy * dt;
        }
        self.balls.retain(|b| b.target > 0.0 || b.r.x > 0.6);
        for _ in 0..6 {
            for i in 0..self.balls.len() {
                let (head, tail) = self.balls.split_at_mut(i + 1);
                let a = &mut head[i];
                for b in tail {
                    let (dx, dy) = (b.x - a.x, b.y - a.y);
                    let d = (dx * dx + dy * dy).sqrt().max(0.01);
                    let over = a.r.x + b.r.x + 2.0 - d;
                    if over > 0.0 {
                        let (nx, ny) = (dx / d, dy / d);
                        let (ma, mb) = (a.r.x * a.r.x, b.r.x * b.r.x);
                        let k = over * 0.5 / (ma + mb).max(0.01);
                        a.x -= nx * k * mb;
                        a.y -= ny * k * mb;
                        b.x += nx * k * ma;
                        b.y += ny * k * ma;
                        let rel = (b.vx - a.vx) * nx + (b.vy - a.vy) * ny;
                        if rel < 0.0 {
                            let j = rel * 0.7 / (ma + mb).max(0.01);
                            a.vx += nx * j * mb;
                            a.vy += ny * j * mb;
                            b.vx -= nx * j * ma;
                            b.vy -= ny * j * ma;
                        }
                    }
                }
                let a = &mut self.balls[i];
                let d = (a.x * a.x + a.y * a.y).sqrt();
                let lim = (wall - a.r.x).max(0.0);
                if d > lim {
                    let (nx, ny) = (a.x / d, a.y / d);
                    a.x = nx * lim;
                    a.y = ny * lim;
                    let out = a.vx * nx + a.vy * ny;
                    if out > 0.0 {
                        a.vx -= nx * out * 1.3;
                        a.vy -= ny * out * 1.3;
                    }
                }
            }
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<&str> {
        self.balls
            .iter()
            .find(|b| b.target > 0.0 && (b.x - x).powi(2) + (b.y - y).powi(2) < b.r.x * b.r.x)
            .map(|b| b.key.as_str())
    }

    pub fn kick(&mut self, power: f32) {
        for b in &mut self.balls {
            let d = (b.x * b.x + b.y * b.y).sqrt().max(1.0);
            b.vx += b.x / d * power - b.y / d * power;
            b.vy += b.y / d * power + b.x / d * power;
        }
    }

    pub fn emit(&self, s: &mut Scene, zoom: f32, alpha: f32) {
        for b in &self.balls {
            push(
                s,
                [s.bc[0] + b.x * zoom, s.bc[1] + b.y * zoom, b.r.x.max(0.0) * zoom * (1.0 + 0.05 * b.glow), alpha],
                b.color,
                b.glow,
            );
        }
    }
}

pub fn push(s: &mut Scene, item: [f32; 4], c: Rgb, glow: f32) {
    let n = s.count as usize;
    if n < MAX_ITEMS && item[2] > 0.3 && item[3] > 0.01 {
        s.item[n] = item;
        s.icol[n] = [c[0], c[1], c[2], glow];
        s.count += 1.0;
    }
}

/// Капля, улетающая из пузыря к рамке после очистки.
pub struct Drop {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    r: f32,
    age: f32,
}

impl Drop {
    pub fn burst(n: usize, bc: [f32; 2], br: f32) -> Vec<Drop> {
        (0..n)
            .map(|i| {
                let a = i as f32 * 2.399963 + 0.3;
                let sp = 230.0 + 190.0 * ((i * 37 % 11) as f32 / 10.0);
                Drop {
                    x: bc[0] + a.cos() * br * 0.96,
                    y: bc[1] + a.sin() * br * 0.96,
                    vx: a.cos() * sp,
                    vy: a.sin() * sp,
                    r: 3.0 + 8.0 * ((i * 53 % 13) as f32 / 12.0),
                    age: -0.012 * i as f32,
                }
            })
            .collect()
    }
    pub fn step(&mut self, dt: f32) -> bool {
        self.age += dt;
        if self.age > 0.0 {
            self.x += self.vx * dt;
            self.y += self.vy * dt;
            let k = (-dt * 0.8).exp();
            self.vx *= k;
            self.vy *= k;
        }
        self.age < 1.2
    }
    pub fn emit(&self, s: &mut Scene, c: Rgb) {
        if self.age > 0.0 {
            let fade = ((1.2 - self.age) / 0.45).clamp(0.0, 1.0);
            push(s, [self.x, self.y, self.r * (0.4 + 0.6 * fade), fade], c, 0.5);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wants(n: usize) -> Vec<Want> {
        (0..n).map(|i| Want { key: i.to_string(), weight: 1e9 / (i + 1) as f64, color: [1.0; 3] }).collect()
    }

    #[test]
    fn bubbles_stay_inside_and_apart() {
        let mut f = Field::default();
        f.set(&wants(12), 180.0);
        for i in 0..1200 {
            f.step(1.0 / 60.0, 180.0, i as f32 / 60.0, 0.0, None, false);
        }
        assert_eq!(f.balls.len(), 12);
        for (i, a) in f.balls.iter().enumerate() {
            assert!((a.x * a.x + a.y * a.y).sqrt() + a.r.x < 180.0 * 0.93, "вылет за стенку");
            for b in &f.balls[i + 1..] {
                let d = ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();
                assert!(d > a.r.x + b.r.x - 6.0, "наложение {} {}", a.key, b.key);
            }
        }
        f.set(&wants(3), 180.0);
        for i in 0..240 {
            f.step(1.0 / 60.0, 180.0, i as f32, 0.0, None, false);
        }
        assert_eq!(f.balls.len(), 3);
    }

    #[test]
    fn spring_survives_frame_drop() {
        let mut s = Spring::at(0.0);
        for _ in 0..40 {
            s.step(1.0, 400.0, 0.5, 0.1);
        }
        assert!((s.x - 1.0).abs() < 0.01);
    }
}
