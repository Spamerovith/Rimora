//! Автозагрузка через Планировщик (сразу с правами, без запроса UAC) и запуск с правами.

use crate::sys::wide;
use windows::core::{w, Result, BSTR, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const TASK: &str = "Rimora";

fn exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn xml(path: &str, user: &str) -> String {
    let (path, user) = (esc(path), esc(user));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<RegistrationInfo><Description>Автозапуск Rimora</Description></RegistrationInfo>
<Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
<Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>6</Priority></Settings>
<Actions Context="Author"><Exec><Command>"{path}"</Command><Arguments>--tray</Arguments></Exec></Actions>
</Task>"#
    )
}

fn folder() -> Result<ITaskFolder> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let e = VARIANT::default();
        svc.Connect(&e, &e, &e, &e)?;
        svc.GetFolder(&BSTR::from("\\"))
    }
}

pub fn set_autostart(on: bool) -> Result<()> {
    let f = folder()?;
    unsafe {
        if !on {
            return match f.DeleteTask(&BSTR::from(TASK), 0) {
                Err(e) if e.code() != ERROR_FILE_NOT_FOUND.to_hresult() => Err(e),
                _ => Ok(()),
            };
        }
        let var = |k| std::env::var(k).unwrap_or_default();
        let user = format!("{}\\{}", var("USERDOMAIN"), var("USERNAME"));
        let e = VARIANT::default();
        f.RegisterTask(
            &BSTR::from(TASK),
            &BSTR::from(xml(&exe(), &user)),
            TASK_CREATE_OR_UPDATE.0,
            &e,
            &e,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &e,
        )?;
        Ok(())
    }
}

/// Есть ли задача автозапуска. Если программу перенесли, путь в задаче обновляется.
pub fn sync_autostart() -> bool {
    let Ok(f) = folder() else { return false };
    let Ok(task) = (unsafe { f.GetTask(&BSTR::from(TASK)) }) else { return false };
    let current = unsafe { task.Xml() }.map(|x| x.to_string()).unwrap_or_default();
    if !current.contains(&esc(&exe())) {
        let _ = set_autostart(true);
    }
    true
}

/// Запускает себя с правами администратора. `wait` — дождаться и вернуть успех.
pub fn run_elevated(args: &str, wait: bool) -> bool {
    let (file, args) = (wide(&exe()), wide(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info).is_err() {
            return false;
        }
        let mut code = 0u32;
        if wait {
            WaitForSingleObject(info.hProcess, 20_000);
            let _ = GetExitCodeProcess(info.hProcess, &mut code);
        }
        let _ = CloseHandle(info.hProcess);
        code == 0
    }
}

pub fn task_manager() {
    unsafe {
        ShellExecuteW(None, w!("open"), w!("taskmgr.exe"), None, None, SW_SHOWNORMAL);
    }
}

pub fn open_path(p: &std::path::Path) {
    let p = wide(&p.to_string_lossy());
    unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(p.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

/// Выбор exe для исключений. Возвращает имя файла.
pub fn pick_exe(owner: HWND) -> Option<String> {
    let mut buf = [0u16; 1024];
    let filter: Vec<u16> = "Программы (*.exe)\0*.exe\0\0".encode_utf16().collect();
    let mut o = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY,
        ..Default::default()
    };
    if !unsafe { GetOpenFileNameW(&mut o) }.as_bool() {
        return None;
    }
    let n = buf.iter().position(|c| *c == 0).unwrap_or(0);
    let path = String::from_utf16_lossy(&buf[..n]);
    path.rsplit('\\').next().map(|s| s.to_string()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Планировщик проверяет описание задачи, но ничего не создаёт.
    #[test]
    fn task_xml_is_valid() {
        let user = format!("{}\\{}", std::env::var("USERDOMAIN").unwrap(), std::env::var("USERNAME").unwrap());
        let text = xml("C:\\Папка & <игры>\\Rimora.exe", &user);
        let e = VARIANT::default();
        let r = unsafe {
            folder().unwrap().RegisterTask(
                &BSTR::from("RimoraTest"),
                &BSTR::from(text),
                TASK_VALIDATE_ONLY.0,
                &e,
                &e,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &e,
            )
        };
        // При успешной проверке метод возвращает S_OK и пустой объект.
        if let Err(err) = r {
            assert!(err.code().is_ok(), "{err:?}");
        }
    }
}
