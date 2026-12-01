#![windows_subsystem = "windows"]

mod app;
mod bubble;
mod clean;
mod config;
mod gfx;
mod startup;
mod sys;
mod theme;
mod tray;
mod ui;
mod update;

use app::*;
use clean::Source;
use config::Config;
use std::cell::Cell;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: PCWSTR = w!("RimoraMainWindow");
const TIMER_TICK: usize = 1;
const TIMER_DRAG: usize = 2;
const TIMER_TRIM: usize = 3;

thread_local! {
    static APP: Cell<*mut App> = const { Cell::new(std::ptr::null_mut()) };
    static TASKBAR: Cell<u32> = const { Cell::new(0) };
}

/// Доступ к состоянию. Всё работает в одном потоке; ссылку не держим
/// во время вызовов, которые сами обрабатывают сообщения (меню, диалоги).
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let p = APP.get();
    (!p.is_null()).then(|| f(unsafe { &mut *p }))
}

pub fn register_hotkey(a: &mut App) {
    unsafe {
        let _ = UnregisterHotKey(Some(a.hwnd), 1);
        a.hotkey_busy = false;
        if a.cfg.hotkey_on {
            let mods = HOT_KEY_MODIFIERS(a.cfg.hotkey >> 16) | MOD_NOREPEAT;
            a.hotkey_busy = RegisterHotKey(Some(a.hwnd), 1, mods, a.cfg.hotkey & 0xFFFF).is_err();
        }
    }
}

