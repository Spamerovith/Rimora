//! Очистка памяти. Ни один процесс не завершается: меняется только то,
//! какие страницы лежат в физической памяти.
//!
//! Порядок отличается от Mem Reduct: сначала всё, что *создаёт* изменённые и
//! кэшированные страницы (реестр, объединение, рабочие наборы, файловый кэш),
//! затем запись изменённых на диск и только потом сброс кэша. Поэтому
//! освобождённое на первых шагах не застревает в кэше. В глубоком режиме
//! проход повторяется, пока даёт заметный выигрыш.

use crate::config::*;
use crate::sys::{self, nt_set, Mem};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

const EMPTY_WORKING_SETS: u32 = 2;
const FLUSH_MODIFIED: u32 = 3;
const PURGE_STANDBY: u32 = 4;
const PURGE_STANDBY_LOW: u32 = 5;

/// Ход очистки 0..1000 для кнопки.
pub static PROGRESS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    Manual,
    Hotkey,
    Tray,
    CommandLine,
    AutoPercent,
    AutoTimer,
    AutoFree,
}

impl Source {
    pub fn auto(self) -> bool {
        matches!(self, Source::AutoPercent | Source::AutoTimer | Source::AutoFree)
    }
    fn label(self) -> &'static str {
        match self {
            Source::Manual => "кнопка",
            Source::Hotkey => "горячая клавиша",
            Source::Tray => "трей",
            Source::CommandLine => "командная строка",
            Source::AutoPercent => "по заполнению",
            Source::AutoTimer => "по таймеру",
            Source::AutoFree => "мало свободной памяти",
        }
    }
}

pub struct Job {
    pub source: Source,
    pub regions: u32,
    pub deep: bool,
    pub protect: bool,
    pub exclude: Vec<String>,
    pub elevated: bool,
    /// Процесс окна, с которым работает пользователь (для автоочистки).
    pub active_pid: u32,
}

