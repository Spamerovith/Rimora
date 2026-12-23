//! Работа при нехватке памяти. Rimora нужна именно тогда, когда память кончается,
//! а Rust по умолчанию аварийно завершает программу, если Windows отказала
//! в выделении памяти или в создании потока. Такой отказ обычно временный:
//! система расширяет файл подкачки, или закрывается прожорливая программа.

use std::alloc::{GlobalAlloc, Layout, System};
use std::thread::{Builder, JoinHandle};
use std::time::Duration;

const PAUSE: Duration = Duration::from_millis(100);
/// Около минуты ожидания для обычных запросов.
const TRIES: u32 = 600;
/// Запрос крупнее похож на ошибку, ждать его бессмысленно.
const HUGE: usize = 64 << 20;

/// Системная куча, которая при отказе ждёт и пробует снова.
pub struct Patient;

fn retry(size: usize, tries: u32, pause: Duration, mut f: impl FnMut() -> *mut u8) -> *mut u8 {
    let mut p = f();
    if p.is_null() && size <= HUGE {
        for _ in 0..tries {
            std::thread::sleep(pause);
            p = f();
            if !p.is_null() {
                break;
            }
        }
    }
    p
}

unsafe impl GlobalAlloc for Patient {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        retry(l.size(), TRIES, PAUSE, || System.alloc(l))
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        retry(l.size(), TRIES, PAUSE, || System.alloc_zeroed(l))
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        // При отказе прежний блок остаётся целым, поэтому повтор безопасен.
        retry(size, TRIES, PAUSE, || System.realloc(p, l, size))
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
}

/// `thread::spawn` без аварийного выхода: None, если Windows не дала создать поток.
pub fn spawn(f: impl FnOnce() + Send + 'static) -> Option<JoinHandle<()>> {
    Builder::new().spawn(f).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_memory() {
        let (mut n, mut ok) = (0, 7u8);
        let good: *mut u8 = &mut ok;
        let p = retry(100, 5, Duration::ZERO, || {
            n += 1;
            if n < 4 { std::ptr::null_mut() } else { good }
        });
        assert_eq!((p, n), (good, 4));
        let mut n = 0;
        let mut never = || {
            n += 1;
            std::ptr::null_mut()
        };
        assert!(retry(100, 5, Duration::ZERO, &mut never).is_null(), "ожидание не бесконечно");
        assert!(retry(HUGE + 1, 5, Duration::ZERO, &mut never).is_null());
        assert_eq!(n, 6 + 1);
    }
}