pub fn apply_topmost(a: &App) {
    let after = if a.cfg.topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
    unsafe {
        let _ = SetWindowPos(a.hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Размер окна в пикселях: DPI монитора, но не больше рабочей области.
fn window_px(hwnd: HWND, dpi: u32) -> (u32, RECT) {
    unsafe {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
        let wa = mi.rcWork;
        let room = (wa.right - wa.left).min(wa.bottom - wa.top).max(320) as f32;
        ((theme::W * dpi as f32 / 96.0).min(room).round() as u32, wa)
    }
}

fn show_window(hwnd: HWND) {
    unsafe {
        let was_hidden = !IsWindowVisible(hwnd).as_bool();
        if was_hidden {
            let _ = KillTimer(Some(hwnd), TIMER_TRIM);
            // Первый кадр готов до появления окна, поэтому пустого мигания нет.
            with(|a| {
                a.set_active(true);
                ensure_gfx(a);
                let _ = a.frame(0);
            });
        }
        let _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(hwnd);
    }
}

fn hide_window(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        with(|a| {
            a.set_active(false);
            a.release_visuals();
        });
        // Когда видеодрайвер всё отпустит, сжимаем и собственную память.
        SetTimer(Some(hwnd), TIMER_TRIM, 2000, None);
    }
}

/// Выход по желанию пользователя: готовое обновление ставится без перезапуска.
fn quit(hwnd: HWND) {
    with(|a| {
        if let (update::Status::Ready(r), true) = (&a.update, a.cfg.auto_update) {
            let _ = update::install(r, None);
        }
    });
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

/// Заменяет программу и перезапускает её. Вызывается только из основного цикла,
/// чтобы не оборвать открытое меню или диалог.
fn try_update(hwnd: HWND) {
    let hidden = unsafe { !IsWindowVisible(hwnd).as_bool() };
    let Some(ready) = with(|a| a.update_due(hidden)).flatten() else { return };
    with(|a| a.cfg.save());
    let args: &[&str] = if hidden { &["--replace", "--updated", "--tray"] } else { &["--replace", "--updated"] };
    match update::install(&ready, Some(args)) {
        Ok(()) => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        Err(e) => {
            with(|a| a.update_failed(e));
        }
    }
}

fn ensure_gfx(a: &mut App) -> bool {
    if a.gfx.is_some() {
        return true;
    }
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(a.hwnd, &mut rc);
    }
    a.gfx = gfx::Gfx::new(a.hwnd, (rc.right - rc.left).max(64) as u32).ok();
    a.gfx.is_some()
}

fn clean_now(hwnd: HWND, src: Source) {
    let ask = with(|a| a.cfg.confirm && !a.cleaning && src != Source::CommandLine).unwrap_or(false);
    if ask {
        let r = unsafe {
            MessageBoxW(Some(hwnd), w!("Очистить память сейчас?"), w!("Rimora"), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND)
        };
        if r != IDYES {
            return;
        }
    }
    with(|a| a.clean(src));
}

fn tray_action(hwnd: HWND, n: u32) {
    match n {
        0 => show_window(hwnd),
        1 => clean_now(hwnd, Source::Tray),
        _ => startup::task_manager(),
    }
}

fn run_actions(hwnd: HWND) {
    let list = with(|a| std::mem::take(&mut a.actions)).unwrap_or_default();
    for act in list {
        match act {
            Action::Close => unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            Action::Minimize => unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            },
            Action::Clean(s) => clean_now(hwnd, s),
            Action::TrimApp(exe) => {
                let h = hwnd.0 as usize;
                std::thread::spawn(move || {
                    let freed = clean::trim_app(&exe);
                    unsafe {
                        let _ = PostMessageW(Some(HWND(h as *mut _)), WM_TRIMMED, WPARAM(freed as usize), LPARAM(0));
                    }
                });
            }
            Action::Elevate => {
                if startup::run_elevated("--replace", false) {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
            Action::Autostart(on) => {
                let elevated = with(|a| a.elevated).unwrap_or(false);
                let ok = if elevated {
                    startup::set_autostart(on).is_ok()
                } else {
                    startup::run_elevated(if on { "--autostart=on" } else { "--autostart=off" }, true)
                };
                with(|a| {
                    if ok {
                        a.cfg.autostart = on;
                        a.cfg.save();
                    }
                });
            }
            Action::PickExe => {
                if let Some(exe) = startup::pick_exe(hwnd) {
                    with(|a| {
                        if !a.cfg.excluded().contains(&exe.to_lowercase()) {
                            a.cfg.toggle_excluded(&exe);
                            a.cfg.save();
                        }
                    });
                }
            }
            Action::OpenLog => {
                let p = log_path();
                startup::open_path(if p.exists() { &p } else { p.parent().unwrap() });
            }
        }
    }
}

fn key_down(a: &mut App, vk: u32) {
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    if a.capture {
        // Ждём сочетание для горячей клавиши.
        if [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].iter().any(|k| k.0 as u32 == vk) {
            return;
        }
        if vk == VK_ESCAPE.0 as u32 {
            a.capture = false;
            return;
        }
        let mut m = 0;
        for (k, bit) in [(VK_CONTROL, 2), (VK_MENU, 1), (VK_SHIFT, 4), (VK_LWIN, 8)] {
            if down(k) {
                m |= bit;
            }
        }
        let function = (0x70..=0x87).contains(&vk);
        if m & 11 != 0 || function {
            a.capture = false;
            let mut c = a.cfg.clone();
            c.hotkey = (m << 16) | vk;
            c.hotkey_on = true;
            a.apply(c);
        }
        return;
    }
    match VIRTUAL_KEY(vk as u16) {
        VK_TAB => a.ui.tab = if down(VK_SHIFT) { -1 } else { 1 },
        VK_RETURN | VK_SPACE => a.ui.enter = true,
        VK_BACK => a.ui.backspace = true,
        VK_ESCAPE => a.back(),
        VK_UP | VK_PRIOR => a.ui.wheel += if vk == VK_UP.0 as u32 { 0.6 } else { 5.0 },
        VK_DOWN | VK_NEXT => a.ui.wheel -= if vk == VK_DOWN.0 as u32 { 0.6 } else { 5.0 },
        _ => {}
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pos = |lp: LPARAM| {
        let k = with(|a| a.gfx.as_ref().map_or(1.0, |g| g.scale)).unwrap_or(1.0);
        ((lp.0 & 0xFFFF) as i16 as f32 / k, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / k)
    };
    unsafe {
        match msg {
            WM_NCHITTEST => {
                let mut p = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
                let _ = ScreenToClient(hwnd, &mut p);
                let k = with(|a| a.gfx.as_ref().map_or(1.0, |g| g.scale)).unwrap_or(1.0);
                let (x, y) = (p.x as f32 / k, p.y as f32 / k);
                // Окно перетаскивается за шапку и за рамку.
                let edge = x < 18.0 || y < 18.0 || x > theme::W - 18.0 || y > theme::H - 18.0;
                let busy = with(|a| a.ui.down || a.ui.zones.iter().any(|z| z.has(x, y))).unwrap_or(false);
                if (y < 78.0 || edge) && !busy {
                    with(|a| (a.ui.mx, a.ui.my) = (x, y));
                    return LRESULT(HTCAPTION as isize);
                }
                return LRESULT(HTCLIENT as isize);
            }
            WM_NCLBUTTONDBLCLK | WM_NCRBUTTONUP => return LRESULT(0),
            WM_MOUSEMOVE => {
                let (x, y) = pos(lp);
                with(|a| (a.ui.mx, a.ui.my) = (x, y));
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
                return LRESULT(0);
            }
            WM_MOUSELEAVE | WM_NCMOUSELEAVE => {
                with(|a| (a.ui.mx, a.ui.my) = (-1000.0, -1000.0));
                return LRESULT(0);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(hwnd);
                let (x, y) = pos(lp);
                with(|a| {
                    (a.ui.mx, a.ui.my) = (x, y);
                    a.ui.down = true;
                    a.ui.pressed = true;
                });
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let (x, y) = pos(lp);
                with(|a| {
                    (a.ui.mx, a.ui.my) = (x, y);
                    a.ui.released = a.ui.down;
                    a.ui.down = false;
                });
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            WM_CAPTURECHANGED => {
                with(|a| a.ui.down = false);
            }
            WM_MOUSEWHEEL => {
                with(|a| a.ui.wheel += ((wp.0 >> 16) as i16) as f32 / 120.0);
                return LRESULT(0);
            }
            WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                let hand = with(|a| a.ui.hand).unwrap_or(false);
                SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
                return LRESULT(1);
            }
            WM_KEYDOWN => {
                with(|a| key_down(a, wp.0 as u32));
                return LRESULT(0);
            }
            WM_SYSKEYDOWN if with(|a| a.capture).unwrap_or(false) => {
                with(|a| key_down(a, wp.0 as u32));
                return LRESULT(0);
            }
            WM_CHAR => {
                if let Some(c) = char::from_u32(wp.0 as u32) {
                    with(|a| a.ui.chars.push(c));
                }
                return LRESULT(0);
            }
            WM_ACTIVATE => {
                with(|a| a.focused = wp.0 & 0xFFFF != 0);
            }
            WM_SIZE => {
                let min = wp.0 as u32 == SIZE_MINIMIZED;
                let visible = IsWindowVisible(hwnd).as_bool();
                with(|a| {
                    a.set_active(visible && !min);
                    if min {
                        a.release_visuals();
                    }
                });
                if min {
                    SetTimer(Some(hwnd), TIMER_TRIM, 2000, None);
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_TRIM);
                }
            }
            WM_DPICHANGED => {
                let rc = *(lp.0 as *const RECT);
                let (px, _) = window_px(hwnd, (wp.0 & 0xFFFF) as u32);
                with(|a| a.gfx = None);
                let _ = SetWindowPos(hwnd, None, rc.left, rc.top, px as i32, px as i32, SWP_NOZORDER | SWP_NOACTIVATE);
                return LRESULT(0);
            }
            // Во время перетаскивания Windows держит свой цикл сообщений: рисуем по таймеру.
            WM_ENTERSIZEMOVE => {
                SetTimer(Some(hwnd), TIMER_DRAG, 10, None);
            }
            WM_EXITSIZEMOVE => {
                let _ = KillTimer(Some(hwnd), TIMER_DRAG);
            }
            WM_TIMER => {
                match wp.0 {
                    TIMER_TICK => {
                        with(|a| a.tick());
                    }
                    TIMER_DRAG => {
                        with(|a| {
                            if ensure_gfx(a) {
                                let _ = a.frame(1);
                            }
                        });
                    }
                    TIMER_TRIM => {
                        let _ = KillTimer(Some(hwnd), TIMER_TRIM);
                        let _ = EmptyWorkingSet(GetCurrentProcess());
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_HOTKEY => {
                clean_now(hwnd, Source::Hotkey);
                return LRESULT(0);
            }
            WM_CLEANED => {
                let rep = Box::from_raw(lp.0 as *mut clean::Report);
                with(|a| a.cleaned(*rep));
                return LRESULT(0);
            }
            WM_TRIMMED => {
                with(|a| {
                    let name = format!("Освобождено {}", sys::size(wp.0 as u64));
                    a.selected = None;
                    a.say(name, "Программа продолжает работать".into());
                });
                return LRESULT(0);
            }
            WM_AUTOSTART => {
                with(|a| {
                    if a.cfg.autostart != (wp.0 != 0) {
                        a.cfg.autostart = wp.0 != 0;
                        a.cfg.save();
                    }
                });
                return LRESULT(0);
            }
            WM_UPDATE => {
                let res = Box::from_raw(lp.0 as *mut update::Outcome);
                with(|a| a.update_checked(*res));
                return LRESULT(0);
            }
            WM_SHOW_ME => {
                show_window(hwnd);
                return LRESULT(0);
            }
            tray::WM_TRAY => {
                match lp.0 as u32 {
                    WM_LBUTTONDBLCLK => {
                        let n = with(|a| a.cfg.dbl_click).unwrap_or(0);
                        tray_action(hwnd, n);
                    }
                    WM_MBUTTONUP => {
                        let n = with(|a| a.cfg.mid_click).unwrap_or(1);
                        tray_action(hwnd, n);
                    }
                    WM_RBUTTONUP => {
                        let Some(cfg) = with(|a| a.cfg.clone()) else { return LRESULT(0) };
                        match tray::menu(hwnd, &cfg) {
                            tray::CMD_OPEN => show_window(hwnd),
                            tray::CMD_CLEAN => clean_now(hwnd, Source::Tray),
                            tray::CMD_PCT => {
                                with(|a| a.apply(Config { auto_pct: !a.cfg.auto_pct, ..a.cfg.clone() }));
                            }
                            tray::CMD_TIME => {
                                with(|a| a.apply(Config { auto_time: !a.cfg.auto_time, ..a.cfg.clone() }));
                            }
                            tray::CMD_SETTINGS => {
                                with(|a| a.show_settings(true));
                                show_window(hwnd);
                            }
                            tray::CMD_EXIT => {
                                quit(hwnd);
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                if with(|a| a.cfg.close_tray).unwrap_or(false) {
                    hide_window(hwnd);
                } else {
                    quit(hwnd);
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                with(|a| {
                    a.tray.remove(hwnd);
                    a.gfx = None;
                    a.cfg.save();
                });
                PostQuitMessage(0);
                return LRESULT(0);
            }
            m if m != 0 && m == TASKBAR.get() => {
                with(|a| {
                    a.tray.readd();
                    a.tray.update(hwnd, &a.cfg, &a.mem);
                });
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn refresh_rate(hwnd: HWND) -> u32 {
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(mon, &mut mi.monitorInfo);
        let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        let name = PCWSTR(mi.szDevice.as_ptr());
        if EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut dm).as_bool() {
            dm.dmDisplayFrequency.clamp(30, 500)
        } else {
            60
        }
    }
}

fn message_loop(hwnd: HWND) {
    let mut msg = MSG::default();
    let mut next = Instant::now();
    let (mut hz, mut hz_at) = (refresh_rate(hwnd), Instant::now());
    unsafe {
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            try_update(hwnd);
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                // Окно спрятано: ни кадров, ни опроса процессов.
                let _ = WaitMessage();
                continue;
            }
            let wait = next.saturating_duration_since(Instant::now()).as_millis() as u32;
            if wait > 0 {
                MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                if Instant::now() < next {
                    continue;
                }
            }
            if hz_at.elapsed() > Duration::from_secs(3) {
                (hz, hz_at) = (refresh_rate(hwnd), Instant::now());
            }
            let start = Instant::now();
            let (focused, game, still) = with(|a| (a.focused, a.in_game, a.still())).unwrap_or((true, false, false));
            // 60 к/с в фокусе, 30 без фокуса, 10 рядом с игрой.
            let vs = ((hz as f32 / 60.0).round() as u32).clamp(1, 4);
            let (interval, gap) = match (game, focused, still) {
                (true, ..) => (1, 100),
                (_, false, _) => (1, 33),
                (_, _, true) => (1, 33),
                _ => (vs, 4),
            };
            let ok = with(|a| ensure_gfx(a) && a.frame(interval).is_ok()).unwrap_or(false);
            // Видеодрайвер перезапускается: подождём и создадим устройство заново.
            next = start + Duration::from_millis(if ok { gap } else { 500 });
            run_actions(hwnd);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |s: &str| args.iter().any(|a| a == s);
    let elevated = sys::is_elevated();

    if let Some(v) = args.iter().find_map(|a| a.strip_prefix("--autostart=")) {
        let ok = startup::set_autostart(v == "on").is_ok();
        std::process::exit(!ok as i32);
    }
    // Пробный запуск перед обновлением: подтверждаем свою версию и выходим.
    if let Some(v) = args.iter().find_map(|a| a.strip_prefix("--check=")) {
        std::process::exit((v != update::VERSION) as i32);
    }
    let mut cfg = Config::load();
    if has("--clean") {
        if !elevated && !has("--no-elevate") && startup::run_elevated("--clean", false) {
            return;
        }
        sys::enable_privileges();
        let job = clean::Job {
            source: Source::CommandLine,
            regions: cfg.regions,
            deep: cfg.deep,
            protect: cfg.protect,
            exclude: cfg.excluded(),
            elevated,
            active_pid: 0,
        };
        let rep = clean::run(&job);
        record(&mut cfg, &rep);
        return;
    }

    unsafe {
        if !has("--replace") {
            if let Ok(h) = FindWindowW(CLASS, None) {
                // Уже запущена: просто показываем окно.
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(h), WM_SHOW_ME, WPARAM(0), LPARAM(0));
                return;
            }
            if !elevated && !has("--no-elevate") && startup::run_elevated(&args.join(" "), false) {
                return;
            }
        }
        if has("--replace") {
            // Ждём, пока прежний экземпляр отпустит горячую клавишу и сохранит настройки.
            for _ in 0..60 {
                if FindWindowW(CLASS, None).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            cfg = Config::load();
        }
        if elevated {
            sys::enable_privileges();
        }

        let inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let icon = LoadIconW(Some(inst), PCWSTR(1 as *const u16)).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            hIcon: icon,
            hIconSm: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        TASKBAR.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
            CLASS,
            w!("Rimora"),
            WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX,
            0,
            0,
            100,
            100,
            None,
            None,
            Some(inst),
            None,
        ) else {
            return;
        };
        let (px, wa) = window_px(hwnd, GetDpiForWindow(hwnd));
        let px = px as i32;
        let (x, y) = ((wa.left + wa.right - px) / 2, (wa.top + wa.bottom - px) / 2);
        let _ = SetWindowPos(hwnd, None, x, y, px, px, SWP_NOZORDER | SWP_NOACTIVATE);
        let corner = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const _, 4);
        // Проводник и второй экземпляр без прав должны достучаться до окна с правами.
        for m in [WM_SHOW_ME, tray::WM_TRAY, TASKBAR.get()] {
            let _ = ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, None);
        }

        let hidden = has("--tray") || (cfg.start_tray && !has("--replace"));
        let mut a = Box::new(App::new(hwnd, cfg, elevated));
        a.focused = !hidden;
        APP.set(&mut *a);
        with(|a| {
            register_hotkey(a);
            a.tick();
            if a.cfg.topmost {
                apply_topmost(a);
            }
        });
        SetTimer(Some(hwnd), TIMER_TICK, 1000, None);
        if elevated {
            let h = hwnd.0 as usize;
            std::thread::spawn(move || {
                let on = startup::sync_autostart();
                let _ = PostMessageW(Some(HWND(h as *mut _)), WM_AUTOSTART, WPARAM(on as usize), LPARAM(0));
            });
        }
        update::cleanup();
        if has("--updated") {
            with(|a| {
                let title = format!("Rimora обновлена до версии {}", update::VERSION);
                if hidden && a.cfg.notify {
                    a.tray.notify(hwnd, &title, "Настройки сохранены", a.cfg.sound);
                }
                a.say(title, "Настройки сохранены".into());
            });
        }
        if hidden {
            SetTimer(Some(hwnd), TIMER_TRIM, 3000, None);
        } else {
            show_window(hwnd);
        }
        message_loop(hwnd);
        APP.set(std::ptr::null_mut());
        drop(a);
    }
}
