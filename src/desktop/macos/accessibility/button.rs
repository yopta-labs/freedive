//! Локальный поиск кнопки без нажатия и без передачи изображения в AX.
use super::*;
use std::collections::VecDeque;

const MAX_NODES: usize = 512;
const MAX_DEPTH: usize = 24;

unsafe extern "C" {
    fn AXUIElementCopyElementAtPosition(system: CFRef, x: f32, y: f32, hit: *mut CFRef) -> i32;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(value: CFRef) -> u8;
}

fn unavailable() -> DesktopError {
    DesktopError::Unavailable("AX button target could not be verified".into())
}

fn ax_error(_: ProtectedEntryReason) -> DesktopError {
    unavailable()
}

fn normalized(label: &str) -> String {
    label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(PartialEq, Eq)]
enum Match {
    Protected,
    Other,
    Exact,
}

// Защищённые узлы не раскрывают ни заголовки, ни дочерние элементы.
fn classify<E: Element>(element: &E, label: &str) -> Result<Match, DesktopError> {
    use ProtectedEntryReason::{SecureField, Unsupported};
    let role = element.string(c"AXRole").map_err(ax_error)?;
    let subrole = element.string(c"AXSubrole");
    match protected::check_roles(
        role.as_deref(),
        subrole.as_ref().map(|s| s.as_deref()).map_err(|e| *e),
    ) {
        Err(SecureField) => return Ok(Match::Protected),
        Err(_) => return Err(unavailable()),
        Ok(()) => {}
    }
    if role.as_deref() != Some("AXButton") {
        return Ok(Match::Other);
    }
    match element.string(c"AXTitle") {
        Ok(Some(title)) if normalized(&title) == label => Ok(Match::Exact),
        Ok(_) | Err(Unsupported) => Ok(Match::Other),
        Err(_) => Err(unavailable()),
    }
}

fn unique<E: Element>(root: E, label: &str, deadline: Instant) -> Result<Option<E>, DesktopError> {
    let time_left = || Instant::now() < deadline;
    let mut queue = VecDeque::from([(0, root)]);
    let mut remaining = MAX_NODES - 1;
    let mut found = None;
    while let Some((depth, node)) = queue.pop_front() {
        if !time_left() {
            return Err(unavailable());
        }
        let matched = classify(&node, label)?;
        if matched == Match::Protected {
            continue;
        }
        if matched == Match::Exact && found.is_some() {
            return Err(DesktopError::Unavailable("Ambiguous AX button".into()));
        }
        // Запрашиваем один узел сверх лимита, чтобы не потерять дубль на границе.
        let limit = if depth == MAX_DEPTH { 0 } else { remaining };
        let children = node.children(limit + 1, time_left).map_err(ax_error)?;
        if children.len() > limit || !time_left() {
            return Err(unavailable());
        }
        remaining -= children.len();
        queue.extend(children.into_iter().map(|child| (depth + 1, child)));
        if matched == Match::Exact {
            found = Some(node);
        }
    }
    if !time_left() {
        return Err(unavailable());
    }
    Ok(found)
}

fn contains(outer: Rect, inner: Rect) -> bool {
    outer.contains(inner.x, inner.y)
        && inner.width > 0
        && inner.height > 0
        && inner.width <= outer.width - inner.x.abs_diff(outer.x)
        && inner.height <= outer.height - inner.y.abs_diff(outer.y)
}

struct Probe {
    meta: ObservationMeta,
    window: WindowIdentity,
    outer: Rect,
    excluded: Vec<String>,
}

impl Probe {
    fn check_window(
        &self,
        focused: &WindowIdentity,
        front: Option<(WindowInfo, WindowIdentity)>,
    ) -> Result<(), DesktopError> {
        let (info, actual) = front.ok_or_else(unavailable)?;
        if self.window != *focused || self.window != actual || info.bounds != Some(self.outer) {
            return Err(DesktopError::StaleObservation(self.meta.observation_id));
        }
        if self.window.process_id.is_none_or(|pid| pid == 0)
            || semantic::app_excluded(&self.excluded, || self.window.app.as_deref())
        {
            return Err(unavailable());
        }
        Ok(())
    }

    fn center(&self, rect: Rect) -> Result<NormPoint, DesktopError> {
        if !contains(self.outer, rect)
            || !contains(self.meta.bounds, rect)
            || self
                .meta
                .monitors
                .iter()
                .filter(|m| contains(m.bounds, rect))
                .count()
                != 1
        {
            return Err(unavailable());
        }
        let x = rect
            .x
            .checked_add_unsigned(rect.width / 2)
            .ok_or_else(unavailable)?;
        let y = rect
            .y
            .checked_add_unsigned(rect.height / 2)
            .ok_or_else(unavailable)?;
        let point = NormPoint::from_pixel(self.meta.bounds, x, y)?;
        if point.to_pixel(self.meta.bounds)? != (x, y) {
            return Err(unavailable());
        }
        Ok(point)
    }

