//! Значок в трее с процентом занятой памяти, меню и уведомления.

use crate::config::Config;
use crate::sys::{self, wide, Mem};
use crate::theme::{self, Rgb};
use std::ffi::c_void;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_TRAY: u32 = WM_APP + 1;

pub const CMD_OPEN: usize = 1;
pub const CMD_CLEAN: usize = 2;
pub const CMD_PCT: usize = 3;
pub const CMD_TIME: usize = 4;
pub const CMD_SETTINGS: usize = 5;
pub const CMD_EXIT: usize = 6;

#[derive(Default)]
pub struct Tray {
    shown: Option<(u32, u8)>,
    icon: HICON,
    added: bool,
}

fn level(cfg: &Config, pct: u32) -> u8 {
    if pct >= cfg.danger {
        2
    } else if pct >= cfg.warn {
        1
    } else {
        0
    }
}

fn put(dst: &mut [u16], s: &str) {
    let u = wide(s);
    let n = u.len().min(dst.len());
    dst[..n].copy_from_slice(&u[..n]);
    dst[n - 1] = 0;
}

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    }
}

/// Скруглённый квадрат цвета уровня и число процентов поверх.
fn draw(pct: u32, bg: Rgb, fg: Rgb) -> Option<HICON> {
    unsafe {
        let n = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()).max(16);
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = n;
        bmi.bmiHeader.biHeight = -n;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        let dc = CreateCompatibleDC(None);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(dc, bmp.into());
        let font = CreateFontW(
            -(n * 11 / 16),
            0,
            0,
            0,
            700,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let old_font = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0xFFFFFF));
        // Белый текст на чёрном: яркость пикселя становится маской.
        let mut text: Vec<u16> = pct.min(99).to_string().encode_utf16().collect();
        let mut rc = RECT { left: -2, top: -1, right: n + 2, bottom: n };
        DrawTextW(dc, &mut text, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP);
        let _ = GdiFlush();
        let px = std::slice::from_raw_parts_mut(bits as *mut u8, (n * n * 4) as usize);
        let (half, rad) = (n as f32 / 2.0, n as f32 * 0.25);
        for (i, p) in px.chunks_exact_mut(4).enumerate() {
            let m = p[1] as f32 / 255.0;
            let x = ((i as i32 % n) as f32 + 0.5 - half).abs() - half + rad;
            let y = ((i as i32 / n) as f32 + 0.5 - half).abs() - half + rad;
            let d = x.max(0.0).hypot(y.max(0.0)) - rad;
            let a = (0.5 - d).clamp(0.0, 1.0);
            for k in 0..3 {
                // Порядок байтов в DIB: BGR
                let c = bg[2 - k] + (fg[2 - k] - bg[2 - k]) * m;
                p[k] = (c * a * 255.0) as u8;
            }
            p[3] = (a * 255.0) as u8;
        }
        SelectObject(dc, old_font);
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(font.into());
        let mask = CreateBitmap(n, n, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: bmp, ..Default::default() };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(mask.into());
        let _ = DeleteObject(bmp.into());
        icon
    }
}

impl Tray {
    pub fn update(&mut self, hwnd: HWND, cfg: &Config, mem: &Mem) {
        let pct = mem.pct();
        let lv = level(cfg, pct);
        let redraw = self.shown != Some((pct, lv));
        let mut d = data(hwnd);
        d.uFlags = NIF_MESSAGE | NIF_TIP | NIF_ICON;
        let mut stale = HICON::default();
        if redraw {
            let (bg, fg) = match lv {
                2 => (theme::DANGER, theme::ON_ACTION),
                1 => (theme::WARN, theme::ON_ACTION),
                _ => (theme::USED, theme::WHITE),
            };
            if let Some(i) = draw(pct, bg, fg) {
                stale = std::mem::replace(&mut self.icon, i);
                self.shown = Some((pct, lv));
            }
        }
        d.hIcon = self.icon;
        put(
            &mut d.szTip,
            &format!("Rimora: занято {pct}%\n{} из {}\nДоступно {}", sys::size(mem.used()), sys::size(mem.total), sys::size(mem.avail)),
        );
        unsafe {
            if !self.added || !Shell_NotifyIconW(NIM_MODIFY, &d).as_bool() {
                self.added = Shell_NotifyIconW(NIM_ADD, &d).as_bool();
            }
            if !stale.is_invalid() {
                let _ = DestroyIcon(stale);
            }
        }
    }

    /// Проводник перезапустился: значок нужно добавить заново.
    pub fn readd(&mut self) {
        self.added = false;
    }

    pub fn notify(&self, hwnd: HWND, title: &str, text: &str, sound: bool) {
        let mut d = data(hwnd);
        d.uFlags = NIF_INFO;
        d.dwInfoFlags = NIIF_USER | if sound { NIIF_NONE } else { NIIF_NOSOUND };
        put(&mut d.szInfoTitle, title);
        put(&mut d.szInfo, text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
        }
    }

    pub fn remove(&mut self, hwnd: HWND) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
            }
        }
        *self = Tray::default();
    }
}

pub fn menu(hwnd: HWND, cfg: &Config) -> usize {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return 0 };
        let add = |id: usize, s: &str, checked: bool| {
            let t = wide(s);
            let f = if checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(m, f, id, PCWSTR(t.as_ptr()));
        };
        add(CMD_CLEAN, "Очистить память", false);
        add(CMD_OPEN, "Открыть Rimora", false);
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        add(CMD_PCT, &format!("Очищать при заполнении {}%", cfg.auto_pct_val), cfg.auto_pct);
        add(CMD_TIME, &format!("Очищать каждые {} мин", cfg.auto_time_val), cfg.auto_time);
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        add(CMD_SETTINGS, "Настройки", false);
        add(CMD_EXIT, "Выход", false);
        let _ = SetMenuDefaultItem(m, CMD_OPEN as u32, 0);
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        // Без этого меню не закроется щелчком мимо.
        let _ = SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, p.x, p.y, None, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(m);
        id.0 as usize
    }
}
