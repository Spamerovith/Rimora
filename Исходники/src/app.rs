//! Состояние приложения, автоочистка и отрисовка экранов.

use crate::bubble::{Drop, Field, Spring, Want};
use crate::clean::{self, Job, Report, Source};
use crate::config::{self, Config};
use crate::gfx::{Align, Gfx, Rect, Scene, MAX_ITEMS};
use crate::patient;
use crate::sys::{self, plural, size, Mem, Sampler, Snapshot};
use crate::theme::*;
use crate::tray::Tray;
use crate::ui::{Kind, Ui};
use crate::update::{self, Status};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_CLEANED: u32 = WM_APP + 2;
pub const WM_SHOW_ME: u32 = WM_APP + 3;
pub const WM_TRIMMED: u32 = WM_APP + 4;
pub const WM_AUTOSTART: u32 = WM_APP + 5;
pub const WM_UPDATE: u32 = WM_APP + 6;

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    Overview,
    Apps,
    Parts,
}
const VIEWS: [View; 3] = [View::Overview, View::Apps, View::Parts];

/// Действия, которые открывают окна или меню. Выполняются после кадра.
pub enum Action {
    Close,
    Minimize,
    Clean(Source),
    TrimApp(String),
    Elevate,
    Autostart(bool),
    PickExe,
    OpenLog,
}

pub struct Shared {
    pub active: AtomicBool,
    slot: Mutex<Option<Snapshot>>,
}

pub struct App {
    pub hwnd: HWND,
    pub gfx: Option<Gfx>,
    pub ui: Ui,
    pub cfg: Config,
    pub tray: Tray,
    pub elevated: bool,
    pub actions: Vec<Action>,
    pub capture: bool,
    pub hotkey_busy: bool,
    pub settings: bool,
    pub cleaning: bool,
    pub focused: bool,
    pub in_game: bool,
    pub shared: Arc<Shared>,
    /// None, если при запуске не хватило памяти на поток: создаётся при показе окна.
    sampler: Option<std::thread::Thread>,
    pub view: View,
    pub selected: Option<String>,
    pub mem: Mem,
    snap: Snapshot,
    icons: HashMap<String, Vec<u8>>,
    hues: HashMap<String, usize>,
    hot: Option<String>,
    message: Option<(String, String, Instant)>,
    // Автоочистка
    last_clean: Instant,
    backoff: u64,
    // Обновление
    pub update: Status,
    /// Пользователь попросил перезапуститься в новую версию.
    pub restart: bool,
    next_check: Instant,
    active_pid: u32,
    // Анимация
    settings_t: f32,
    field: Field,
    radius: Spring,
    cx: Spring,
    cy: Spring,
    load: f32,
    pct: f32,
    time: f32,
    spin: f32,
    spin_v: f32,
    mouse: [f32; 2],
    bulge: f32,
    ripple: f32,
    flash: f32,
    busy: f32,
    progress: f32,
    inner: f32,
    drops: Vec<Drop>,
    view_t: f32,
    drag: Option<(f32, f32, f32)>,
    scroll: f32,
    scroll_to: f32,
    scroll_max: f32,
    last_focus: u32,
    last: Instant,
}

const REST: &str = "*остальные";
const BUBBLE: [f32; 2] = [360.0, 316.0];

// Идентификаторы элементов
const ID_CLEAN: u32 = 1;
const ID_SETTINGS: u32 = 2;
const ID_MIN: u32 = 3;
const ID_CLOSE: u32 = 4;
const ID_BACK: u32 = 5;
const ID_TRIM: u32 = 6;
const ID_EXCLUDE: u32 = 7;
const ID_ELEVATE: u32 = 8;
const ID_AUTO: u32 = 9;
const ID_UPDATE: u32 = 11;
const ID_SCROLL: u32 = 10;
const ID_TABS: u32 = 20;
const ID_ROWS: u32 = 100;

pub fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn ago(t: u64) -> String {
    let s = unix().saturating_sub(t);
    match s {
        0..=59 => "только что".into(),
        60..=3599 => format!("{} мин назад", s / 60),
        3600..=86399 => format!("{} ч назад", s / 3600),
        _ => format!("{} дн назад", s / 86400),
    }
}

fn now_text() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

fn percent(part: u64, total: u64) -> String {
    format!("{:.1}%", part as f64 * 100.0 / total.max(1) as f64).replace('.', ",")
}

pub fn hotkey_text(hk: u32) -> String {
    let (m, vk) = (hk >> 16, hk & 0xFFFF);
    let mut s = String::new();
    for (bit, name) in [(2, "Ctrl"), (1, "Alt"), (4, "Shift"), (8, "Win")] {
        if m & bit != 0 {
            s += name;
            s += " + ";
        }
    }
    match vk {
        0x70..=0x87 => s += &format!("F{}", vk - 0x6F),
        0x30..=0x39 | 0x41..=0x5A => s.push(vk as u8 as char),
        0x60..=0x69 => s += &format!("Num {}", vk - 0x60),
        0x21 => s += "Page Up",
        0x22 => s += "Page Down",
        0x23 => s += "End",
        0x24 => s += "Home",
        0x2D => s += "Insert",
        0x2E => s += "Delete",
        0x13 => s += "Pause",
        _ => s += &format!("0x{vk:X}"),
    }
    s
}

/// Часть физической памяти: ключ, название, пояснение, объём, цвет.
struct Part {
    key: &'static str,
    name: &'static str,
    note: &'static str,
    bytes: u64,
    color: Rgb,
}

/// Поток, который опрашивает процессы, пока окно видно.
fn start_sampler(shared: &Arc<Shared>) -> Option<std::thread::Thread> {
    let s = shared.clone();
    let handle = patient::spawn(move || {
        let mut sampler = Sampler::default();
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        loop {
            if !s.active.load(Relaxed) {
                std::thread::park();
                continue;
            }
            let mut snap = sampler.sample();
            if let Ok(mut slot) = s.slot.lock() {
                // Значки передаются один раз: не теряем те, что ещё не забрали.
                if let Some(old) = slot.take() {
                    snap.icons.extend(old.icons);
                }
                *slot = Some(snap);
            }
            std::thread::park_timeout(Duration::from_millis(1500));
        }
    })?;
    Some(handle.thread().clone())
}

/// Пауза после автоочистки, которая не помогла: растёт до 10 минут,
/// но не бывает короче паузы из настроек.
fn next_backoff(prev: u64, cooldown: u64) -> u64 {
    (prev * 2).max(cooldown * 2).min(cooldown.max(600))
}

