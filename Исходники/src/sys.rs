//! Чтение состояния памяти и списка процессов через Native API.

use std::collections::HashMap;
use std::ffi::c_void;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
    fn NtSetSystemInformation(class: u32, info: *mut c_void, len: u32) -> i32;
}

const PERFORMANCE: u32 = 2;
const PROCESS_INFO: u32 = 5;
pub const MEMORY_LIST: u32 = 80;
pub const FILE_CACHE_EX: u32 = 81;
pub const COMBINE_PAGES: u32 = 130;
pub const REGISTRY_RECONCILE: u32 = 155;

/// NtSetSystemInformation с проверкой NTSTATUS.
pub fn nt_set<T>(class: u32, data: Option<&mut T>) -> Result<(), i32> {
    let (p, n) = match data {
        Some(d) => (d as *mut T as *mut c_void, size_of::<T>() as u32),
        None => (std::ptr::null_mut(), 0),
    };
    let st = unsafe { NtSetSystemInformation(class, p, n) };
    if st >= 0 {
        Ok(())
    } else {
        Err(st)
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut n = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut e as *mut _ as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut n,
        );
        let _ = CloseHandle(token);
        ok.is_ok() && e.TokenIsElevated != 0
    }
}

pub fn enable_privileges() {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return;
        }
        for name in [
            w!("SeProfileSingleProcessPrivilege"),
            w!("SeIncreaseQuotaPrivilege"),
            w!("SeDebugPrivilege"),
        ] {
            let mut tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
            tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
            if LookupPrivilegeValueW(None, name, &mut tp.Privileges[0].Luid).is_ok() {
                let _ = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
            }
        }
        let _ = CloseHandle(token);
    }
}

/// Состояние памяти в байтах. Списки страниц доступны только с правами администратора.
#[derive(Clone, Copy, Default)]
pub struct Mem {
    pub total: u64,
    pub avail: u64,
    pub commit: u64,
    pub commit_limit: u64,
    /// Пулы ядра, которые сейчас лежат в физической памяти.
    pub kernel: u64,
    /// Файлы, открытые в системном кэше (входят в занятую память).
    pub file_cache: u64,
    pub lists: Option<Lists>,
}

#[derive(Clone, Copy, Default)]
pub struct Lists {
    pub free: u64,
    pub modified: u64,
    pub standby: u64,
}

impl Mem {
    pub fn read() -> Mem {
        let mut pi = PERFORMANCE_INFORMATION::default();
        let ok = unsafe { GetPerformanceInfo(&mut pi, size_of::<PERFORMANCE_INFORMATION>() as u32) };
        if ok.is_err() {
            return Mem { total: 1, ..Default::default() };
        }
        let pg = pi.PageSize as u64;
        // 0 zero, 1 free, 2 modified, 3 modified-no-write, 4 bad, 5..13 standby по приоритетам
        let mut raw = [0usize; 22];
        let st = unsafe {
            NtQuerySystemInformation(
                MEMORY_LIST,
                raw.as_mut_ptr() as *mut c_void,
                size_of_val(&raw) as u32,
                std::ptr::null_mut(),
            )
        };
        let lists = (st >= 0).then(|| Lists {
            free: (raw[0] + raw[1]) as u64 * pg,
            modified: (raw[2] + raw[3]) as u64 * pg,
            standby: raw[5..13].iter().sum::<usize>() as u64 * pg,
        });
        // SYSTEM_PERFORMANCE_INFORMATION: нужны только два поля из середины структуры.
        let mut perf = [0u32; 256];
        let st = unsafe {
            NtQuerySystemInformation(
                PERFORMANCE,
                perf.as_mut_ptr() as *mut c_void,
                size_of_val(&perf) as u32,
                std::ptr::null_mut(),
            )
        };
        let (cache_pages, paged_pages) = if st >= 0 { (perf[41] as u64, perf[42] as u64) } else { (0, 0) };
        Mem {
            total: (pi.PhysicalTotal as u64 * pg).max(1),
            avail: pi.PhysicalAvailable as u64 * pg,
            commit: pi.CommitTotal as u64 * pg,
            commit_limit: pi.CommitLimit as u64 * pg,
            kernel: (pi.KernelNonpaged as u64 + paged_pages) * pg,
            file_cache: cache_pages * pg,
            lists,
        }
    }
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.avail)
    }
    pub fn load(&self) -> f32 {
        self.used() as f32 / self.total as f32
    }
    pub fn pct(&self) -> u32 {
        (self.load() * 100.0).round() as u32
    }
}

