//! Автообновление из релизов GitHub.
//!
//! Релиз содержит `Rimora.exe` и `update.txt` (версия, размер, SHA-256). Новый файл
//! скачивается по HTTPS, сверяется с контрольной суммой и пробно запускается
//! (`--check=версия`), и только потом заменяет текущий. При сбое замена откатывается.

use crate::sys::wide;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO: &str = "/Spamerovith/Rimora/releases";
const MAX_EXE: usize = 64 << 20;
const NO_WINDOW: u32 = 0x0800_0000;

/// Проверенное обновление, которое уже лежит рядом с программой.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Ready {
    pub version: String,
    sha: String,
}

#[derive(Clone, PartialEq)]
pub enum Status {
    Idle,
    Checking,
    Latest,
    Ready(Ready),
    Failed(String),
}

pub type Outcome = Result<Option<Ready>, String>;

struct Manifest {
    version: String,
    size: usize,
    sha: String,
}

/// Только «число.число.число»: версия попадает в адрес и в параметры запуска.
fn version(s: &str) -> Option<[u32; 3]> {
    let mut it = s.split('.');
    let mut out = [0; 3];
    for x in &mut out {
        let p = it.next()?;
        if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *x = p.parse().ok()?;
    }
    it.next().is_none().then_some(out)
}

fn manifest(text: &str) -> Option<Manifest> {
    let get = |key: &str| {
        text.trim_start_matches('\u{feff}')
            .lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim().to_string())
    };
    let m = Manifest { version: get("version")?, size: get("size")?.parse().ok()?, sha: get("sha256")?.to_lowercase() };
    let ok = version(&m.version).is_some()
        && m.sha.len() == 64
        && m.sha.bytes().all(|b| b.is_ascii_hexdigit())
        && (1..=MAX_EXE).contains(&m.size);
    ok.then_some(m)
}

fn sha256(data: &[u8]) -> Option<String> {
    let mut out = [0u8; 32];
    let st = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    st.is_ok().then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}

struct Net(*mut c_void);
impl Drop for Net {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// GET https://github.com{path}. Переход с HTTPS на HTTP WinHTTP запрещает сам.
fn get(path: &str, max: usize) -> Result<Vec<u8>, String> {
    let fail = || "Нет связи с GitHub".to_string();
    let (agent, path) = (wide(&format!("Rimora/{VERSION}")), wide(path));
    unsafe {
        let s = Net(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if s.0.is_null() {
            return Err(fail());
        }
        let _ = WinHttpSetTimeouts(s.0, 10_000, 10_000, 15_000, 30_000);
        let c = Net(WinHttpConnect(s.0, w!("github.com"), 443, 0));
        if c.0.is_null() {
            return Err(fail());
        }
        let r = Net(WinHttpOpenRequest(
            c.0,
            w!("GET"),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_REFRESH,
        ));
        if r.0.is_null() {
            return Err(fail());
        }
        WinHttpSendRequest(r.0, None, None, 0, 0, 0).map_err(|_| fail())?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut()).map_err(|_| fail())?;
        let (mut code, mut n) = (0u32, 4u32);
        WinHttpQueryHeaders(
            r.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut code as *mut _ as *mut c_void),
            &mut n,
            std::ptr::null_mut(),
        )
        .map_err(|_| fail())?;
        if code != 200 {
            return Err(format!("GitHub ответил ошибкой {code}"));
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut got = 0u32;
            WinHttpReadData(r.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut got).map_err(|_| fail())?;
            if got == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..got as usize]);
            if out.len() > max {
                return Err("Файл обновления слишком большой".into());
            }
        }
    }
}

/// Текущий exe и имена рядом: новая и прежняя версии.
fn paths() -> std::io::Result<(PathBuf, PathBuf, PathBuf)> {
    let exe = std::env::current_exe()?;
    Ok((exe.clone(), exe.with_extension("new"), exe.with_extension("old")))
}