impl App {
    pub fn new(hwnd: HWND, cfg: Config, elevated: bool) -> App {
        let shared = Arc::new(Shared { active: AtomicBool::new(false), slot: Mutex::new(None) });
        let sampler = start_sampler(&shared);
        let mem = Mem::read();
        let now = Instant::now();
        App {
            hwnd,
            gfx: None,
            ui: Ui::default(),
            cfg,
            tray: Tray::default(),
            elevated,
            actions: Vec::new(),
            capture: false,
            hotkey_busy: false,
            settings: false,
            cleaning: false,
            focused: true,
            in_game: false,
            shared,
            sampler,
            view: View::Overview,
            selected: None,
            mem,
            snap: Snapshot::default(),
            icons: HashMap::new(),
            hues: HashMap::new(),
            hot: None,
            message: None,
            last_clean: now,
            backoff: 0,
            update: Status::Idle,
            restart: false,
            next_check: now + Duration::from_secs(5),
            active_pid: 0,
            settings_t: 0.0,
            field: Field::default(),
            radius: Spring::at(150.0),
            cx: Spring::at(BUBBLE[0]),
            cy: Spring::at(BUBBLE[1]),
            load: mem.load(),
            pct: mem.load() * 100.0,
            time: (unix() % 600) as f32,
            spin: 0.0,
            spin_v: 0.0,
            mouse: [0.0, -0.4],
            bulge: 0.0,
            ripple: 9.0,
            flash: 0.0,
            busy: 0.0,
            progress: 0.0,
            inner: 0.0,
            drops: Vec::new(),
            view_t: 1.0,
            drag: None,
            scroll: 0.0,
            scroll_to: 0.0,
            scroll_max: 0.0,
            last_focus: 0,
            last: now,
        }
    }

    pub fn set_active(&mut self, on: bool) {
        self.shared.active.store(on, Relaxed);
        if on {
            if self.sampler.is_none() {
                self.sampler = start_sampler(&self.shared);
            }
            self.wake_sampler();
        }
    }

    fn wake_sampler(&self) {
        if let Some(t) = &self.sampler {
            t.unpark();
        }
    }