    fn displays(&self) -> Result<Vec<Screen>, DesktopError> {
        let displays = screens()?;
        if !displays
            .iter()
            .map(Screen::info)
            .eq(self.meta.monitors.iter().cloned())
            || screen::app_coverage(self.meta.bounds, &self.excluded) != AppCoverage::Covered
        {
            return Err(DesktopError::StaleObservation(self.meta.observation_id));
        }
        Ok(displays)
    }

    fn focus(
        &self,
        system: &OwnedCF,
        displays: &[Screen],
        point: Option<CGPoint>,
    ) -> Result<Foreground<OwnedCF>, DesktopError> {
        check_trust().map_err(ax_error)?;
        let (app, focus) = system.foreground().map_err(ax_error)?;
        let window = identity(&focus, !self.excluded.is_empty()).map_err(ax_error)?;
        self.check_window(
            &window,
            screen::front_window(displays, &self.excluded, point, false),
        )?;
        if system.focused_control(&focus).map_err(ax_error)?
            != app.focused_control(&focus).map_err(ax_error)?
        {
            return Err(unavailable());
        }
        Ok(focus)
    }

    fn locate(self, label: &str, deadline: Instant) -> Result<Option<NormPoint>, DesktopError> {
        let _pool = objc::Pool::new();
        let displays = self.displays()?;
        let system = OwnedCF::system().map_err(ax_error)?;
        let focus = self.focus(&system, &displays, None)?;
        let root = Node {
            element: focus.window,
            pid: focus.pid,
            screens: &displays,
        };
        let candidate = unique(root, label, deadline)?;
        let current = self.displays()?;
        let Some(button) = candidate else {
            self.focus(&system, &current, None)?;
            return Ok(None);
        };
        let bounds = button
            .bounds(|| Instant::now() < deadline)
            .ok_or_else(unavailable)?;
        let point = self.center(bounds)?;
        let (x, y) = point.to_pixel(self.meta.bounds)?;
        let display = current
            .iter()
            .find(|s| contains(s.pixels, bounds))
            .ok_or_else(unavailable)?;
        let anchor = display.to_point(x, y);
        let focus = self.focus(&system, &current, Some(anchor))?;
        if button
            .element
            .required_element(c"AXWindow")
            .map_err(ax_error)?
            != focus.window
            || classify(&button, label)? != Match::Exact
            || button.bounds(|| Instant::now() < deadline) != Some(bounds)
            || !enabled_at(&system, &button, anchor)?
        {
            return Err(unavailable());
        }
        check_trust().map_err(ax_error)?;
        Ok(Some(point))
    }
}

fn enabled_at(system: &OwnedCF, button: &Node<'_>, anchor: CGPoint) -> Result<bool, DesktopError> {
    let enabled = button
        .element
        .attribute(c"AXEnabled")
        .map_err(ax_error)?
        .ok_or_else(unavailable)?;
    unsafe {
        if CFGetTypeID(enabled.0) != CFBooleanGetTypeID() || CFBooleanGetValue(enabled.0) == 0 {
            return Ok(false);
        }
        let mut hit = std::ptr::null();
        let status =
            AXUIElementCopyElementAtPosition(system.0, anchor.x as f32, anchor.y as f32, &mut hit);
        if hit.is_null() {
            return Err(unavailable());
        }
        let hit = OwnedCF(hit);
        if status != 0 {
            return Err(unavailable());
        }
        let hit = hit.element().map_err(ax_error)?;
        Ok(hit.pid().map_err(ax_error)? == button.pid && hit == button.element)
    }
}

pub(in crate::desktop::macos) async fn find(
    desktop: &MacDesktop,
    observed: &Observation,
    label: &str,
) -> Result<Option<NormPoint>, DesktopError> {
    if label.trim().is_empty() || label.len() >= 256 || label.contains('\0') {
        return Err(DesktopError::InvalidInput("Invalid AX button label".into()));
    }
    let stale = || DesktopError::StaleObservation(observed.observation_id);
    let meta = desktop.core.metadata().pop().ok_or_else(stale)?;
    let window = desktop.window_identity(observed).ok_or_else(stale)?;
    let outer = desktop
        .window_geometry(meta.observation_id)
        .ok_or_else(stale)?
        .outer_bounds;
    let info = observed.active_window.as_ref().ok_or_else(stale)?;
    if meta.observation_id != observed.observation_id
        || meta.captured_at != observed.captured_at
        || meta.bounds != observed.bounds
        || meta.monitors != observed.monitors
        || window.id != info.id
        || window.app != info.app
        || info.bounds != Some(outer)
    {
        return Err(stale());
    }
    let probe = Probe {
        meta,
        window,
        outer,
        excluded: desktop.exclusions().to_vec(),
    };
    let label = normalized(label);
    let result = semantic::ax::button_query(move |deadline| probe.locate(&label, deadline)).await?;
    if desktop.core.metadata().last().map(|m| m.observation_id) != Some(observed.observation_id) {
        return Err(stale());
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
