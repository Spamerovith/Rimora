//! Настройки: простой файл `ключ=значение` в %APPDATA%\Rimora.

use std::path::PathBuf;

pub trait Val: Sized {
    fn put(&self) -> String;
    fn get(s: &str) -> Option<Self>;
}
macro_rules! num {
    ($($t:ty),*) => {$(impl Val for $t {
        fn put(&self) -> String { self.to_string() }
        fn get(s: &str) -> Option<Self> { s.parse().ok() }
    })*};
}
num!(u32, u64, bool);
impl Val for String {
    fn put(&self) -> String {
        self.clone()
    }
    fn get(s: &str) -> Option<Self> {
        Some(s.to_string())
    }
}

macro_rules! config {
    ($($name:ident : $t:ty = $def:expr;)*) => {
        #[derive(Clone, PartialEq)]
        pub struct Config { $(pub $name: $t),* }
        impl Default for Config { fn default() -> Self { Config { $($name: $def),* } } }
        impl Config {
            pub fn parse(text: &str) -> Self {
                let mut c = Config::default();
                for line in text.lines() {
                    let Some((k, v)) = line.split_once('=') else { continue };
                    match k.trim() {
                        $(stringify!($name) => if let Some(x) = <$t>::get(v.trim()) { c.$name = x },)*
                        _ => {}
                    }
                }
                c.clamp();
                c
            }
            pub fn text(&self) -> String {
                let mut s = String::new();
                $(s += concat!(stringify!($name), "="); s += &self.$name.put(); s += "\r\n";)*
                s
            }
        }
    };
}

// Области очистки
pub const WORKING_SETS: u32 = 1 << 0;
pub const FILE_CACHE: u32 = 1 << 1;
pub const VOLUME_CACHE: u32 = 1 << 2;
pub const MODIFIED: u32 = 1 << 3;
pub const STANDBY: u32 = 1 << 4;
pub const STANDBY_LOW: u32 = 1 << 5;
pub const REGISTRY: u32 = 1 << 6;
pub const COMBINE: u32 = 1 << 7;
pub const ALL_REGIONS: u32 = 0xFF;

config! {
    // Автоочистка
    auto_pct: bool = true;
    auto_pct_val: u32 = 85;
    auto_time: bool = false;
    auto_time_val: u32 = 30;
    auto_free: bool = false;
    auto_free_val: u32 = 1024;
    cooldown: u32 = 30;
    auto_full: bool = false;
    // Защита
    protect: bool = true;
    gentle: bool = true;
    exclude: String = String::new();
    // Что очищать
    regions: u32 = ALL_REGIONS;
    deep: bool = true;
    // Приложение
    autostart: bool = false;
    start_tray: bool = false;
    close_tray: bool = true;
    topmost: bool = false;
    confirm: bool = false;
    notify: bool = true;
    sound: bool = false;
    log: bool = false;
    anim: bool = true;
    auto_update: bool = true;
    hotkey_on: bool = false;
    hotkey: u32 = (2 << 16) | 0x70; // Ctrl + F1
    // Трей
    warn: u32 = 70;
    danger: u32 = 90;
    dbl_click: u32 = 0;
    mid_click: u32 = 1;
    // Статистика
    total_freed: u64 = 0;
    clean_count: u32 = 0;
    last_time: u64 = 0;
    last_freed: u64 = 0;
}

pub fn dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Rimora")
}

impl Config {
    fn clamp(&mut self) {
        self.auto_pct_val = self.auto_pct_val.clamp(10, 99);
        self.auto_time_val = self.auto_time_val.clamp(1, 1440);
        self.auto_free_val = self.auto_free_val.clamp(128, 65536);
        self.cooldown = self.cooldown.clamp(10, 3600);
        self.warn = self.warn.clamp(1, 98);
        self.danger = self.danger.clamp(self.warn + 1, 99);
        self.regions &= ALL_REGIONS;
        self.dbl_click %= 3;
        self.mid_click %= 3;
    }

    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string(dir().join("settings.ini")).unwrap_or_default())
    }

    /// Запись через временный файл: сбой питания не обнулит настройки.
    pub fn save(&self) {
        let d = dir();
        let _ = std::fs::create_dir_all(&d);
        let tmp = d.join("settings.tmp");
        if std::fs::write(&tmp, self.text()).is_ok() {
            let _ = std::fs::rename(&tmp, d.join("settings.ini"));
        }
    }

    pub fn excluded(&self) -> Vec<String> {
        self.exclude.split('|').filter(|s| !s.is_empty()).map(|s| s.to_lowercase()).collect()
    }

    pub fn toggle_excluded(&mut self, exe: &str) {
        let exe = exe.to_lowercase();
        let mut v = self.excluded();
        match v.iter().position(|x| *x == exe) {
            Some(i) => {
                v.remove(i);
            }
            None => v.push(exe),
        }
        self.exclude = v.join("|");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mut c = Config::default();
        c.auto_pct_val = 77;
        c.toggle_excluded("Game.EXE");
        c.total_freed = 1 << 40;
        assert!(Config::parse(&c.text()) == c);
        assert_eq!(c.excluded(), ["game.exe"]);
        c.toggle_excluded("game.exe");
        assert!(c.excluded().is_empty());
    }

    #[test]
    fn broken_values_are_fixed() {
        let c = Config::parse("auto_pct_val=500\nauto_time_val=0\nwarn=99\ndanger=1\nregions=abc\n???");
        assert_eq!((c.auto_pct_val, c.auto_time_val), (99, 1));
        assert!(c.danger > c.warn);
        assert_eq!(c.regions, ALL_REGIONS);
    }
}