    pub fn still(&self) -> bool {
        let mut on = windows::core::BOOL(1);
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some(&mut on as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        !self.cfg.anim || !on.as_bool()
    }

    /// Раз в секунду: показания, трей, автоочистка.
    pub fn tick(&mut self) {
        self.mem = Mem::read();
        let (pid, full) = clean::foreground();
        self.in_game = full;
        if pid != 0 && pid != std::process::id() {
            self.active_pid = pid;
        }
        self.tray.update(self.hwnd, &self.cfg, &self.mem);
        if self.cfg.auto_update && Instant::now() >= self.next_check {
            self.check_update();
        }
        if let Some(src) = self.due() {
            self.clean(src);
        }
    }

    pub fn check_update(&mut self) {
        if matches!(self.update, Status::Checking | Status::Ready(_)) {
            return;
        }
        self.update = Status::Checking;
        let hwnd = self.hwnd.0 as usize;
        let started = patient::spawn(move || {
            let res = Box::into_raw(Box::new(update::check()));
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_UPDATE, WPARAM(0), LPARAM(res as isize));
            }
        });
        if started.is_none() {
            self.update_checked(Err("Не хватает памяти".into()));
        }
    }

    pub fn update_checked(&mut self, res: update::Outcome) {
        // Раз в 6 часов, а без связи (например, сразу после включения ПК) через 10 минут.
        let mins = if res.is_err() { 10 } else { 360 };
        self.next_check = Instant::now() + Duration::from_secs(mins * 60);
        self.update = match res {
            Ok(Some(r)) => Status::Ready(r),
            Ok(None) => Status::Latest,
            Err(e) => Status::Failed(e),
        };
    }

    pub fn update_failed(&mut self, e: String) {
        self.restart = false;
        self.next_check = Instant::now() + Duration::from_secs(6 * 3600);
        self.say("Обновление не установлено".into(), e.clone());
        self.update = Status::Failed(e);
    }

    /// Готовое обновление, если сейчас можно перезапуститься. `hidden`: окно в трее.
    pub fn update_due(&self, hidden: bool) -> Option<update::Ready> {
        let auto = hidden && self.cfg.auto_update && !self.in_game;
        match &self.update {
            Status::Ready(r) if !self.cleaning && (self.restart || auto) => Some(r.clone()),
            _ => None,
        }
    }

    fn due(&self) -> Option<Source> {
        if self.cleaning {
            return None;
        }
        let since = self.last_clean.elapsed().as_secs();
        let (c, m) = (&self.cfg, &self.mem);
        if since >= (c.cooldown as u64).max(self.backoff) {
            if c.auto_pct && m.load() * 100.0 >= c.auto_pct_val as f32 {
                return Some(Source::AutoPercent);
            }
            if let (true, true, Some(l)) = (c.auto_free, self.elevated, m.lists) {
                // Сброс имеет смысл, только если есть что сбрасывать.
                if l.free < (c.auto_free_val as u64) << 20 && l.standby > 1 << 30 {
                    return Some(Source::AutoFree);
                }
            }
        }
        (c.auto_time && since >= c.auto_time_val as u64 * 60).then_some(Source::AutoTimer)
    }

    pub fn clean(&mut self, source: Source) {
        if self.cleaning {
            return;
        }
        self.progress = 0.0;
        self.message = None;
        clean::PROGRESS.store(0, Relaxed);
        let job = self.job(source);
        let hwnd = self.hwnd.0 as usize;
        self.cleaning = patient::spawn(move || {
            let rep = Box::into_raw(Box::new(clean::run(&job)));
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLEANED, WPARAM(0), LPARAM(rep as isize));
            }
        })
        .is_some();
        if !self.cleaning {
            // Не хватило памяти даже на поток: повторим после обычной паузы.
            self.last_clean = Instant::now();
            self.say("Очистка не началась".into(), "Windows не хватает памяти, попробуйте ещё раз".into());
        }
    }

    pub fn job(&self, source: Source) -> Job {
        Job {
            source,
            regions: self.cfg.regions,
            deep: self.cfg.deep,
            protect: self.cfg.protect,
            exclude: self.cfg.excluded(),
            elevated: self.elevated,
            active_pid: self.active_pid,
        }
        .for_auto(&self.cfg, self.in_game)
    }

    pub fn cleaned(&mut self, rep: Report) {
        let source = rep.source.unwrap_or(Source::Manual);
        self.cleaning = false;
        self.last_clean = Instant::now();
        self.mem = Mem::read();
        // Если порог не взят, повторяем всё реже, чтобы не мешать работе.
        let high = self.cfg.auto_pct && self.mem.load() * 100.0 >= self.cfg.auto_pct_val as f32;
        self.backoff = match source {
            Source::AutoPercent if high => next_backoff(self.backoff, self.cfg.cooldown as u64),
            _ => 0,
        };
        record(&mut self.cfg, &rep);

        let secs = format!("{:.1}", rep.ms as f32 / 1000.0).replace('.', ",");
        let mut sub = format!("За {secs} с");
        if rep.cache > 50 << 20 {
            sub = format!("И ещё {} кэша за {secs} с", size(rep.cache));
        }
        if rep.spared > 0 && self.cfg.protect {
            sub += &format!(" · защищено: {}", rep.spared);
        }
        let title = format!("Освобождено {}", size(rep.freed));
        if self.cfg.notify && (source != Source::Manual || self.gfx.is_none()) {
            self.tray.notify(self.hwnd, &title, &sub, self.cfg.sound);
        }
        self.message = Some((title, sub, Instant::now()));

        if !self.still() {
            self.flash = 1.0;
            self.ripple = 0.0;
            self.radius.v += 260.0;
            self.field.kick(90.0);
            let gb = (rep.freed + rep.cache) as f32 / (1u64 << 30) as f32;
            self.drops = Drop::burst((6.0 + gb * 3.0).min(22.0) as usize, [self.cx.x, self.cy.x], self.radius.x);
        }
        self.tray.update(self.hwnd, &self.cfg, &self.mem);
        self.wake_sampler();
    }

    pub fn say(&mut self, title: String, sub: String) {
        self.message = Some((title, sub, Instant::now()));
        self.wake_sampler();
    }

    /// Освобождает всё, что нужно только для видимого окна.
    pub fn release_visuals(&mut self) {
        self.gfx = None;
        self.drops = Vec::new();
        self.snap = Snapshot::default();
    }

    pub fn back(&mut self) {
        if self.ui.editing() {
            self.ui.cancel_edit();
        } else if self.settings {
            self.show_settings(false);
        } else {
            self.selected = None;
        }
    }

    pub fn show_settings(&mut self, on: bool) {
        self.settings = on;
        self.capture = false;
        self.ui.clear_focus();
        if on {
            self.scroll = 0.0;
            self.scroll_to = 0.0;
        }
    }

    fn parts(&self) -> Vec<Part> {
        let m = &self.mem;
        let l = m.lists.unwrap_or_default();
        let used = m.used();
        let compressed = self.snap.compressed;
        let programs = self.snap.programs.min(used);
        let other = used.saturating_sub(programs + compressed + m.kernel + m.file_cache + l.modified);
        let mut v = vec![
            Part { key: "#prog", name: "Программы", note: "Личная память всех запущенных программ и служб", bytes: programs, color: BUBBLES[1] },
            Part { key: "#shared", name: "Общее", note: "Общие библиотеки программ, драйверы и буферы видеокарты", bytes: other, color: BUBBLES[3] },
            Part { key: "#kernel", name: "Ядро Windows", note: "Служебные данные ядра и драйверов", bytes: m.kernel, color: BUBBLES[4] },
            Part { key: "#files", name: "Файлы", note: "Файлы, с которыми система работает прямо сейчас", bytes: m.file_cache, color: BUBBLES[6] },
            Part { key: "#zip", name: "Сжатая память", note: "Давно не нужные страницы в сжатом виде", bytes: compressed, color: BUBBLES[5] },
        ];
        if m.lists.is_some() {
            v.push(Part { key: "#mod", name: "Изменённая", note: "Ждёт записи на диск, после этого освободится", bytes: l.modified, color: BUBBLES[2] });
            v.push(Part { key: "#cache", name: "Кэш", note: "Файлы про запас. Windows сама отдаёт эту память программам", bytes: l.standby, color: BUBBLES[0] });
            v.push(Part { key: "#free", name: "Свободно", note: "Пустая память, которую пока никто не использует", bytes: l.free, color: CONTROL_OFF });
        } else {
            v.push(Part { key: "#free", name: "Доступно", note: "Кэш и свободная память вместе", bytes: m.avail, color: CONTROL_OFF });
        }
        v.retain(|p| p.bytes > 0);
        v
    }

    fn wants(&mut self) -> Vec<Want> {
        match self.view {
            View::Overview => Vec::new(),
            View::Parts => self
                .parts()
                .into_iter()
                .map(|p| Want { key: p.key.into(), weight: p.bytes as f64, color: p.color })
                .collect(),
            View::Apps => {
                let mut v = Vec::new();
                for a in self.snap.apps.iter().take(sys::TOP) {
                    let n = self.hues.len();
                    let hue = *self.hues.entry(a.exe.clone()).or_insert(n);
                    v.push(Want { key: a.exe.clone(), weight: a.bytes as f64, color: BUBBLES[hue % BUBBLES.len()] });
                }
                let rest: u64 = self.snap.apps.iter().skip(sys::TOP).map(|a| a.bytes).sum();
                if rest > 0 {
                    v.push(Want { key: REST.into(), weight: rest as f64, color: CONTROL_OFF });
                }
                v
            }
        }
    }

    /// Заголовок и пояснение под пузырём.
    fn info(&self) -> (String, String) {
        let m = &self.mem;
        let key = self.hot.as_deref().or(self.selected.as_deref());
        if let (Some(k), View::Apps) = (key, self.view) {
            if k == REST {
                let rest = &self.snap.apps[self.snap.apps.len().min(sys::TOP)..];
                let b: u64 = rest.iter().map(|a| a.bytes).sum();
                let n = rest.len() as u64;
                return (
                    "Остальные программы".into(),
                    format!("{} · {} · {n} {}", size(b), percent(b, m.total), plural(n, "программа", "программы", "программ")),
                );
            }
            if let Some(a) = self.snap.apps.iter().find(|a| a.exe == k) {
                let n = a.count as u64;
                let mut s = format!(
                    "{} · {} · {n} {}",
                    size(a.bytes),
                    percent(a.bytes, m.total),
                    plural(n, "процесс", "процесса", "процессов")
                );
                if self.cfg.excluded().contains(&a.exe) {
                    s += " · в исключениях";
                }
                return (a.name.clone(), s);
            }
        }
        if let (Some(k), View::Parts) = (key, self.view) {
            if let Some(p) = self.parts().into_iter().find(|p| p.key == k) {
                return (format!("{}: {} · {}", p.name, size(p.bytes), percent(p.bytes, m.total)), p.note.into());
            }
        }
        if let Some((a, b, t)) = &self.message {
            if t.elapsed() < Duration::from_secs(8) {
                return (a.clone(), b.clone());
            }
        }
        match self.view {
            View::Overview => {
                let mut v = Vec::new();
                if let Some(l) = m.lists {
                    v.push(format!("Кэш {}", size(l.standby)));
                }
                if self.snap.compressed > 0 {
                    v.push(format!("сжато {}", size(self.snap.compressed)));
                }
                v.push(format!("с файлом подкачки {} из {}", size(m.commit), size(m.commit_limit)));
                (format!("Доступно {}", size(m.avail)), v.join(" · "))
            }
            View::Apps => match self.snap.apps.first() {
                Some(a) => {
                    let n = self.snap.apps.len() as u64;
                    (
                        format!("Больше всего занимает {}", a.name),
                        format!("{} · всего {n} {}", size(a.bytes), plural(n, "программа", "программы", "программ")),
                    )
                }
                None => ("Считаю программы…".into(), String::new()),
            },
            View::Parts => {
                let second = match m.lists {
                    Some(l) => format!("Кэш {} · свободно {}", size(l.standby), size(l.free)),
                    None => format!("Доступно {}", size(m.avail)),
                };
                (format!("Занято {} из {}", size(m.used()), size(m.total)), second)
            }
        }
    }

    /// Один кадр. Ошибка означает потерю видеоустройства.
    pub fn frame(&mut self, interval: u32) -> windows::core::Result<()> {
        let Some(g) = self.gfx.take() else { return Ok(()) };
        let still = self.still();
        let dt = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        if let Some(s) = self.shared.slot.try_lock().ok().and_then(|mut s| s.take()) {
            self.icons.extend(s.icons.iter().cloned());
            self.snap = Snapshot { icons: Vec::new(), ..s };
        }
        self.animate(dt, still);
        let scene = self.scene(&g, still);
        g.begin(&scene)?;
        self.ui.begin(dt, still);

        let st = self.settings_t;
        let main = (1.0 - st * 2.0).clamp(0.0, 1.0);
        let sett = (st * 2.0 - 1.0).clamp(0.0, 1.0);
        if main > 0.0 {
            g.alpha.set(main);
            self.ui.enabled = !self.settings;
            self.main_screen(&g);
        }
        if sett > 0.0 {
            g.alpha.set(sett);
            self.ui.enabled = self.settings;
            self.settings_screen(&g, (1.0 - sett) * 16.0);
        }
        g.alpha.set(1.0);
        self.ui.enabled = true;
        if self.ui.icon(&g, ID_MIN, Rect::new(604.0, 28.0, 36.0, 36.0), icon::MINIMIZE, true) {
            self.actions.push(Action::Minimize);
        }
        if self.ui.icon(&g, ID_CLOSE, Rect::new(644.0, 28.0, 36.0, 36.0), icon::CLOSE, true) {
            self.actions.push(Action::Close);
        }
        self.ui.end();
        let r = g.end(interval);
        if r.is_ok() {
            self.gfx = Some(g);
        }
        r
    }

    fn animate(&mut self, dt: f32, still: bool) {
        let ease = |k: f32| if still { 1.0 } else { 1.0 - (-dt * k).exp() };
        let m = &self.mem;
        self.load += (m.load() - self.load) * ease(3.5);
        self.pct += (m.load() * 100.0 - self.pct) * ease(4.0);
        let target = self.settings as u32 as f32;
        let step = if still { 1.0 } else { dt / 0.30 };
        self.settings_t += (target - self.settings_t).clamp(-step, step);
        self.view_t = (self.view_t + if still { 1.0 } else { dt / 0.22 }).min(1.0);
        self.busy += (self.cleaning as u32 as f32 - self.busy) * ease(6.0);
        self.inner += ((self.view != View::Overview) as u32 as f32 - self.inner) * ease(6.0);
        self.flash *= (-dt * 2.6).exp();
        self.ripple += dt;
        self.progress += (clean::PROGRESS.load(Relaxed) as f32 / 1000.0 - self.progress).max(0.0) * ease(9.0);

        let (tx, ty, tr) = if self.settings {
            (97.0, 46.0, 15.0)
        } else {
            let full = 162.0 + 26.0 * self.load;
            (BUBBLE[0], BUBBLE[1], full * (1.0 - 0.07 * self.busy))
        };
        if still {
            (self.cx, self.cy, self.radius) = (Spring::at(tx), Spring::at(ty), Spring::at(tr));
        } else {
            self.cx.step(tx, 90.0, 0.95, dt);
            self.cy.step(ty, 90.0, 0.95, dt);
            self.radius.step(tr, 90.0, if self.settings { 0.95 } else { 0.55 }, dt);
            self.time += dt * (1.0 + 2.2 * self.busy);
            self.spin_v += (0.28 + 4.5 * self.busy - self.spin_v) * (1.0 - (-dt * 1.6).exp());
            self.spin += self.spin_v * dt;
        }

        // Курсор притягивает плёнку.
        let r = self.radius.x.max(1.0);
        let (dx, dy) = ((self.ui.mx - self.cx.x) / r, (self.ui.my - self.cy.x) / r);
        let near = !self.settings && !still && dx * dx + dy * dy < 1.5;
        self.bulge += (near as u32 as f32 - self.bulge) * ease(5.0);
        if near {
            let k = ease(10.0);
            self.mouse[0] += (dx - self.mouse[0]) * k;
            self.mouse[1] += (dy - self.mouse[1]) * k;
        }

        let want = self.wants();
        let big = 162.0 + 26.0 * self.mem.load();
        self.field.set(&want, big);
        let hot = self.hot.clone().or(self.selected.clone());
        self.field.step(dt, big, self.time, self.busy * 5.0, hot.as_deref(), still);
        if still {
            // Без анимации пузыри сразу встают на места.
            for _ in 0..20 {
                self.field.step(0.05, big, self.time, 0.0, None, false);
            }
        }
        self.drops.retain_mut(|d| d.step(dt));
    }

    fn scene(&self, g: &Gfx, still: bool) -> Scene {
        let small = self.settings_t;
        let mut s = Scene {
            win: [W, H],
            scale: g.scale,
            time: self.time,
            bc: [self.cx.x, self.cy.x],
            br: self.radius.x.max(4.0),
            wob: if still { 0.012 } else { 0.026 + 0.028 * self.busy + 0.012 * self.bulge },
            mouse: self.mouse,
            bulge: self.bulge,
            ripple: if still { 9.0 } else { self.ripple },
            spin: self.spin,
            busy: self.busy,
            flash: self.flash,
            count: 0.0,
            load: self.load,
            inner: self.inner,
            pad: [0.0; 2],
            item: [[0.0; 4]; MAX_ITEMS],
            icol: [[0.0; 4]; MAX_ITEMS],
        };
        let big = 162.0 + 26.0 * self.mem.load();
        let alpha = (1.0 - small * 2.0).clamp(0.0, 1.0);
        self.field.emit(&mut s, self.radius.x / big, alpha);
        for d in &self.drops {
            d.emit(&mut s, ACTION);
        }
        s
    }

    fn set_view(&mut self, v: View) {
        self.view = v;
        self.view_t = 0.0;
        self.selected = None;
        self.hot = None;
        self.message = None;
    }

    fn main_screen(&mut self, g: &Gfx) {
        let a = g.alpha.get();
        g.text("Rimora", Rect::new(40.0, 28.0, 150.0, 36.0), Style::Title, TEXT, 1.0, Align::Left);
        let sel = VIEWS.iter().position(|v| *v == self.view).unwrap_or(0);
        if let Status::Ready(_) = self.update {
            if self.ui.button(g, ID_UPDATE, Rect::new(106.0, 30.0, 92.0, 32.0), "Обновить", Kind::Ghost) {
                self.restart = true;
            }
        }
        let tabs = Rect::new(210.0, 28.0, 300.0, 36.0);
        if let Some(i) = self.ui.segmented(g, ID_TABS, tabs, &["Обзор", "Программы", "Состав"], sel) {
            self.set_view(VIEWS[i]);
        }
        if self.ui.icon(g, ID_SETTINGS, Rect::new(564.0, 28.0, 36.0, 36.0), icon::SETTINGS, false) {
            self.show_settings(true);
        }
        self.bubble_input();

        let (cx, cy, r) = (self.cx.x, self.cy.x, self.radius.x);
        g.alpha.set(a * self.view_t);
        if self.view == View::Overview {
            let n = format!("{}%", self.pct.round() as u32);
            g.text(&n, Rect::new(cx - 150.0, cy - 62.0, 300.0, 92.0), Style::Hero, TEXT, 1.0, Align::Center);
            let of = format!("{} из {}", size(self.mem.used()), size(self.mem.total));
            g.text(&of, Rect::new(cx - 150.0, cy + 32.0, 300.0, 22.0), Style::Body, TEXT, 0.86, Align::Center);
        } else {
            self.labels(g, cx, cy, r);
        }
        g.alpha.set(a);

        let (title, sub) = self.info();
        g.text(&title, Rect::new(60.0, 534.0, 600.0, 26.0), Style::Title, TEXT, 1.0, Align::Center);
        g.text(&sub, Rect::new(60.0, 561.0, 600.0, 20.0), Style::Small, TEXT2, 1.0, Align::Center);
        self.footer(g);
    }

    fn bubble_input(&mut self) {
        let (cx, cy, r) = (self.cx.x, self.cy.x, self.radius.x);
        let enabled = self.ui.enabled;
        let over = |(x, y): (f32, f32)| enabled && (x - cx).powi(2) + (y - cy).powi(2) < r * r;
        let at = if self.ui.pressed { self.ui.press_at } else { (self.ui.mx, self.ui.my) };
        let (dx, dy) = (at.0 - cx, at.1 - cy);
        let inside = over(at);
        let big = 162.0 + 26.0 * self.mem.load();
        let zoom = big / r.max(1.0);
        if self.drag.is_none() {
            self.hot = if inside { self.field.hit(dx * zoom, dy * zoom).map(String::from) } else { None };
        }
        if inside {
            self.ui.hand = true;
        }
        if inside && self.ui.pressed {
            self.drag = Some((at.0, at.0, 0.0));
            self.ripple = 0.0;
            self.ui.clear_focus();
        }
        if let Some((_, last, moved)) = &mut self.drag {
            // Перетаскивание раскручивает пузырь.
            let x = if self.ui.released { self.ui.release_at.0 } else { self.ui.mx };
            let d = x - *last;
            *last = x;
            *moved += d.abs();
            if *moved > 4.0 && self.ui.dt > 0.0 {
                let v = (d / r.max(1.0) / self.ui.dt).clamp(-9.0, 9.0);
                self.spin_v += (v - self.spin_v) * 0.35;
            }
            if self.ui.released || !self.ui.down {
                let click = self.ui.released && *moved <= 4.0 && over(self.ui.release_at);
                self.drag = None;
                if click {
                    self.bubble_click();
                }
            }
        }
    }

    fn bubble_click(&mut self) {
        match (&self.hot, self.view) {
            (Some(k), View::Apps | View::Parts) if k != REST => {
                self.selected = if self.selected.as_ref() == Some(k) { None } else { Some(k.clone()) };
            }
            (Some(_), _) => {}
            (None, _) if self.selected.is_some() => self.selected = None,
            _ => {
                let i = VIEWS.iter().position(|v| *v == self.view).unwrap_or(0);
                self.set_view(VIEWS[(i + 1) % VIEWS.len()]);
            }
        }
    }

    fn labels(&self, g: &Gfx, cx: f32, cy: f32, r: f32) {
        let big = 162.0 + 26.0 * self.mem.load();
        let zoom = r / big;
        let parts = self.parts();
        for b in &self.field.balls {
            let (x, y, br) = (cx + b.x * zoom, cy + b.y * zoom, b.r.x * zoom);
            let w = br * 1.7;
            let line = |s: &str, dy: f32, st: Style, al: f32| {
                g.text(s, Rect::new(x - w / 2.0, y + dy - 9.0, w, 18.0), st, TEXT, al, Align::Center);
            };
            if self.view == View::Parts {
                let Some(p) = parts.iter().find(|p| p.key == b.key) else { continue };
                if br > 46.0 {
                    line(p.name, -9.0, Style::Small, 0.9);
                    line(&size(p.bytes), 9.0, Style::Label, 1.0);
                } else if br > 30.0 {
                    line(&size(p.bytes), 0.0, Style::Small, 1.0);
                }
                continue;
            }
            if b.key == REST {
                if br > 30.0 {
                    line("Ещё", 0.0, Style::Small, 0.9);
                }
                continue;
            }
            let Some(app) = self.snap.apps.iter().find(|a| a.exe == b.key) else { continue };
            let icon = self.icons.get(&b.key);
            if br > 38.0 {
                if let Some(px) = icon {
                    g.app_icon(&b.key, px, x, y - 10.0, (br * 0.62).min(40.0), 1.0);
                    line(&size(app.bytes), br.min(62.0) * 0.36 + 6.0, Style::Small, 1.0);
                } else {
                    line(&app.name, -9.0, Style::Small, 0.9);
                    line(&size(app.bytes), 9.0, Style::Small, 1.0);
                }
            } else if br > 12.0 {
                match icon {
                    Some(px) => g.app_icon(&b.key, px, x, y, br * 0.95, 1.0),
                    None if br > 18.0 => {
                        let first: String = app.name.chars().take(1).collect();
                        line(&first.to_uppercase(), 0.0, Style::Label, 1.0);
                    }
                    None => {}
                }
            }
        }
    }

    fn footer(&mut self, g: &Gfx) {
        let y = 608.0;
        let clean = Rect::new(250.0, y, 220.0, 52.0);
        let done = self.message.as_ref().is_some_and(|m| m.2.elapsed() < Duration::from_millis(1600));
        let label = match (self.cleaning, done) {
            (true, _) => "Очищаю…",
            (_, true) => "Готово",
            _ => "Очистить",
        };
        let prog = self.cleaning.then_some(self.progress);
        if self.ui.progress_button(g, ID_CLEAN, clean, label, prog) {
            self.actions.push(Action::Clean(Source::Manual));
        }

        let app = self.selected.clone().filter(|_| self.view == View::Apps);
        if let Some(exe) = app {
            let by = y + 6.0;
            if self.ui.button(g, ID_TRIM, Rect::new(40.0, by, 190.0, 40.0), "Освободить", Kind::Ghost) {
                self.actions.push(Action::TrimApp(exe.clone()));
            }
            let l = if self.cfg.excluded().contains(&exe) { "Убрать из исключений" } else { "Не очищать" };
            if self.ui.button(g, ID_EXCLUDE, Rect::new(490.0, by, 190.0, 40.0), l, Kind::Ghost) {
                self.cfg.toggle_excluded(&exe);
                self.cfg.save();
            }
            return;
        }

        let l = |dy: f32| Rect::new(40.0, y + dy, 190.0, 20.0);
        g.text("Последняя очистка", l(6.0), Style::Small, TEXT2, 1.0, Align::Left);
        let last = if self.cfg.last_time == 0 {
            "ещё не было".to_string()
        } else {
            format!("{}, {}", size(self.cfg.last_freed), ago(self.cfg.last_time))
        };
        g.text(&last, l(26.0), Style::Label, TEXT, 1.0, Align::Left);

        if !self.elevated {
            if self.ui.button(g, ID_ELEVATE, Rect::new(490.0, y + 6.0, 190.0, 40.0), "Дать полный доступ", Kind::Ghost) {
                self.actions.push(Action::Elevate);
            }
            return;
        }
        let r = Rect::new(490.0, y, 190.0, 52.0);
        let act = self.ui.act(ID_AUTO, r);
        let c = &self.cfg;
        let mut v = Vec::new();
        if c.auto_pct {
            v.push(format!("при {}%", c.auto_pct_val));
        }
        if c.auto_time {
            v.push(format!("раз в {} мин", c.auto_time_val));
        }
        if c.auto_free {
            v.push("для игр".into());
        }
        let text = if v.is_empty() { "выключена".into() } else { v.join(", ") };
        g.text("Автоочистка", Rect::new(r.x, y + 6.0, r.w, 20.0), Style::Small, TEXT2, 1.0, Align::Right);
        let col = if act.hover > 0.5 { FOCUS } else { TEXT };
        g.text(&text, Rect::new(r.x, y + 26.0, r.w, 20.0), Style::Label, col, 1.0, Align::Right);
        if self.ui.kbd && self.ui.focus == ID_AUTO {
            g.stroke(r.grow(4.0), 12.0, FOCUS, 1.0, 2.0);
        }
        if act.clicked {
            self.show_settings(true);
        }
    }

    fn settings_screen(&mut self, g: &Gfx, shift: f32) {
        if self.ui.icon(g, ID_BACK, Rect::new(36.0, 28.0, 36.0, 36.0), icon::BACK, false) {
            self.show_settings(false);
        }
        g.text("Настройки", Rect::new(126.0, 28.0, 200.0, 36.0), Style::Title, TEXT, 1.0, Align::Left);

        let view = Rect::new(50.0, 82.0, 620.0, 616.0);
        self.scroll_to = (self.scroll_to - self.ui.wheel * 96.0).clamp(0.0, self.scroll_max);
        let k = if self.ui.still { 1.0 } else { 1.0 - (-self.ui.dt * 20.0).exp() };
        self.scroll += (self.scroll_to - self.scroll) * k;

        let mut cfg = self.cfg.clone();
        g.clip(view);
        self.ui.clip = Some(view);
        let mut p = Page { g, y: view.y - self.scroll + 4.0 + shift, id: ID_ROWS };
        let total = self.rows(&mut p, &mut cfg);
        let end = p.y;
        self.ui.clip = None;
        g.unclip();
        self.scroll_max = (end + self.scroll - shift - view.bottom() + 20.0).max(0.0);
        let _ = total;

        // Прокрутка следует за клавиатурным фокусом.
        if self.ui.kbd && self.ui.focus != self.last_focus && self.ui.focus >= ID_ROWS {
            if let Some(r) = self.ui.focus_rect {
                if r.y < view.y + 20.0 {
                    self.scroll_to += r.y - view.y - 60.0;
                } else if r.bottom() > view.bottom() - 20.0 {
                    self.scroll_to += r.bottom() - view.bottom() + 60.0;
                }
                self.scroll_to = self.scroll_to.clamp(0.0, self.scroll_max);
            }
        }
        self.last_focus = self.ui.focus;

        if self.scroll > 1.0 {
            g.fill(Rect::new(56.0, view.y - 1.0, 608.0, 1.0), 0.0, WHITE, 0.08);
        }
        if self.scroll_max > 0.0 {
            let track = Rect::new(676.0, 100.0, 14.0, 560.0);
            let hit = self.ui.focus;
            let a = self.ui.act(ID_SCROLL, track);
            if self.ui.focus == ID_SCROLL {
                self.ui.focus = hit;
            }
            let h = track.h * view.h / (view.h + self.scroll_max);
            let span = track.h - h;
            if self.ui.active == ID_SCROLL {
                let t = (self.ui.my - track.y - h / 2.0) / span;
                self.scroll_to = t.clamp(0.0, 1.0) * self.scroll_max;
            }
            let y = track.y + span * (self.scroll / self.scroll_max).clamp(0.0, 1.0);
            g.fill(Rect::new(track.x + 5.0, y, 4.0, h), 2.0, CONTROL_OFF, 0.7 + 0.3 * a.hover);
        }
        if cfg != self.cfg {
            self.apply(cfg);
        }
    }

    fn rows(&mut self, p: &mut Page, cfg: &mut Config) -> usize {
        let limited = !self.elevated;
        let busy = self.hotkey_busy && cfg.hotkey_on;
        let capture = self.capture;
        let actions = &mut self.actions;
        let ui = &mut self.ui;
        let mut autostart = cfg.autostart;
        let mut want_capture = capture;
        let mut remove = None;
        let excluded = cfg.excluded();
        let mut bits: [bool; 8] = std::array::from_fn(|i| cfg.regions & (1 << i) != 0);
        let [sets, file, vol, modif, stand, low, reg, comb] = &mut bits;

        p.group(ui, "Автоочистка", vec![
            Row::Num("При заполнении памяти", "", Some(&mut cfg.auto_pct), &mut cfg.auto_pct_val, 10, 99, 1, "%"),
            Row::Num("По таймеру, каждые", "", Some(&mut cfg.auto_time), &mut cfg.auto_time_val, 1, 1440, 0, "мин"),
            Row::Num(
                "Когда свободно меньше",
                if limited { "Нужен полный доступ" } else { "Сбрасывает только кэш. Помогает от рывков в играх" },
                Some(&mut cfg.auto_free), &mut cfg.auto_free_val, 128, 65536, 128, "МБ",
            ),
            Row::Num("Пауза между очистками", "Не действует на таймер", None, &mut cfg.cooldown, 10, 3600, 10, "с"),
            Row::Toggle("Полная автоочистка", "Сбрасывать весь кэш и изменённые страницы. Возможна короткая пауза", &mut cfg.auto_full),
        ]);
        let mut rows = vec![
            Row::Toggle("Не трогать игры", "Полноэкранные и установленные через Steam, Epic, Xbox и другие магазины", &mut cfg.protect),
            Row::Toggle("Щадящая автоочистка во время игры", "Только фоновые программы и самый ненужный кэш", &mut cfg.gentle),
        ];
        for e in &excluded {
            rows.push(Row::Button(e, "Не очищается", "Убрать", Click::Remove(e.clone())));
        }
        rows.push(Row::Button("Исключения", "Эти программы очистка не затронет", "Добавить", Click::Add));
        match p.group(ui, "Защита", rows) {
            Some(Click::Remove(e)) => remove = Some(e),
            Some(Click::Add) => actions.push(Action::PickExe),
            _ => {}
        }
        p.group(ui, "Что очищать", vec![
            Row::Toggle("Рабочие наборы программ", "Память, которой программы сейчас не пользуются", sets),
            Row::Toggle("Системный файловый кэш", "", file),
            Row::Toggle("Кэш изменённых файлов", "Записывает отложенные данные на диски", vol),
            Row::Toggle("Изменённые страницы", "Записывает их на диск. Возможна короткая пауза", modif),
            Row::Toggle("Весь кэш (standby)", "Первый запуск программ после очистки будет чуть дольше", stand),
            Row::Toggle("Кэш низкого приоритета", "Входит во весь кэш, отдельно нужен для мягкой очистки", low),
            Row::Toggle("Кэш реестра", "", reg),
            Row::Toggle("Объединение одинаковых страниц", "", comb),
            Row::Toggle("Глубокая очистка", "До трёх проходов, пока освобождается заметный объём", &mut cfg.deep),
        ]);
        let hk = if capture { "Нажмите сочетание".to_string() } else { hotkey_text(cfg.hotkey) };
        let hit = p.group(ui, "Приложение", vec![
            Row::Toggle("Запускать вместе с Windows", "В трее, без запроса прав", &mut autostart),
            Row::Toggle("Обычный запуск тоже в трей", "", &mut cfg.start_tray),
            Row::Toggle("При закрытии сворачивать в трей", "", &mut cfg.close_tray),
            Row::Toggle("Поверх всех окон", "", &mut cfg.topmost),
            Row::Toggle("Спрашивать перед очисткой", "", &mut cfg.confirm),
            Row::Key(
                "Очистка горячей клавишей",
                if busy { "Это сочетание занято другой программой" } else { "" },
                &mut cfg.hotkey_on, &hk,
            ),
            Row::Toggle("Анимация", "", &mut cfg.anim),
        ]);
        if let Some(Click::Key) = hit {
            want_capture = !capture;
        }
        p.group(ui, "Трей и уведомления", vec![
            Row::Num("Жёлтый значок от", "", None, &mut cfg.warn, 1, 98, 1, "%"),
            Row::Num("Красный значок от", "", None, &mut cfg.danger, 2, 99, 1, "%"),
            Row::Choice("Двойной щелчок", &mut cfg.dbl_click),
            Row::Choice("Средняя кнопка мыши", &mut cfg.mid_click),
            Row::Toggle("Уведомлять о результате", "", &mut cfg.notify),
            Row::Toggle("Звук уведомлений", "", &mut cfg.sound),
        ]);
        let n = cfg.clean_count as u64;
        let stat = format!("{} за {n} {}", size(cfg.total_freed), plural(n, "очистку", "очистки", "очисток"));
        let (state, action) = match &self.update {
            Status::Idle => ("Ещё не проверялась".to_string(), "Проверить"),
            Status::Checking => ("Проверяю обновления…".into(), "Проверить"),
            Status::Latest => ("Это последняя версия".into(), "Проверить"),
            Status::Ready(r) => (format!("Версия {} скачана и проверена", r.version), "Обновить"),
            Status::Failed(e) => (e.clone(), "Повторить"),
        };
        let title = format!("Rimora {}", update::VERSION);
        let hit = p.group(ui, "Обновления", vec![
            Row::Toggle("Обновлять автоматически", "Ставится, когда окно в трее, или при выходе", &mut cfg.auto_update),
            Row::Button(&title, &state, action, Click::Update),
        ]);
        let update_click = matches!(hit, Some(Click::Update));
        let hit = p.group(ui, "Журнал и статистика", vec![
            Row::Toggle("Вести журнал очисток", "", &mut cfg.log),
            Row::Button("Файл журнала", "", "Открыть", Click::Log),
            Row::Button("Всего освобождено", &stat, "Сбросить", Click::Reset),
        ]);
        match hit {
            Some(Click::Log) => actions.push(Action::OpenLog),
            Some(Click::Reset) => {
                (cfg.total_freed, cfg.clean_count, cfg.last_time, cfg.last_freed) = (0, 0, 0, 0);
            }
            _ => {}
        }

        if autostart != cfg.autostart {
            actions.push(Action::Autostart(autostart));
        }
        if let Some(e) = remove {
            cfg.toggle_excluded(&e);
        }
        cfg.regions = bits.iter().enumerate().fold(0, |m, (i, b)| m | (*b as u32) << i);
        cfg.danger = cfg.danger.max(cfg.warn + 1);
        self.capture = want_capture;
        if update_click {
            match self.update {
                Status::Ready(_) => self.restart = true,
                _ => self.check_update(),
            }
        }
        excluded.len()
    }

    pub fn apply(&mut self, cfg: Config) {
        let hk = (cfg.hotkey_on, cfg.hotkey) != (self.cfg.hotkey_on, self.cfg.hotkey);
        let top = cfg.topmost != self.cfg.topmost;
        self.cfg = cfg;
        self.cfg.save();
        if hk {
            crate::register_hotkey(self);
        }
        if top {
            crate::apply_topmost(self);
        }
        self.tray.update(self.hwnd, &self.cfg, &self.mem);
    }
}

