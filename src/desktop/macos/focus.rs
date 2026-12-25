use super::*;
use core_graphics::window;
use objc::{Id, NO, ObjcBool, Pool, class, msg};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Eq)]
struct Window {
    pid: i32,
    item: FocusCandidate,
}

pub(super) struct Snapshot {
    front: WindowIdentity,
    windows: Vec<Window>,
}

fn stale() -> DesktopError {
    DesktopError::Preflight(crate::control::RefusalCode::StaleTarget)
}

impl Window {
    fn candidate(
        pid: i32,
        id: u32,
        owner: String,
        bundle: String,
        controller: Option<u32>,
        exclusions: &[String],
    ) -> Option<Self> {
        if pid <= 0
            || id == 0
            || pid as u32 == std::process::id()
            || Some(pid as u32) == controller
            || bundle.eq_ignore_ascii_case("io.github.yopta-labs.freedive")
            || owner.trim().is_empty()
            || bundle.trim().is_empty()
        {
            return None;
        }
        // Поле app должно совпадать с screen::front_window и политикой доступа.
        let (app, class) = if exclusions.is_empty() {
            (owner, bundle)
        } else {
            (bundle, owner)
        };
        let item = FocusCandidate {
            id: id.to_string(),
            title: String::new(),
            app: Some(app),
            class: Some(class),
        };
        (!item.excluded(exclusions)).then_some(Self { pid, item })
    }

    fn matches(&self, front: &WindowIdentity) -> bool {
        front.process_id == Some(self.pid as u32)
            && front.id == self.item.id
            && front.app == self.item.app
    }
}

impl Snapshot {
    fn single(&self, id: &str) -> Result<&Window, DesktopError> {
        let target = self
            .windows
            .iter()
            .find(|w| w.item.id == id)
            .ok_or_else(stale)?;
        // Обычная активация приложения не выбирает конкретное окно среди нескольких.
        if self
            .windows
            .iter()
            .filter(|w| w.pid == target.pid || w.item.id == id)
            .count()
            != 1
        {
            return Err(DesktopError::Unavailable(
                "Ambiguous macOS application windows".into(),
            ));
        }
        Ok(target)
    }

    fn verify(&self, target: &Window, source: Option<&WindowIdentity>) -> Result<(), DesktopError> {
        if self.single(&target.item.id)? != target
            || !source.map_or_else(|| target.matches(&self.front), |old| old == &self.front)
        {
            return Err(stale());
        }
        Ok(())
    }
}

fn text(value: Id) -> Option<String> {
    unsafe {
        if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID() {
            return None;
        }
        let bytes = msg!(value, c"UTF8String", *const c_char);
        if bytes.is_null() {
            return None;
        }
        let s = CStr::from_ptr(bytes).to_str().ok()?;
        (s.encode_utf16().count() as isize == CFStringGetLength(value)).then(|| s.to_owned())
    }
}

// Ссылка на NSRunningApplication остаётся внутри пула вызывающего потока.
fn running(pid: i32) -> Option<Id> {
    unsafe {
        let app = msg!(class(c"NSRunningApplication"), c"runningApplicationWithProcessIdentifier:", Id, i32 => pid);
        (!app.is_null()
            && msg!(app, c"processIdentifier", i32) == pid
            && msg!(app, c"activationPolicy", isize) == 0
            && msg!(app, c"isTerminated", ObjcBool) == NO
            && msg!(app, c"isHidden", ObjcBool) == NO)
            .then_some(app)
    }
}

fn access() -> Result<(), DesktopError> {
    check_access()?;
    require_permission(ScreenCaptureAccess.preflight(), "Screen Recording")?;
    accessibility::check_trust().map_err(|_| stale())
}

fn snapshot(driver: &MacDesktop) -> Result<Snapshot, DesktopError> {
    access()?;
    let _pool = Pool::new();
    let displays = screens()?;
    let apps = driver.exclusions();
    let list = window::copy_window_info(
        window::kCGWindowListOptionOnScreenOnly | window::kCGWindowListExcludeDesktopElements,
        0,
    )
    .ok_or_else(stale)?;
    let mut windows = Vec::new();
    for dict in &list {
        unsafe {
            let value = |key| CFDictionaryGetValue(*dict, key);
            let layer = value(window::kCGWindowLayer.cast());
            if layer.is_null() || msg!(layer, c"intValue", i32) != 0 {
                continue;
            }
            let pid = msg!(value(window::kCGWindowOwnerPID.cast()), c"intValue", i32);
            let id = msg!(
                value(window::kCGWindowNumber.cast()),
                c"unsignedIntValue",
                u32
            );
            let alpha = msg!(value(window::kCGWindowAlpha.cast()), c"doubleValue", f64);
            if pid <= 0
                || !alpha.is_finite()
                || alpha <= 0.0
                || !screen::window_rect(*dict)
                    .is_some_and(|r| displays.iter().any(|s| s.points.is_intersects(&r)))
            {
                continue;
            }
            let Some(app) = running(pid) else { continue };
            let Some(bundle) = text(msg!(app, c"bundleIdentifier", Id)) else {
                continue;
            };
            let Some(owner) = text(value(window::kCGWindowOwnerName.cast())) else {
                continue;
            };
            let Some(mut found) =
                Window::candidate(pid, id, owner, bundle, driver.controller_pid, apps)
            else {
                continue;
            };
            found.item.title = text(value(window::kCGWindowName.cast())).unwrap_or_default();
            windows.push(found);
        }
    }
    let (_, front) = screen::front_window(&displays, apps, None, false).ok_or_else(stale)?;
    if !windows.iter().any(|w| w.matches(&front)) {
        return Err(stale());
    }
    Ok(Snapshot { front, windows })
}

