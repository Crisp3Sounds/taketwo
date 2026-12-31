use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Children, UIA_BoundingRectanglePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetWindowRect, IsHungAppWindow, IsIconic, IsWindowVisible,
};

use super::log::Log;
use super::native::Rect;
use super::targets::Targets;

pub struct SectionHit {
    pub window: isize,
    pub frame: Rect,
    pub panels: Vec<Rect>,
}

/// Works out which windows, and which parts of them, sit under a point, so the area picker can snap to them.
pub struct Sections {
    windows: Vec<(isize, Rect)>,
    wanted: Arc<(Mutex<Option<(isize, i32, i32)>>, Condvar)>,
    done: Arc<AtomicBool>,
}

impl Sections {
    pub fn new(found: Box<dyn Fn(isize, Vec<Rect>) + Send + 'static>) -> Self {
        let windows: Vec<(isize, Rect)> = Targets::windows()
            .into_iter()
            .filter(|w| !unsafe { IsIconic(HWND(w.handle as *mut _)).as_bool() })
            .map(|w| (w.handle, Targets::frame(w.handle)))
            .filter(|(_, r)| r.width() > 0 && r.height() > 0)
            .collect();

        let wanted = Arc::new((Mutex::new(None), Condvar::new()));
        let done = Arc::new(AtomicBool::new(false));

        let wanted_w = Arc::clone(&wanted);
        let done_w = Arc::clone(&done);
        let _ = thread::Builder::new()
            .name("taketwo-sections".to_string())
            .spawn(move || search_worker(wanted_w, done_w, found));

        Self {
            windows,
            wanted,
            done,
        }
    }

    pub fn frames(&self) -> impl Iterator<Item = Rect> + '_ {
        self.windows.iter().map(|(_, r)| *r)
    }

    /// The front window at a point, with its built-in child HWND panels.
    /// App-drawn parts (web pages and the like) arrive later through the callback.
    pub fn at(&self, x: i32, y: i32) -> Option<SectionHit> {
        let &(win, frame) = self.windows.iter().find(|(_, r)| r.contains(x, y))?;

        struct ChildQuery {
            x: i32,
            y: i32,
            panels: Vec<Rect>,
        }

        unsafe extern "system" fn enum_child(hwnd: HWND, data: LPARAM) -> BOOL {
            unsafe {
                let q = &mut *(data.0 as *mut ChildQuery);
                if IsWindowVisible(hwnd).as_bool() {
                    let mut rr = RECT::default();
                    if GetWindowRect(hwnd, &mut rr).is_ok() {
                        let r: Rect = rr.into();
                        if r.contains(q.x, q.y) {
                            q.panels.push(r);
                        }
                    }
                }
                BOOL(1)
            }
        }

        let mut query = ChildQuery {
            x,
            y,
            panels: Vec::new(),
        };
        unsafe {
            let _ = EnumChildWindows(
                HWND(win as *mut _),
                Some(enum_child),
                LPARAM(&mut query as *mut _ as isize),
            );
        }

        let (lock, cvar) = &*self.wanted;
        if let Ok(mut g) = lock.lock() {
            *g = Some((win, x, y));
            cvar.notify_one();
        }

        Some(SectionHit {
            window: win,
            frame,
            panels: query.panels,
        })
    }
}

impl Drop for Sections {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        let (_, cvar) = &*self.wanted;
        cvar.notify_all();
    }
}

fn search_worker(
    wanted: Arc<(Mutex<Option<(isize, i32, i32)>>, Condvar)>,
    done: Arc<AtomicBool>,
    found: Box<dyn Fn(isize, Vec<Rect>) + Send + 'static>,
) {
    unsafe {
        let co = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uninit = co.is_ok();

        let res = (|| -> Result<(), String> {
            let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| e.to_string())?;
            let all = ui.CreateTrueCondition().map_err(|e| e.to_string())?;
            let cache = ui.CreateCacheRequest().map_err(|e| e.to_string())?;
            let _ = cache.AddProperty(UIA_BoundingRectanglePropertyId);

            let (lock, cvar) = &*wanted;
            while !done.load(Ordering::Relaxed) {
                let query = {
                    let mut g = lock.lock().unwrap();
                    while g.is_none() && !done.load(Ordering::Relaxed) {
                        g = cvar.wait(g).unwrap();
                    }
                    if done.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    g.take()
                };
                let Some((win, x, y)) = query else {
                    continue;
                };
                let hwnd = HWND(win as *mut _);
                if IsHungAppWindow(hwnd).as_bool() {
                    continue;
                }

                let mut parts = Vec::<Rect>::new();
                let deadline = Instant::now() + Duration::from_millis(600);
                if let Ok(mut current) = ui.ElementFromHandle(hwnd) {
                    for depth in 0..30 {
                        if done.load(Ordering::Relaxed) || Instant::now() >= deadline {
                            break;
                        }
                        let Ok(children) =
                            current.FindAllBuildCache(TreeScope_Children, &all, &cache)
                        else {
                            break;
                        };
                        let count = children.Length().unwrap_or(0).min(400);
                        let mut next_el = None;
                        let mut smallest = i64::MAX;

                        for i in 0..count {
                            let Ok(c) = children.GetElement(i) else {
                                continue;
                            };
                            let Ok(b) = c.CachedBoundingRectangle() else {
                                continue;
                            };
                            let r = Rect::new(b.left, b.top, b.right, b.bottom);
                            let area = r.width() as i64 * r.height() as i64;
                            if !r.contains(x, y) || area <= 0 || area >= smallest {
                                continue;
                            }
                            smallest = area;
                            next_el = Some(c);
                            if parts.len() <= depth {
                                parts.push(r);
                            } else {
                                parts[depth] = r;
                            }
                        }

                        match next_el {
                            Some(el) => current = el,
                            None => break,
                        }
                    }
                }

                if !parts.is_empty() && !done.load(Ordering::Relaxed) {
                    found(win, parts);
                }
            }
            Ok(())
        })();

        if let Err(e) = res {
            Log::write(format!("Section finder: {e}"));
        }
        if uninit {
            CoUninitialize();
        }
    }
}