#[derive(Clone)]
pub struct Proc {
    pub pid: u32,
    pub exe: String,
    pub private_ws: u64,
}

fn rd<T: Copy>(buf: &[u64], off: usize) -> T {
    debug_assert!(off + size_of::<T>() <= buf.len() * 8);
    unsafe { std::ptr::read_unaligned((buf.as_ptr() as *const u8).add(off) as *const T) }
}

/// Все процессы одним системным вызовом, без открытия дескрипторов.
pub fn processes() -> Vec<Proc> {
    let mut buf: Vec<u64> = vec![0; 96 * 1024];
    let len = loop {
        let mut need = 0u32;
        let bytes = (buf.len() * 8) as u32;
        let st = unsafe { NtQuerySystemInformation(PROCESS_INFO, buf.as_mut_ptr() as *mut c_void, bytes, &mut need) };
        if st >= 0 {
            break (need.min(bytes)) as usize;
        }
        if st != 0xC0000004u32 as i32 || buf.len() > 16 << 20 {
            return Vec::new();
        }
        buf.resize((need as usize / 8 + 8192).max(buf.len() * 2), 0);
    };
    let base = buf.as_ptr() as usize;
    let mut out = Vec::with_capacity(400);
    let mut off = 0usize;
    while off + 256 <= len {
        let next: u32 = rd(&buf, off);
        let name_len = rd::<u16>(&buf, off + 56) as usize;
        let name_ptr: usize = rd(&buf, off + 64);
        let inside = name_ptr >= base && name_ptr + name_len <= base + len;
        let exe = if name_len > 0 && inside {
            let s = unsafe { std::slice::from_raw_parts(name_ptr as *const u16, name_len / 2) };
            String::from_utf16_lossy(s)
        } else {
            String::new()
        };
        out.push(Proc {
            pid: rd::<usize>(&buf, off + 80) as u32,
            exe,
            private_ws: rd::<i64>(&buf, off + 8).max(0) as u64,
        });
        if next == 0 {
            break;
        }
        off += next as usize;
    }
    out
}

pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&b[..n as usize]))
    }
}