/// Обновляет статистику и журнал. Общая часть окна и командной строки.
pub fn record(cfg: &mut Config, rep: &Report) {
    cfg.total_freed += rep.freed;
    cfg.clean_count += 1;
    cfg.last_time = unix();
    cfg.last_freed = rep.freed;
    cfg.save();
    if cfg.log || rep.source == Some(Source::CommandLine) {
        rep.log(&now_text());
    }
}

pub fn log_path() -> std::path::PathBuf {
    config::dir().join("rimora.log")
}

enum Click {
    Remove(String),
    Add,
    Key,
    Log,
    Reset,
    Update,
}

enum Row<'a> {
    Toggle(&'a str, &'a str, &'a mut bool),
    /// название, пояснение, переключатель, значение, минимум, максимум, шаг (0 = умный), единица
    Num(&'a str, &'a str, Option<&'a mut bool>, &'a mut u32, u32, u32, u32, &'a str),
    Choice(&'a str, &'a mut u32),
    Key(&'a str, &'a str, &'a mut bool, &'a str),
    Button(&'a str, &'a str, &'a str, Click),
}

impl Row<'_> {
    fn text(&self) -> (&str, &str) {
        match self {
            Row::Toggle(a, b, _) | Row::Num(a, b, ..) | Row::Key(a, b, ..) | Row::Button(a, b, ..) => (a, b),
            Row::Choice(a, _) => (a, ""),
        }
    }
    fn height(&self) -> f32 {
        if self.text().1.is_empty() { 48.0 } else { 62.0 }
    }
}

struct Page<'g> {
    g: &'g Gfx,
    y: f32,
    id: u32,
}