#[derive(Clone, Default)]
pub struct Report {
    pub source: Option<Source>,
    /// Насколько уменьшилась занятая память.
    pub freed: u64,
    /// Сколько кэша сверх этого стало свободными страницами.
    pub cache: u64,
    pub ms: u64,
    pub passes: u32,
    pub spared: usize,
    pub steps: Vec<(&'static str, u64, i32)>,
}

impl Job {
    /// Автоочистка не трогает то, что может вызвать подтормаживание.
    pub fn for_auto(mut self, cfg: &Config, in_game: bool) -> Self {
        if self.source.auto() {
            if !cfg.auto_full {
                self.regions &= !(STANDBY | MODIFIED);
                self.deep = false;
            }
            if self.source == Source::AutoFree {
                // Режим для игр: нужен именно сброс кэша, рабочие наборы ни при чём.
                self.regions = STANDBY;
                self.deep = false;
            } else if in_game && cfg.gentle {
                self.regions &= WORKING_SETS | STANDBY_LOW;
                self.deep = false;
            }
        }
        self
    }
}

pub fn run(job: &Job) -> Report {
    PROGRESS.store(20, Relaxed);
    let started = Instant::now();
    let before = Mem::read();
    let mut rep = Report { source: Some(job.source), ..Default::default() };
    let spare = protected(job);
    rep.spared = spare.len();
    let r = job.regions;

    if !job.elevated {
        // Без прав администратора доступны только собственные процессы пользователя.
        let t = Instant::now();
        trim(&spare, 20, 960);
        rep.steps.push(("рабочие наборы (частично)", t.elapsed().as_millis() as u64, 0));
        rep.passes = 1;
    } else {
        if r & REGISTRY != 0 {
            step(&mut rep, "кэш реестра", 60, || nt_set::<u32>(sys::REGISTRY_RECONCILE, None));
        }
        let max = if job.deep { 3 } else { 1 };
        let mut last = Mem::read();
        for pass in 0..max {
            let base = 100 + pass * 250;
            if r & WORKING_SETS != 0 {
                step(&mut rep, "рабочие наборы", base, || {
                    if spare.is_empty() {
                        command(EMPTY_WORKING_SETS)
                    } else {
                        trim(&spare, base, 60);
                        Ok(())
                    }
                });
            }
            if pass == 0 {
                if r & COMBINE != 0 {
                    // Windows находит одинаковые страницы и хранит их в одном экземпляре.
                    step(&mut rep, "объединение страниц", base + 60, || {
                        nt_set(sys::COMBINE_PAGES, Some(&mut [0usize; 3]))
                    });
                }
                if r & VOLUME_CACHE != 0 {
                    step(&mut rep, "кэш изменённых файлов", base + 100, flush_volumes);
                }
            }
            if r & FILE_CACHE != 0 {
                step(&mut rep, "системный файловый кэш", base + 130, empty_file_cache);
            }
            if r & MODIFIED != 0 {
                step(&mut rep, "изменённые страницы", base + 160, || command(FLUSH_MODIFIED));
            }
            if r & STANDBY != 0 {
                step(&mut rep, "кэш (standby)", base + 210, || command(PURGE_STANDBY));
            } else if r & STANDBY_LOW != 0 {
                step(&mut rep, "кэш низкого приоритета", base + 210, || command(PURGE_STANDBY_LOW));
            }
            rep.passes = pass + 1;
            let now = Mem::read();
            if free_pages(&now).saturating_sub(free_pages(&last)) < 96 << 20 {
                break;
            }
            last = now;
        }
    }

    let after = Mem::read();
    rep.freed = after.avail.saturating_sub(before.avail);
    rep.cache = free_pages(&after).saturating_sub(free_pages(&before)).saturating_sub(rep.freed);
    if before.lists.is_none() || after.lists.is_none() {
        rep.cache = 0;
    }
    rep.ms = started.elapsed().as_millis() as u64;
    PROGRESS.store(1000, Relaxed);
    rep
}

fn free_pages(m: &Mem) -> u64 {
    m.lists.map_or(m.avail, |l| l.free)
}

fn step(rep: &mut Report, name: &'static str, progress: u32, f: impl FnOnce() -> Result<(), i32>) {
    PROGRESS.store(progress, Relaxed);
    let t = Instant::now();
    let code = f().err().unwrap_or(0);
    rep.steps.push((name, t.elapsed().as_millis() as u64, code));
}

fn command(c: u32) -> Result<(), i32> {
    nt_set(sys::MEMORY_LIST, Some(&mut { c }))
}

/// SYSTEM_FILECACHE_INFORMATION: минимум и максимум MAXSIZE_T означают «сбросить».
fn empty_file_cache() -> Result<(), i32> {
    let mut info = [0usize; 8];
    info[3] = usize::MAX;
    info[4] = usize::MAX;
    nt_set(sys::FILE_CACHE_EX, Some(&mut info))
}

/// Записывает отложенные данные файлов на все локальные диски, параллельно.
fn flush_volumes() -> Result<(), i32> {
    let mask = unsafe { GetLogicalDrives() };
    std::thread::scope(|s| {
        for i in (0..26u32).filter(|i| mask & (1 << i) != 0) {
            let flush = move || unsafe {
                let letter = (b'A' + i as u8) as char;
                let root = sys::wide(&format!("{letter}:\\"));
                if GetDriveTypeW(PCWSTR(root.as_ptr())) != 3 {
                    return; // только DRIVE_FIXED
                }
                let vol = sys::wide(&format!("\\\\.\\{letter}:"));
                if let Ok(h) = CreateFileW(
                    PCWSTR(vol.as_ptr()),
                    GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAGS_AND_ATTRIBUTES(0),
                    None,
                ) {
                    let _ = FlushFileBuffers(h);
                    let _ = CloseHandle(h);
                }
            };
            // Памяти на поток может не хватить: тогда работаем в текущем.
            if std::thread::Builder::new().spawn_scoped(s, flush).is_err() {
                flush();
            }
        }
    });
    Ok(())
}

pub fn trim_pid(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let ok = EmptyWorkingSet(h).is_ok();
        let _ = CloseHandle(h);
        ok
    }
}