/// Понятное имя программы из ресурсов exe.
fn file_description(path: &str) -> Option<String> {
    unsafe {
        let p = wide(path);
        let n = GetFileVersionInfoSizeW(PCWSTR(p.as_ptr()), None);
        if n == 0 {
            return None;
        }
        let mut data = vec![0u8; n as usize];
        GetFileVersionInfoW(PCWSTR(p.as_ptr()), None, n, data.as_mut_ptr() as *mut c_void).ok()?;
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(data.as_ptr() as _, w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() || len < 4 {
            return None;
        }
        let t = std::slice::from_raw_parts(ptr as *const u16, 2);
        let key = wide(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", t[0], t[1]));
        if !VerQueryValueW(data.as_ptr() as _, PCWSTR(key.as_ptr()), &mut ptr, &mut len).as_bool() || len < 2 {
            return None;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr as *const u16, len as usize));
        let s = s.trim_end_matches('\0').trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

pub const ICON: usize = 48;

/// Значок exe как BGRA с предумноженной прозрачностью, ICON×ICON.
fn icon_pixels(path: &str) -> Option<Vec<u8>> {
    unsafe {
        let p = wide(path);
        let mut icon = HICON::default();
        let hr = SHDefExtractIconW(PCWSTR(p.as_ptr()), 0, 0, Some(&mut icon), None, ICON as u32);
        if hr != S_OK || icon.is_invalid() {
            return None;
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = ICON as i32;
        bmi.bmiHeader.biHeight = -(ICON as i32);
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        let dc = CreateCompatibleDC(None);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let mut out = None;
        if let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bmp.into());
            let ok = DrawIconEx(dc, 0, 0, icon, ICON as i32, ICON as i32, 0, None, DI_NORMAL).is_ok();
            let _ = GdiFlush();
            if ok && !bits.is_null() {
                let mut px = std::slice::from_raw_parts(bits as *const u8, ICON * ICON * 4).to_vec();
                if px.chunks_exact(4).all(|c| c[3] == 0) {
                    // Старый значок без альфа-канала: чёрный фон считаем прозрачным.
                    for c in px.chunks_exact_mut(4) {
                        if c[0] | c[1] | c[2] != 0 {
                            c[3] = 255;
                        }
                    }
                }
                out = Some(px);
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(dc);
        let _ = DestroyIcon(icon);
        out
    }
}

/// Программа: все процессы с одним exe вместе.
#[derive(Clone)]
pub struct App {
    pub exe: String,
    pub name: String,
    pub bytes: u64,
    pub count: u32,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub apps: Vec<App>,
    pub programs: u64,
    pub compressed: u64,
    pub icons: Vec<(String, Vec<u8>)>,
}

/// Опрос процессов с кэшем имён и значков.
#[derive(Default)]
pub struct Sampler {
    names: HashMap<String, String>,
    icons_done: HashMap<String, ()>,
}

pub const TOP: usize = 11;

impl Sampler {
    pub fn sample(&mut self) -> Snapshot {
        let mut snap = Snapshot::default();
        let mut map: HashMap<String, (App, u32, u64)> = HashMap::new();
        for p in processes() {
            if p.pid == 0 {
                continue;
            }
            if p.exe == "Memory Compression" {
                snap.compressed = p.private_ws;
                continue;
            }
            if p.exe.is_empty() || p.exe == "Registry" || p.pid == 4 || p.exe == "Secure System" {
                continue;
            }
            snap.programs += p.private_ws;
            let key = p.exe.to_lowercase();
            let e = map.entry(key.clone()).or_insert_with(|| {
                (App { exe: key, name: p.exe.clone(), bytes: 0, count: 0 }, p.pid, 0)
            });
            e.0.bytes += p.private_ws;
            e.0.count += 1;
            if p.private_ws > e.2 {
                e.1 = p.pid;
                e.2 = p.private_ws;
            }
        }
        let mut all: Vec<_> = map.into_values().collect();
        all.sort_by(|a, b| b.0.bytes.cmp(&a.0.bytes));
        for (app, pid, _) in all.iter_mut().take(TOP) {
            if !self.names.contains_key(&app.exe) {
                let path = process_path(*pid);
                let name = if app.exe == "svchost.exe" {
                    "Службы Windows".to_string()
                } else {
                    path.as_deref().and_then(file_description).unwrap_or_else(|| {
                        let n = &app.name;
                        if n.to_lowercase().ends_with(".exe") { n[..n.len() - 4].to_string() } else { n.clone() }
                    })
                };
                self.names.insert(app.exe.clone(), name);
                if let Some(px) = path.as_deref().and_then(icon_pixels) {
                    if self.icons_done.insert(app.exe.clone(), ()).is_none() {
                        snap.icons.push((app.exe.clone(), px));
                    }
                }
            }
            app.name = self.names[&app.exe].clone();
        }
        snap.apps = all.into_iter().map(|x| x.0).collect();
        snap
    }
}

/// «12,3 ГБ», «840 МБ»
pub fn size(b: u64) -> String {
    let mb = b as f64 / 1048576.0;
    let s = if mb >= 1023.5 {
        format!("{:.1}\u{a0}ГБ", mb / 1024.0)
    } else {
        format!("{:.0}\u{a0}МБ", mb)
    };
    s.replace('.', ",")
}

pub fn plural(n: u64, one: &'static str, few: &'static str, many: &'static str) -> &'static str {
    match (n % 10, n % 100) {
        (_, 11..=14) => many,
        (1, _) => one,
        (2..=4, _) => few,
        _ => many,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(size(1536 << 20), "1,5\u{a0}ГБ");
        assert_eq!(size(840 << 20), "840\u{a0}МБ");
        assert_eq!(plural(1, "а", "б", "в"), "а");
        assert_eq!(plural(12, "а", "б", "в"), "в");
        assert_eq!(plural(23, "а", "б", "в"), "б");
    }

    #[test]
    fn live_system() {
        let m = Mem::read();
        assert!(m.total > 1 << 30 && m.avail < m.total);
        println!("total {} used {} lists {}", size(m.total), size(m.used()), m.lists.is_some());
        println!("ядро {} файлы {}", size(m.kernel), size(m.file_cache));
        assert!(m.kernel + m.file_cache < m.total);
        let t = std::time::Instant::now();
        let ps = processes();
        println!("{} процессов за {:?}", ps.len(), t.elapsed());
        assert!(ps.iter().any(|p| p.pid == std::process::id() && p.private_ws > 0));
        let t = std::time::Instant::now();
        let mut s = Sampler::default();
        let snap = s.sample();
        println!("снимок {:?}, значков {}", t.elapsed(), snap.icons.len());
        let t = std::time::Instant::now();
        s.sample();
        println!("повторный снимок {:?}", t.elapsed());
        assert!(snap.programs < m.total);
        for a in snap.apps.iter().take(5) {
            println!("{} [{}] {} x{}", a.name, a.exe, size(a.bytes), a.count);
        }
    }
}