/// Новый exe обязан запуститься и подтвердить свою версию.
/// Это отсекает битые файлы и релизы с неверной версией, из-за которых обновление шло бы по кругу.
fn confirms(file: &Path, version: &str) -> bool {
    let Ok(mut child) = Command::new(file).arg(format!("--check={version}")).creation_flags(NO_WINDOW).spawn() else {
        return false;
    };
    let until = Instant::now() + Duration::from_secs(30);
    while Instant::now() < until {
        match child.try_wait() {
            Ok(Some(st)) => return st.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

/// Проверяет релиз и готовит обновление. Долгая операция, только для отдельного потока.
pub fn check() -> Outcome {
    let raw = get(&format!("{REPO}/latest/download/update.txt"), 4096)?;
    let m = manifest(&String::from_utf8_lossy(&raw)).ok_or("Описание релиза повреждено")?;
    if version(&m.version) <= version(VERSION) {
        return Ok(None);
    }
    let data = get(&format!("{REPO}/download/v{}/Rimora.exe", m.version), m.size)?;
    if data.len() != m.size || sha256(&data).as_deref() != Some(&m.sha) {
        return Err("Контрольная сумма не совпала".into());
    }
    let (_, new, _) = paths().map_err(|e| e.to_string())?;
    std::fs::write(&new, &data).map_err(|_| "Нет доступа к папке программы")?;
    if !confirms(&new, &m.version) {
        let _ = std::fs::remove_file(&new);
        return Err("Новая версия не прошла проверку".into());
    }
    Ok(Some(Ready { version: m.version, sha: m.sha }))
}

/// Работающий exe в Windows нельзя перезаписать, но можно переименовать.
fn swap(exe: &Path, new: &Path, old: &Path) -> std::io::Result<()> {
    if old.exists() {
        std::fs::remove_file(old)?;
    }
    std::fs::rename(exe, old)?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(old, exe);
        return Err(e);
    }
    Ok(())
}

/// Ставит подготовленное обновление. `restart`: параметры запуска новой версии.
pub fn install(r: &Ready, restart: Option<&[&str]>) -> Result<(), String> {
    let (exe, new, old) = paths().map_err(|e| e.to_string())?;
    // Файл мог пролежать несколько дней, поэтому сверяем его ещё раз.
    let data = std::fs::read(&new).map_err(|_| "Файл обновления пропал")?;
    if sha256(&data).as_deref() != Some(&r.sha) {
        let _ = std::fs::remove_file(&new);
        return Err("Контрольная сумма не совпала".into());
    }
    swap(&exe, &new, &old).map_err(|_| "Не удалось заменить файл программы")?;
    let Some(args) = restart else { return Ok(()) };
    match Command::new(&exe).args(args).spawn() {
        Ok(child) => {
            unsafe {
                let _ = AllowSetForegroundWindow(child.id());
            }
            Ok(())
        }
        Err(_) => {
            let _ = std::fs::rename(&exe, &new).and_then(|_| std::fs::rename(&old, &exe));
            Err("Новая версия не запустилась".into())
        }
    }
}

/// Удаляет прежнюю версию, когда её процесс завершится.
pub fn cleanup() {
    crate::patient::spawn(|| {
        let Ok((_, _, old)) = paths() else { return };
        for _ in 0..40 {
            if !old.exists() || std::fs::remove_file(&old).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(version("1.10.0") > version("1.9.9"));
        assert!(version("2.0.0") > version("1.99.99"));
        for bad in ["1.0", "1.0.0.0", "v1.0.0", "1.0.0/..", "1..0", "", "1.0.-1", "1.0.+1", "1.0.999999"] {
            assert!(version(bad).is_none(), "{bad}");
        }
        assert!(version(VERSION).is_some());
    }

    #[test]
    fn manifest_is_strict() {
        let sha = "AB".repeat(32);
        let m = manifest(&format!("\u{feff}version=1.2.3\r\nsize=100\r\nsha256={sha}\r\n")).unwrap();
        assert_eq!((m.version.as_str(), m.size, m.sha), ("1.2.3", 100, sha.to_lowercase()));
        assert!(manifest(&format!("version=../x\nsize=1\nsha256={sha}")).is_none());
        assert!(manifest("version=1.2.3\nsize=1\nsha256=abc").is_none());
        assert!(manifest(&format!("version=1.2.3\nsize=999999999\nsha256={sha}")).is_none());
        assert!(manifest("<html>404</html>").is_none());
    }

    #[test]
    fn hash_matches_standard() {
        assert_eq!(sha256(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn swap_replaces_and_rolls_back() {
        let d = std::env::temp_dir().join(format!("rimora-swap-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (exe, new, old) = (d.join("a.exe"), d.join("a.new"), d.join("a.old"));
        let read = |p: &Path| std::fs::read_to_string(p).unwrap();
        std::fs::write(&exe, "1").unwrap();
        assert!(swap(&exe, &new, &old).is_err(), "новой версии нет");
        assert_eq!(read(&exe), "1", "прежняя версия на месте");
        std::fs::write(&new, "2").unwrap();
        std::fs::write(&old, "0").unwrap();
        swap(&exe, &new, &old).unwrap();
        assert_eq!((read(&exe), read(&old), new.exists()), ("2".into(), "1".into(), false));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn resource_version_matches() {
        let rc = include_str!("../assets/rimora.rc");
        assert!(rc.contains(&format!("VALUE \"FileVersion\", \"{VERSION}\"")));
        assert!(rc.contains(&format!("FILEVERSION {},0", VERSION.replace('.', ","))));
    }
}