/// Выборочная очистка рабочих наборов в несколько потоков.
fn trim(spare: &HashSet<u32>, base: u32, span: u32) {
    let pids: Vec<u32> = sys::processes()
        .into_iter()
        .filter(|p| p.pid > 4 && !spare.contains(&p.pid))
        .map(|p| p.pid)
        .collect();
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
    let work = || loop {
        let i = next.fetch_add(1, Relaxed);
        let Some(pid) = pids.get(i) else { break };
        trim_pid(*pid);
        PROGRESS.fetch_max(base + (span as usize * i / pids.len()) as u32, Relaxed);
    };
    // Текущий поток тоже работает, поэтому очистка идёт, даже если новые создать не удалось.
    std::thread::scope(|s| {
        for _ in 1..workers {
            if std::thread::Builder::new().spawn_scoped(s, work).is_err() {
                break;
            }
        }
        work();
    });
}

/// Сжимает рабочие наборы всех процессов одной программы. Возвращает освобождённое.
pub fn trim_app(exe: &str) -> u64 {
    let sum = |ps: &[sys::Proc]| -> u64 {
        ps.iter().filter(|p| p.exe.eq_ignore_ascii_case(exe)).map(|p| p.private_ws).sum()
    };
    let before = sys::processes();
    for p in before.iter().filter(|p| p.exe.eq_ignore_ascii_case(exe)) {
        trim_pid(p.pid);
    }
    sum(&before).saturating_sub(sum(&sys::processes()))
}

const GAME_DIRS: [&str; 7] = [
    "\\steamapps\\common\\",
    "\\xboxgames\\",
    "\\riot games\\",
    "\\gog games\\",
    "\\gog galaxy\\games\\",
    "\\ea games\\",
    "\\ubisoft game launcher\\games\\",
];

fn is_game_path(path: &str) -> bool {
    let p = path.to_lowercase();
    GAME_DIRS.iter().any(|d| p.contains(d))
        || (p.contains("\\epic games\\") && !p.contains("\\epic games\\launcher\\"))
}

/// Процессы, чьи рабочие наборы нельзя трогать: исключения, игры, активное окно.
fn protected(job: &Job) -> HashSet<u32> {
    let mut set = HashSet::new();
    if job.protect {
        set.extend(fullscreen_pids());
        if job.source.auto() && job.active_pid != 0 {
            set.insert(job.active_pid);
        }
    }
    let procs = sys::processes();
    // У многопроцессных программ защищаем всю группу, а не один процесс окна.
    let names: HashSet<String> =
        procs.iter().filter(|p| set.contains(&p.pid)).map(|p| p.exe.to_lowercase()).collect();
    for p in procs.iter().filter(|p| p.pid > 4) {
        let exe = p.exe.to_lowercase();
        if names.contains(&exe)
            || job.exclude.contains(&exe)
            || (job.protect && sys::process_path(p.pid).is_some_and(|x| is_game_path(&x)))
        {
            set.insert(p.pid);
        }
    }
    set
}

/// Окно закрывает весь монитор и это не рабочий стол и не обычное развёрнутое окно.
fn is_fullscreen(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
            return false;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        if cloaked != 0 {
            return false;
        }
        // Прозрачные накладки (оверлеи) полноэкранными играми не считаем.
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & (WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0 {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut cls) as usize;
        let cls = String::from_utf16_lossy(&cls[..n]);
        if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Windows.UI.Core.CoreWindow") {
            return false;
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if mon.is_invalid() || !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        rc.left <= m.left && rc.top <= m.top && rc.right >= m.right && rc.bottom >= m.bottom
    }
}