pub(super) async fn list(driver: &MacDesktop) -> Result<Vec<FocusCandidate>, DesktopError> {
    *driver.listed.lock().map_err(|_| stale())? = None;
    let reader = driver.clone();
    let sample = tokio::task::spawn_blocking(move || snapshot(&reader))
        .await
        .map_err(|_| stale())??;
    let items = sample.windows.iter().map(|w| w.item.clone()).collect();
    *driver.listed.lock().map_err(|_| stale())? = Some(sample);
    Ok(items)
}

pub(super) async fn activate(driver: &MacDesktop, id: &str) -> Result<bool, DesktopError> {
    let listed = driver
        .listed
        .lock()
        .map_err(|_| stale())?
        .take()
        .ok_or_else(stale)?;
    let target = listed.single(id)?.clone();
    let driver = driver.clone();
    let cancelled = CancellationToken::new();
    let _guard = cancelled.clone().drop_guard();
    tokio::task::spawn_blocking(move || {
        let _pool = Pool::new();
        let app = running(target.pid).ok_or_else(stale)?;
        let before = snapshot(&driver)?;
        before.verify(&target, Some(&listed.front))?;
        access()?;
        if cancelled.is_cancelled() {
            return Err(DesktopError::Cancelled);
        }
        // Отказ не передаём в общий резервный путь open -a с заголовком вместо имени программы.
        if !target.matches(&before.front)
            && unsafe { msg!(app, c"activateWithOptions:", ObjcBool, usize => 0) } == NO
        {
            return Err(DesktopError::Backend(
                "macOS denied window activation".into(),
            ));
        }
        let deadline = Instant::now() + Duration::from_millis(350);
        let displays = screens()?;
        while Instant::now() < deadline {
            if cancelled.is_cancelled() {
                return Err(DesktopError::Cancelled);
            }
            if let Some((_, front)) =
                screen::front_window(&displays, driver.exclusions(), None, false)
            {
                if target.matches(&front) {
                    snapshot(&driver)?.verify(&target, None)?;
                    return Ok(true);
                }
                if front != before.front {
                    return Err(stale());
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err(stale())
    })
    .await
    .map_err(|_| stale())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::focus::pick_focus_window;

    const PID: i32 = i32::MAX - 1;

    fn window(id: u32) -> Window {
        let mut window = Window::candidate(
            PID,
            id,
            "Notes".into(),
            "com.example.notes".into(),
            None,
            &[],
        )
        .unwrap();
        window.item.title = "Поездки — Notes".into();
        window
    }

    fn identity(window: &Window) -> WindowIdentity {
        WindowIdentity {
            id: window.item.id.clone(),
            process_id: Some(window.pid as u32),
            app: window.item.app.clone(),
            lifetime: None,
        }
    }

    #[test]
    fn focus_omits_controller_self_and_both_excluded_app_names() {
        let candidate = |pid, controller, bundle: &str, exclusions: &[String]| {
            Window::candidate(
                pid,
                23,
                "Notes".into(),
                bundle.into(),
                controller,
                exclusions,
            )
        };
        let bundle = "com.example.notes";
        assert!(candidate(PID, Some(PID as u32), bundle, &[]).is_none());
        assert!(candidate(std::process::id() as i32, None, bundle, &[]).is_none());
        assert!(candidate(PID, None, "io.github.yopta-labs.freedive", &[]).is_none());
        for excluded in ["NOTES", "com.example.notes"] {
            assert!(candidate(PID, None, bundle, &[excluded.into()]).is_none());
        }
        assert_eq!(window(23).item.app.as_deref(), Some("Notes"));
        let item = candidate(PID, None, bundle, &["other".into()])
            .unwrap()
            .item;
        assert_eq!(item.app.as_deref(), Some(bundle));
        assert_eq!(item.class.as_deref(), Some("Notes"));
    }

    #[test]
    fn focus_accepts_a_unique_title_but_requires_the_same_window_before_and_after() {
        let target = window(23);
        let windows = [target.item.clone()];
        assert!(
            matches!(pick_focus_window(&windows, "поездки"), FocusMatch::Unique(w) if w.id == "23")
        );
        let mut source = identity(&window(12));
        source.process_id = Some(41);
        let mut snapshot = Snapshot {
            front: source.clone(),
            windows: vec![target.clone()],
        };
        assert!(snapshot.verify(&target, Some(&source)).is_ok());
        assert!(snapshot.verify(&target, None).is_err());
        snapshot.front = identity(&target);
        assert!(snapshot.verify(&target, Some(&source)).is_err());
        assert!(snapshot.verify(&target, None).is_ok());
        snapshot.front.id = "24".into();
        assert!(snapshot.verify(&target, None).is_err());
        snapshot.front = identity(&target);
        snapshot.windows[0].pid += 1;
        assert!(snapshot.verify(&target, None).is_err());
        snapshot.windows[0] = target.clone();
        snapshot.windows[0].item.title = "Other".into();
        assert!(snapshot.verify(&target, None).is_err());
    }

    #[test]
    fn focus_rejects_another_window_of_the_same_process_even_with_a_distinct_title() {
        let target = window(23);
        let mut second = window(24);
        second.item.title = "Other".into();
        let snapshot = Snapshot {
            front: identity(&target),
            windows: vec![target.clone(), second],
        };
        assert!(snapshot.single("23").is_err());
        assert!(snapshot.single("99").is_err());
        assert!(snapshot.verify(&target, None).is_err());
    }
}