impl Page<'_> {
    /// Заголовок и группа строк на общей подложке.
    fn group(&mut self, ui: &mut Ui, title: &str, rows: Vec<Row>) -> Option<Click> {
        let g = self.g;
        let (x, w) = (56.0, 608.0);
        g.text(title, Rect::new(x + 16.0, self.y, w, 32.0), Style::Label, TEXT2, 1.0, Align::Left);
        self.y += 36.0;
        let h: f32 = rows.iter().map(|r| r.height()).sum();
        g.fill(Rect::new(x, self.y, w, h), 18.0, SURFACE, 1.0);
        let right = x + w - 16.0;
        let mut out = None;
        for (i, row) in rows.into_iter().enumerate() {
            let h = row.height();
            let cy = self.y + h / 2.0;
            if i > 0 {
                g.fill(Rect::new(x + 16.0, self.y, w - 16.0, 1.0), 0.0, WHITE, 0.08);
            }
            let (label, sub) = row.text();
            let room = match &row {
                Row::Toggle(..) => 504.0,
                Row::Choice(..) => 196.0,
                _ => 330.0,
            };
            if sub.is_empty() {
                g.text(label, Rect::new(x + 16.0, cy - 12.0, room, 24.0), Style::Body, TEXT, 1.0, Align::Left);
            } else {
                g.text(label, Rect::new(x + 16.0, cy - 22.0, room, 22.0), Style::Body, TEXT, 1.0, Align::Left);
                g.text(sub, Rect::new(x + 16.0, cy + 1.0, room, 19.0), Style::Small, TEXT2, 1.0, Align::Left);
            }
            let id = self.id;
            self.id += 8;
            match row {
                Row::Toggle(_, _, v) => ui.toggle(g, id, right, cy, v),
                Row::Num(_, _, on, v, min, max, step, unit) => {
                    let (end, lit) = match &on {
                        Some(b) => (right - 60.0, **b),
                        None => (right, true),
                    };
                    let r = Rect::new(end - 152.0, cy - 16.0, 152.0, 32.0);
                    ui.stepper(g, id, r, v, min, max, step, unit, if lit { 1.0 } else { 0.62 });
                    if let Some(b) = on {
                        ui.toggle(g, id + 4, right, cy, b);
                    }
                }
                Row::Choice(_, v) => {
                    let r = Rect::new(right - 372.0, cy - 16.0, 372.0, 32.0);
                    if let Some(i) = ui.segmented(g, id, r, &["Открыть", "Очистить", "Диспетчер задач"], *v as usize) {
                        *v = i as u32;
                    }
                }
                Row::Key(_, _, on, text) => {
                    let r = Rect::new(right - 60.0 - 152.0, cy - 16.0, 152.0, 32.0);
                    if ui.button(g, id, r, text, Kind::Ghost) {
                        out = Some(Click::Key);
                    }
                    ui.toggle(g, id + 4, right, cy, on);
                }
                Row::Button(_, _, text, click) => {
                    if ui.button(g, id, Rect::new(right - 110.0, cy - 16.0, 110.0, 32.0), text, Kind::Ghost) {
                        out = Some(click);
                    }
                }
            }
            self.y += h;
        }
        self.y += 20.0;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::new(HWND::default(), Config::default(), true)
    }

    #[test]
    fn auto_rules() {
        let mut a = app();
        a.mem = Mem { total: 100 << 30, avail: 5 << 30, ..Default::default() };
        assert!(a.due().is_none(), "пауза после запуска");
        a.last_clean = Instant::now().checked_sub(Duration::from_secs(40)).unwrap();
        assert!(a.due() == Some(Source::AutoPercent));
        a.backoff = 120;
        assert!(a.due().is_none(), "неудачная очистка увеличивает паузу");
        a.backoff = 0;
        a.mem.avail = 60 << 30;
        assert!(a.due().is_none());
        a.cfg.auto_free = true;
        a.mem.lists = Some(sys::Lists { free: 100 << 20, modified: 0, standby: 8 << 30 });
        assert!(a.due() == Some(Source::AutoFree));
        a.mem.lists = Some(sys::Lists { free: 100 << 20, modified: 0, standby: 100 << 20 });
        assert!(a.due().is_none(), "нечего сбрасывать");
        a.cfg.auto_time = true;
        a.cfg.auto_time_val = 1;
        assert!(a.due().is_none());
        a.last_clean = Instant::now().checked_sub(Duration::from_secs(61)).unwrap();
        assert!(a.due() == Some(Source::AutoTimer));
        a.cleaning = true;
        assert!(a.due().is_none());
    }

    #[test]
    fn update_waits_for_the_right_moment() {
        let mut a = app();
        assert!(a.update_due(true).is_none());
        a.update = Status::Ready(Default::default());
        assert!(a.update_due(true).is_some());
        assert!(a.update_due(false).is_none(), "открытое окно само не перезапускается");
        a.in_game = true;
        assert!(a.update_due(true).is_none(), "во время игры ждём");
        a.in_game = false;
        a.cfg.auto_update = false;
        assert!(a.update_due(true).is_none());
        a.restart = true;
        assert!(a.update_due(false).is_some(), "кнопка работает и без автообновления");
        a.cleaning = true;
        assert!(a.update_due(false).is_none(), "очистку не прерываем");
    }

    #[test]
    fn backoff_works_for_any_cooldown() {
        assert_eq!([0, 60, 400].map(|b| next_backoff(b, 30)), [60, 120, 600]);
        // Раньше пауза длиннее 300 с здесь аварийно завершала программу.
        assert_eq!([0, 600].map(|b| next_backoff(b, 301)), [600, 600]);
        assert_eq!(next_backoff(0, 3600), 3600);
    }

    #[test]
    fn hotkey_names() {
        assert_eq!(hotkey_text((2 << 16) | 0x70), "Ctrl + F1");
        assert_eq!(hotkey_text((6 << 16) | 0x4D), "Ctrl + Shift + M");
    }
}