fn fullscreen_pids() -> Vec<u32> {
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let out = &mut *(lp.0 as *mut Vec<u32>);
        if is_fullscreen(hwnd) {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            out.push(pid);
        }
        true.into()
    }
    let mut out: Vec<u32> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// PID активного окна и открыто ли оно на весь экран.
pub fn foreground() -> (u32, bool) {
    unsafe {
        let h = GetForegroundWindow();
        if h.is_invalid() {
            return (0, false);
        }
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        (pid, pid != std::process::id() && is_fullscreen(h))
    }
}

impl Report {
    pub fn log(&self, time: &str) {
        use std::io::Write;
        let path = crate::config::dir().join("rimora.log");
        // Журнал не растёт бесконечно.
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
            let _ = std::fs::remove_file(&path);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{time}  {}", self.text());
        }
    }

    pub fn text(&self) -> String {
        let steps: Vec<String> = self
            .steps
            .iter()
            .map(|(n, ms, code)| {
                if *code == 0 { format!("{n} {ms} мс") } else { format!("{n}: ошибка 0x{:08X}", *code as u32) }
            })
            .collect();
        format!(
            "[{}] освобождено {}, кэша {}, {} мс, проходов {}, защищено процессов {} ({})",
            self.source.map_or("", |s| s.label()),
            sys::size(self.freed),
            sys::size(self.cache),
            self.ms,
            self.passes,
            self.spared,
            steps.join("; ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(source: Source) -> Job {
        Job { source, regions: ALL_REGIONS, deep: true, protect: true, exclude: vec![], elevated: false, active_pid: 0 }
    }

    #[test]
    fn auto_is_gentle() {
        let mut cfg = Config::default();
        let j = job(Source::AutoPercent).for_auto(&cfg, false);
        assert_eq!(j.regions & (STANDBY | MODIFIED), 0);
        let j = job(Source::AutoPercent).for_auto(&cfg, true);
        assert_eq!(j.regions, WORKING_SETS | STANDBY_LOW);
        assert_eq!(job(Source::Manual).for_auto(&cfg, true).regions, ALL_REGIONS);
        assert_eq!(job(Source::AutoFree).for_auto(&cfg, true).regions, STANDBY);
        cfg.auto_full = true;
        assert_eq!(job(Source::AutoTimer).for_auto(&cfg, false).regions, ALL_REGIONS);
    }

    #[test]
    fn game_paths() {
        assert!(is_game_path("D:\\SteamLibrary\\steamapps\\common\\Game\\game.exe"));
        assert!(is_game_path("C:\\Program Files\\Epic Games\\Fortnite\\f.exe"));
        assert!(!is_game_path("C:\\Program Files (x86)\\Epic Games\\Launcher\\x.exe"));
        assert!(!is_game_path("C:\\Windows\\explorer.exe"));
    }

    #[test]
    fn exclusions_are_spared() {
        let me = sys::processes().into_iter().find(|p| p.pid == std::process::id()).unwrap();
        let mut j = job(Source::Manual);
        j.exclude = vec![me.exe.to_lowercase()];
        assert!(protected(&j).contains(&me.pid));
    }

    #[test]
    fn trims_only_own_child_and_keeps_it_alive() {
        use std::os::windows::process::CommandExt;
        let mut child = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "$a=New-Object byte[] 200MB; [Array]::Clear($a,0,$a.Length); 1; Start-Sleep 20"])
            .creation_flags(0x08000000)
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(4));
        let ws = |pid| sys::processes().into_iter().find(|p| p.pid == pid).map_or(0, |p| p.private_ws);
        let before = ws(child.id());
        assert!(trim_pid(child.id()));
        let after = ws(child.id());
        println!("рабочий набор: {} -> {}", sys::size(before), sys::size(after));
        assert!(child.try_wait().unwrap().is_none(), "процесс должен остаться жив");
        assert!(after < before / 2);
        let _ = child.kill();
    }
}
