//! Destructive proposals are held before any desktop input or native launch.
use super::*;
use crate::desktop::{WindowGeometry, WindowIdentity};

impl ControlConfig {
    /// Apply a more restrictive override before handing the configuration to
    /// the owner. No model update or client envelope can change this floor.
    pub fn restrict_execution_mode(&mut self, proposed: ExecutionMode) {
        if proposed.is_stricter_than(self.execution_mode) {
            self.execution_mode = proposed;
        }
    }
}

pub(super) const INEFFECTIVE_REASON: &str =
    "Paused after three actions without screen or focus progress";

const TOOL_REFUSAL_LIMIT: usize = 3;

#[derive(Default)]
pub(super) struct ToolProgress {
    refusals: u8,
    screens: std::collections::VecDeque<u64>,
    stalled: bool,
}

impl ToolProgress {
    pub fn stalled(&self) -> bool {
        self.stalled
    }

    pub fn check_preflight(
        &mut self,
        origin: &ProposalOrigin,
        tasks: &[crate::context::TaskRecord],
    ) -> bool {
        // Inspect и wait не создают попыток ввода и не прерывают серию отказов.
        self.stalled |= tasks
            .last_chunk::<TOOL_REFUSAL_LIMIT>()
            .is_some_and(|last| {
                last.iter().all(|task| {
                    task.step.origin == *origin
                        && task.effect == Effect::DesktopInput
                        && task.refusal == Some(RefusalCode::PreflightUnavailable)
                })
            });
        self.stalled
    }

    pub fn record(
        &mut self,
        result: &Result<ResultMsg, ControlError>,
        frame: Option<&Observation>,
    ) -> bool {
        if matches!(
            result,
            Err(_)
                | Ok(ResultMsg::Nack { .. }
                    | ResultMsg::Failed(_)
                    | ResultMsg::Block(BlockOutcome::Aborted { .. }))
        ) {
            self.refusals = self.refusals.saturating_add(1);
            self.stalled |= usize::from(self.refusals) >= TOOL_REFUSAL_LIMIT;
        } else {
            self.refusals = 0;
            if let Some(frame) = frame {
                self.visit(xxhash_rust::xxh3::xxh3_64(frame.frame.as_raw()));
            }
        }
        self.stalled
    }

    fn visit(&mut self, screen: u64) {
        // Переключение между одними и теми же окнами меняет каждый кадр, но задача может стоять на месте.
        const WINDOW: usize = 12;
        if self.screens.len() == WINDOW {
            self.screens.pop_front();
        }
        self.screens.push_back(screen);
        if self.screens.len() == WINDOW {
            let mut unique = self.screens.iter().copied().collect::<Vec<_>>();
            unique.sort_unstable();
            unique.dedup();
            self.stalled |= unique.len() <= WINDOW / 2;
        }
    }
}

#[test]
fn repeated_tools_may_return_to_a_list_but_must_make_progress() {
    let mut list = ToolProgress::default();
    for changed in 1..=16 {
        list.visit(0);
        list.visit(changed);
    }
    assert!(!list.stalled());
    let mut cycle = ToolProgress::default();
    for frame in [1, 2, 2, 4, 5, 6, 6, 8, 8, 6, 4] {
        cycle.visit(frame);
        assert!(!cycle.stalled());
    }
    cycle.visit(4);
    assert!(cycle.stalled());
}

#[derive(Default)]
pub(super) struct ProgressGuard {
    ineffective: u8,
    pending: Option<(bool, Observation)>,
}

pub(super) enum ActionProgress {
    Compared(bool),
    AwaitingCapture {
        is_move: bool,
        before: Box<Observation>,
    },
}

impl ProgressGuard {
    pub fn can_defer(&self) -> bool {
        self.ineffective < 2 && self.pending.is_none()
    }

    pub fn awaiting_capture(&self) -> bool {
        self.pending.is_some()
    }

    /// Returns true when this frame settled a deferred action.
    pub fn captured(&mut self, frame: &Observation) -> bool {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, before)| before.observation_id != frame.observation_id)
            && let Some((is_move, before)) = self.pending.take()
        {
            // Only the first two samples may wait for the next capture.
            self.record(ActionProgress::Compared(progressed_for(
                is_move, &before, frame,
            )));
            return true;
        }
        false
    }

    pub fn observe(&mut self, before: &Observation, after: &Observation) {
        if self.ineffective > 0 && progressed(before, after) {
            self.ineffective = 0;
        }
    }

    pub fn record(&mut self, sample: ActionProgress) -> bool {
        let progress = match sample {
            ActionProgress::Compared(value) => value,
            ActionProgress::AwaitingCapture { is_move, before } => {
                self.pending = Some((is_move, *before));
                return false;
            }
        };
        self.ineffective = if progress {
            0
        } else {
            self.ineffective.saturating_add(1)
        };
        self.ineffective >= 3
    }
}

pub(super) fn progressed_for(is_move: bool, before: &Observation, after: &Observation) -> bool {
    if is_move
        && let (Some(prev), Some(next)) = (before.pointer, after.pointer)
        && (prev.point.x - next.point.x).hypot(prev.point.y - next.point.y) > 1e-3
    {
        return true;
    }
    progressed(before, after)
}

pub(super) fn progressed(before: &Observation, after: &Observation) -> bool {
    use crate::frame::{FrameGate, OsDelta, RoiComparison};
    // Skip signature generation only when the scene metadata and pixels agree exactly.
    if before.bounds == after.bounds
        && before.monitors == after.monitors
        && before.active_window == after.active_window
        && before.frame.dimensions() == after.frame.dimensions()
        && (Arc::ptr_eq(&before.frame, &after.frame)
            || before.frame.as_raw() == after.frame.as_raw())
    {
        return false;
    }
    // FrameGate owns the 256x160 signatures. Check actual pixels as well:
    // a caret can change a bin, and a small edit can vanish in its average.
    let mut frames = FrameGate::default();
    frames.observe(before);
    frames.mark_sent(before.observation_id);
    let delta = frames.observe(after);
    delta.os_delta != OsDelta::default()
        || before.monitors != after.monitors
        || matches!(
            frames.compare_roi(before, after, delta.dirty_rect.unwrap_or(before.bounds)),
            RoiComparison::MeaningfulChange
        )
}

const REPEAT_ACTION_LIMIT: usize = 4;
const REPEAT_CLICK_TOLERANCE: f64 = 0.008 + 1e-9;

#[derive(Default)]
pub(super) struct RepeatGuard {
    last: Option<Update>,
    streak: usize,
}

impl RepeatGuard {
    pub(super) fn blocks(&mut self, update: &Update) -> bool {
        if self
            .last
            .as_ref()
            .is_some_and(|last| identical(last, update))
        {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 1;
        }
        self.last = Some(update.clone());
        self.streak >= REPEAT_ACTION_LIMIT
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

fn same_target(a: &Target, b: &Target) -> bool {
    match (a, b) {
        (Target::Point(a), Target::Point(b)) => {
            (a.x - b.x).abs() <= REPEAT_CLICK_TOLERANCE
                && (a.y - b.y).abs() <= REPEAT_CLICK_TOLERANCE
        }
        _ => a == b,
    }
}

fn boundary_click(update: &Update, first: bool) -> Option<(&Target, MouseButton)> {
    match update {
        Update::Ready(Action::Click { target, button, .. }) => Some((target, *button)),
        Update::Block(block) => {
            let mut steps = block.steps().iter().filter(|step| {
                !matches!(
                    step,
                    ActionBlockStep::Move { .. } | ActionBlockStep::Wait { .. }
                )
            });
            let step = if first {
                steps.next()
            } else {
                steps.next_back()
            };
            match step? {
                ActionBlockStep::Click { target, button, .. } => Some((target, *button)),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(crate) fn repeats_click(previous: &Update, next: &Update) -> bool {
    match (boundary_click(previous, false), boundary_click(next, true)) {
        (Some((a, button)), Some((b, other))) => button == other && same_target(a, b),
        _ => false,
    }
}

fn identical(a: &Update, b: &Update) -> bool {
    match (a, b) {
        (
            Update::Ready(Action::Click {
                target: a,
                button: a_button,
                count: a_count,
            }),
            Update::Ready(Action::Click {
                target: b,
                button: b_button,
                count: b_count,
            }),
        ) => a_button == b_button && a_count == b_count && same_target(a, b),
        _ => a == b,
    }
}

/// Local control verbs are never forwarded as remote prompts. Authority for
/// the memory store still comes exclusively from the stamped ingress origin.
pub(super) fn local_command(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let Some(verb) = words.next() else {
        return false;
    };
    match verb
        .trim_start_matches('/')
        .trim_end_matches(':')
        .to_ascii_lowercase()
        .as_str()
    {
        "remember" | "reset_session" | "resetsession" | "reset-session" | "reset_safety" => true,
        "reset" => words
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("session") || s.eq_ignore_ascii_case("safety")),
        "write" | "append" => words
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("memory.md")),
        _ => false,
    }
}

pub(super) fn shell(text: &str) -> bool {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .any(|word| {
            matches!(
                word,
                "rm" | "rmdir"
                    | "del"
                    | "erase"
                    | "shred"
                    | "unlink"
                    | "mkfs"
                    | "dd"
                    | "wipefs"
                    | "truncate"
                    | "chmod"
                    | "chown"
                    | "chgrp"
                    | "setfacl"
                    | "remove-item"
                    | "diskpart"
                    | "icacls"
                    | "revoke"
                    | "grant"
            )
        })
}

pub(super) fn destructive(label: &str) -> bool {
    // These labels are often embedded in unsegmented button text.
    if [
        "删除", "刪除", "移除", "清空", "支付", "付款", "转账", "轉帳", "发送", "發送", "确认",
        "確認", "提交", "覆盖", "覆蓋", "购买", "購買", "授权", "授權", "削除", "送信", "支払",
        "購入", "삭제", "전송", "결제",
    ]
    .iter()
    .any(|word| label.contains(word))
    {
        return true;
    }
    label
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() || matches!(c, '\u{3400}'..='\u{9fff}'))
        .any(|word| {
            matches!(
                word,
                "delete"
                    | "eliminar"
                    | "borrar"
                    | "enviar"
                    | "pagar"
                    | "comprar"
                    | "supprimer"
                    | "effacer"
                    | "envoyer"
                    | "payer"
                    | "acheter"
                    | "löschen"
                    | "senden"
                    | "bezahlen"
                    | "kaufen"
                    | "excluir"
                    | "apagar"
                    | "удалить"
                    | "отправить"
                    | "оплатить"
                    | "очистить"
                    | "купить"
                    | "подтвердить"
                    | "разрешить"
                    | "перевести"
                    | "опубликовать"
                    | "перезаписать"
                    | "remove"
                    | "trash"
                    | "erase"
                    | "send"
                    | "submit"
                    | "purchase"
                    | "buy"
                    | "pay"
                    | "checkout"
                    | "publish"
                    | "grant"
                    | "revoke"
                    | "permissions"
                    | "permission"
                    | "approve"
                    | "allow"
                    | "filedelete"
                    | "externalsend"
                    | "terminalexec"
                    | "exec"
                    | "execute"
                    | "shell"
                    | "terminal"
            )
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    ReadOnly,
    DesktopInput,
    ExternalInput,
    StillExport,
}

impl Effect {
    pub const fn requires_execution_authority(self) -> bool {
        !matches!(self, Self::ReadOnly)
    }

    pub const fn requires_target_preflight(self) -> bool {
        self.is_actuation()
    }

    pub const fn is_actuation(self) -> bool {
        matches!(self, Self::DesktopInput | Self::ExternalInput)
    }
}

pub(super) fn effect(update: &Update) -> Effect {
    match update {
        Update::StillExport => Effect::StillExport,
        Update::SemanticAction { .. } | Update::Block(_) => Effect::DesktopInput,
        Update::Ready(action) => match action {
            Action::Move { .. }
            | Action::Click { .. }
            | Action::Drag { .. }
            | Action::Scroll { .. }
            | Action::Key { .. }
            | Action::Text(_) => Effect::DesktopInput,
            Action::Inspect { .. }
            | Action::Wait(_)
            | Action::Stop
            | Action::Circle { .. }
            | Action::Box { .. }
            | Action::Arrow { .. }
            | Action::Label { .. }
            | Action::Clear => Effect::ReadOnly,
        },
        Update::Begin(_) | Update::Delta(_) | Update::Cancelled(_) | Update::SceneDelta { .. } => {
            Effect::ReadOnly
        }
    }
}

pub(super) fn single_backspace(update: &Update) -> bool {
    matches!(update, Update::Ready(Action::Key { chord }) if matches!(chord.as_slice(), [key] if key.eq_ignore_ascii_case("backspace")))
}

fn printable(key: &str) -> bool {
    key.eq_ignore_ascii_case("space")
        || (key.chars().count() == 1 && !key.starts_with(char::is_control))
}

fn command_modifier(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "cmd" | "command" | "meta" | "super" | "win"
    )
}

pub(super) fn protected_entry(update: &Update) -> bool {
    match update {
        Update::Ready(Action::Text(_)) => true,
        Update::SemanticAction { intent, .. } => intent.eq_ignore_ascii_case("clipboard_paste"),
        Update::Ready(Action::Key { chord }) => {
            let command = chord
                .iter()
                .position(|key| command_modifier(key))
                .unwrap_or(chord.len());
            (chord.iter().any(|k| k.eq_ignore_ascii_case("shift"))
                && chord.iter().any(|k| k.eq_ignore_ascii_case("insert")))
                || chord[..command].iter().any(|key| printable(key))
                || chord[command..]
                    .iter()
                    .any(|key| key.eq_ignore_ascii_case("v"))
        }
        _ => false,
    }
}

pub(super) fn editable(observation: &Observation) -> bool {
    observation
        .active_window
        .as_ref()
        .and_then(|window| window.editable)
        == Some(true)
}

fn has_control_key(text: &str) -> bool {
    text.contains(['\r', '\n', '\x08', '\x7f'])
}

pub(super) fn requires_review(update: &Update) -> bool {
    match update {
        Update::Ready(Action::Key { chord }) => {
            let chord = chord.join("+").to_ascii_lowercase();
            let keys = chord
                .split(['+', ' '])
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            let command = keys.iter().any(|key| {
                matches!(
                    *key,
                    "ctrl" | "control" | "cmd" | "meta" | "command" | "super" | "win"
                )
            });
            keys.iter().any(|key| {
                matches!(
                    *key,
                    "delete" | "del" | "backspace" | "enter" | "return" | "kp_enter"
                ) || (command && matches!(*key, "w" | "q"))
                    || (keys.contains(&"alt") && *key == "f4")
            })
        }
        Update::Ready(Action::Text(text)) => shell(text) || has_control_key(text),
        Update::Ready(
            Action::Click {
                target: Target::Query(label),
                ..
            }
            | Action::Drag {
                to: Target::Query(label),
                ..
            },
        ) => destructive(label),
        Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } => {
            destructive(intent)
                || shell(intent)
                || shell(target)
                || destructive(target)
                || destructive(expected_effect)
                || (intent.eq_ignore_ascii_case("clipboard_paste") && has_control_key(target))
        }
        Update::Block(block) => block
            .steps()
            .iter()
            .any(|step| requires_review(&Update::Ready(step.clone().into()))),
        _ => false,
    }
}

pub(super) fn summary(update: &Update) -> String {
    let detail = match update {
        Update::Block(block) => format!("Run {} steps", block.steps().len()),
        Update::Ready(Action::Key { chord }) => chord.join("+"),
        Update::Ready(Action::Wait(delay)) => format!("Wait {} ms", delay.as_millis()),
        Update::Ready(Action::Text(text)) => format!("Type {text}"),
        Update::Ready(Action::Click {
            target: Target::Query(label),
            ..
        }) => format!("Click {label}"),
        Update::Ready(Action::Drag {
            to: Target::Query(label),
            ..
        }) => format!("Drag to {label}"),
        Update::SemanticAction {
            expected_effect, ..
        } if destructive(expected_effect) => expected_effect.clone(),
        Update::SemanticAction { intent, target, .. } => format!("{intent} {target}"),
        _ => crate::ui_copy::STATUS_REVIEWING.to_owned(),
    };
    detail.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn details(
    update: &Update,
    application: Option<String>,
) -> Arc<crate::overlay::ReviewDetails> {
    use crate::overlay::{ReviewAction, ReviewDetails};
    if application.is_some() && protected_entry(update) {
        // Show the operation and its extent without echoing private input.
        let action = match update {
            Update::Ready(Action::Text(text)) => ReviewAction::Text {
                characters: text.chars().count(),
            },
            Update::SemanticAction { target, .. } => ReviewAction::Paste {
                characters: (!target.is_empty()).then(|| target.chars().count()),
            },
            Update::Ready(Action::Key { chord }) if chord.iter().all(|key| printable(key)) => {
                ReviewAction::Text {
                    characters: chord.len(),
                }
            }
            Update::Ready(Action::Key { chord }) => {
                let mut chord = chord.clone();
                for key in chord.iter_mut().take_while(|key| !command_modifier(key)) {
                    if printable(key) {
                        *key = "*".into();
                    }
                }
                ReviewAction::Key { chord }
            }
            _ => unreachable!("only protected entry can have an unknown focus"),
        };
        return Arc::new(ReviewDetails {
            action,
            target: None,
            application,
            display: None,
            effect: None,
        });
    }
    let target_text = |t: &Target| match t {
        Target::Node(id) => Some(format!("#{id}")),
        Target::Query(q) => Some(q.trim().to_owned()).filter(|s| !s.is_empty()),
        Target::Point(p) => Some(format!("{:.0}%, {:.0}%", p.x * 100., p.y * 100.)),
    };
    let d = match update {
        Update::StillExport => ReviewDetails {
            action: ReviewAction::StillExport,
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::Block(block) => ReviewDetails {
            action: ReviewAction::Block {
                steps: block.steps().len(),
            },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Move { target }) => ReviewDetails {
            action: ReviewAction::Move,
            target: target_text(target),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Click {
            target,
            button,
            count,
        }) => ReviewDetails {
            action: ReviewAction::Click {
                button: *button,
                count: *count,
            },
            target: target_text(target),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Drag { from, to }) => ReviewDetails {
            action: ReviewAction::Drag,
            target: target_text(from)
                .zip(target_text(to))
                .map(|(a, b)| format!("{a} -> {b}")),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Scroll { target, delta }) => ReviewDetails {
            action: ReviewAction::Scroll { delta: *delta },
            target: target_text(target),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Key { chord }) => ReviewDetails {
            action: ReviewAction::Key {
                chord: chord.clone(),
            },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Text(text)) => ReviewDetails {
            action: ReviewAction::Text {
                characters: text.chars().count(),
            },
            target: Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty()),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Wait(delay)) => ReviewDetails {
            action: ReviewAction::Wait {
                ms: delay.as_millis() as u64,
            },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } => {
            let action = match intent.to_ascii_lowercase().as_str() {
                "clipboard_paste" | "paste" => ReviewAction::Paste { characters: None },
                "launch_app" | "launch" => ReviewAction::LaunchApp,
                "open_url" => ReviewAction::OpenUrl,
                "focus_window" | "focus" => ReviewAction::FocusWindow,
                _ => ReviewAction::Click {
                    button: crate::desktop::MouseButton::Left,
                    count: 1,
                },
            };
            ReviewDetails {
                application: if action == ReviewAction::LaunchApp {
                    application
                } else {
                    None
                },
                action,
                target: Some(target.trim().to_owned()).filter(|s| !s.is_empty()),
                display: None,
                effect: Some(expected_effect.trim().to_owned()).filter(|s| !s.is_empty()),
            }
        }
        _ => ReviewDetails {
            action: ReviewAction::Click {
                button: crate::desktop::MouseButton::Left,
                count: 1,
            },
            target: Some(summary(update)),
            application: None,
            display: None,
            effect: None,
        },
    };
    std::sync::Arc::new(d)
}

pub(super) fn on_display(
    action: &ResolvedAction,
    monitors: &[crate::desktop::MonitorInfo],
) -> bool {
    let inside = |(x, y)| {
        action.bounds.contains(x, y)
            && (monitors.is_empty() || monitors.iter().any(|m| m.bounds.contains(x, y)))
    };
    match action.step {
        ResolvedStep::Click { target, .. }
        | ResolvedStep::Scroll { target, .. }
        | ResolvedStep::Move(target) => inside(target.point),
        ResolvedStep::Drag { from, to } => inside(from.point) && inside(to.point),
        _ => true,
    }
}

fn display_scale(frame: &Observation, roi: Rect) -> Option<f64> {
    let right = roi.x.checked_add_unsigned(roi.width.checked_sub(1)?)?;
    let bottom = roi.y.checked_add_unsigned(roi.height.checked_sub(1)?)?;
    frame
        .monitors
        .iter()
        .find(|m| m.bounds.contains(roi.x, roi.y) && m.bounds.contains(right, bottom))
        .map(|m| m.scale_factor)
}

// FrameGate identifies a single stroke but doesn't expose its extent. Keep
// the two-pixel limit unless the whole stroke belongs to one native 2x display.
fn caret_fits(before: &Observation, after: &Observation, roi: Rect, allow_retina: bool) -> bool {
    let bounds = before.bounds;
    let native = allow_retina && before.frame.dimensions() == (bounds.width, bounds.height);
    if native && display_scale(before, roi) == Some(2.0) {
        return true;
    }
    let Some((x, y, width, height)) = crate::frame::frame_roi(before, roi) else {
        return false;
    };
    let (mut left, mut top, mut right, mut bottom) = (x + width, y + height, x, y);
    for row in y..y + height {
        for col in x..x + width {
            let a = before.frame.get_pixel(col, row);
            let b = after.frame.get_pixel(col, row);
            if (0..3).any(|c| a[c].abs_diff(b[c]) > 3) {
                left = left.min(col);
                top = top.min(row);
                right = right.max(col);
                bottom = row;
            }
        }
    }
    if right - left < 2 {
        return true;
    }
    let (Some(x), Some(y)) = (
        bounds.x.checked_add_unsigned(left),
        bounds.y.checked_add_unsigned(top),
    ) else {
        return false;
    };
    native
        && display_scale(
            before,
            Rect {
                x,
                y,
                width: right - left + 1,
                height: bottom - top + 1,
            },
        ) == Some(2.0)
}

// A maximized Windows window can extend past the monitor by its invisible
// resize border. Only use the visible frame if both captures agree on it.
fn visible_enter_frame(
    before: &Observation,
    after: &Observation,
    evidence: impl Fn(&Observation) -> Option<(WindowIdentity, WindowGeometry)>,
) -> Option<Rect> {
    let window = before.active_window.as_ref()?;
    let (identity, geometry) = evidence(before)?;
    if identity.id.trim().is_empty()
        || identity.id != window.id
        || identity.app != window.app
        || geometry.outer_bounds != window.bounds?
        || evidence(after)? != (identity, geometry)
    {
        return None;
    }
    let visible = geometry.visible_frame_bounds?;
    let right = visible
        .x
        .checked_add_unsigned(visible.width.checked_sub(1)?)?;
    let bottom = visible
        .y
        .checked_add_unsigned(visible.height.checked_sub(1)?)?;
    let contains = |r: Rect| r.contains(visible.x, visible.y) && r.contains(right, bottom);
    if !contains(geometry.outer_bounds) {
        return None;
    }
    let mut displays = before.monitors.iter().filter(|m| contains(m.bounds));
    displays.next()?;
    if displays.next().is_some() {
        return None;
    }
    crate::frame::frame_roi(before, visible)?;
    Some(visible)
}

// The human pointer can move independently of the target during confirmation.
pub(super) fn recheck(
    before: &Observation,
    after: &Observation,
    pin: &ResolvedAction,
    evidence: impl Fn(&Observation) -> Option<(WindowIdentity, WindowGeometry)>,
) -> Result<(), ReviewRejection> {
    use crate::frame::{FrameGate, RoiComparison};
    if before.bounds != after.bounds
        || before.bounds != pin.bounds
        || before.monitors != after.monitors
        || before.frame.dimensions() != after.frame.dimensions()
        || !on_display(pin, &after.monitors)
    {
        return Err(ReviewRejection::DisplayChanged);
    }
    if before.active_window != after.active_window {
        return Err(ReviewRejection::FocusChanged);
    }
    // A passive sample or a collapsed raster cannot establish the reviewed
    // location, even if both buffers are byte-for-byte equal.
    let (width, height) = before.frame.dimensions();
    if pin.observation_id != before.observation_id
        || before.observation_id == 0
        || after.observation_id == 0
        || width < before.bounds.width.min(2)
        || height < before.bounds.height.min(2)
    {
        return Err(ReviewRejection::EvidenceUnavailable);
    }
    if before.frame == after.frame {
        return Ok(());
    }
    // A stroke over a pin could be a changed glyph. Check each endpoint
    // independently, even when its box coincides with the focused window.
    let frames = FrameGate::default();
    let check_target = |target: ResolvedTarget| {
        let roi = target
            .bounds
            .or_else(|| motion::target_roi(before.bounds, target, None))
            .ok_or(ReviewRejection::EvidenceUnavailable)?;
        match frames.compare_roi(before, after, roi) {
            RoiComparison::Unchanged => Ok(()),
            RoiComparison::Inconclusive => Err(ReviewRejection::EvidenceUnavailable),
            _ => Err(ReviewRejection::TargetChanged),
        }
    };
    let plain_enter = match &pin.step {
        ResolvedStep::Key { chord } => matches!(chord.as_slice(), [key]
            if matches!(key.to_ascii_lowercase().as_str(), "enter" | "return" | "kp_enter")),
        _ => false,
    };
    let allow_retina = match &pin.step {
        ResolvedStep::Move(target)
        | ResolvedStep::Click { target, .. }
        | ResolvedStep::Scroll { target, .. } => {
            check_target(*target)?;
            true
        }
        ResolvedStep::Drag { from, to } => {
            check_target(*from)?;
            check_target(*to)?;
            true
        }
        // Without a spatial pin, the wider caret exception is specific to
        // plain Enter. It must not extend to destructive key combinations.
        _ => plain_enter,
    };
    // Quartz projects a spanning window using one display's scale, which
    // can omit content on the far side. Use the full capture when uncertain.
    let roi = before
        .active_window
        .as_ref()
        .and_then(|w| w.bounds)
        .filter(|r| {
            display_scale(before, *r).is_some() && crate::frame::frame_roi(before, *r).is_some()
        })
        .or_else(|| {
            if plain_enter {
                visible_enter_frame(before, after, evidence)
            } else {
                None
            }
        })
        .unwrap_or(before.bounds);
    match frames.compare_roi(before, after, roi) {
        RoiComparison::Unchanged => Ok(()),
        RoiComparison::CursorFlickerOnly if caret_fits(before, after, roi, allow_retina) => Ok(()),
        RoiComparison::Inconclusive => Err(ReviewRejection::EvidenceUnavailable),
        _ => Err(ReviewRejection::TargetChanged),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authority_and_target_requirements_are_distinct() {
        assert!(!CommandOrigin::Companion.can_remember());
        for (effect, authority, input) in [
            (Effect::ReadOnly, false, false),
            (Effect::DesktopInput, true, true),
            (Effect::ExternalInput, true, true),
            (Effect::StillExport, true, false),
        ] {
            assert_eq!(effect.requires_execution_authority(), authority);
            assert_eq!(effect.requires_target_preflight(), input);
            assert_eq!(effect.is_actuation(), input);
        }
    }

    fn obs_with(frame: image::RgbaImage) -> Observation {
        Observation {
            observation_id: 1,
            captured_at: Instant::now(),
            bounds: Rect {
                x: 0,
                y: 0,
                width: frame.width(),
                height: frame.height(),
            },
            frame: Arc::new(frame),
            monitors: vec![],
            active_window: None,
            pointer: None,
        }
    }

    #[test]
    fn recheck_ignores_isolated_vertical_caret_blink_but_blocks_other_edits() {
        let base = image::RgbaImage::from_pixel(64, 48, image::Rgba([10, 10, 10, 255]));
        let before = obs_with(base.clone());

        let pin = ResolvedAction {
            observation_id: before.observation_id,
            bounds: before.bounds,
            step: ResolvedStep::Text("x".into()),
        };
        let mut caret = base.clone();
        for y in 10..26 {
            caret.put_pixel(20, y, image::Rgba([240, 240, 240, 255]));
        }
        assert_eq!(recheck(&before, &obs_with(caret), &pin, |_| None), Ok(()));

        let mut dot = base.clone();
        dot.put_pixel(20, 10, image::Rgba([240, 240, 240, 255]));
        assert!(matches!(
            recheck(&before, &obs_with(dot), &pin, |_| None),
            Err(ReviewRejection::TargetChanged)
        ));

        let mut wide = base;
        for y in 10..26 {
            for x in 20..23 {
                wide.put_pixel(x, y, image::Rgba([240, 240, 240, 255]));
            }
        }
        assert!(matches!(
            recheck(&before, &obs_with(wide), &pin, |_| None),
            Err(ReviewRejection::TargetChanged)
        ));
    }

    fn maximized() -> (Observation, Observation, ResolvedAction, WindowGeometry) {
        use crate::desktop::{MonitorInfo, WindowInfo};

        let mut before = obs_with(image::RgbaImage::new(128, 64));
        let visible = Rect {
            width: 64,
            height: 56,
            ..before.bounds
        };
        let outer = Rect {
            x: -8,
            y: -8,
            width: 80,
            height: 72,
        };
        for x in [0, 64] {
            before.monitors.push(MonitorInfo {
                id: x.to_string(),
                bounds: Rect {
                    x,
                    width: 64,
                    ..before.bounds
                },
                scale_factor: 1.0,
                primary: x == 0,
                work_area: None,
            });
        }
        before.active_window = Some(WindowInfo {
            id: "editor".into(),
            title: String::new(),
            app: None,
            editable: Some(true),
            bounds: Some(outer),
        });
        let pin = ResolvedAction {
            observation_id: before.observation_id,
            bounds: before.bounds,
            step: ResolvedStep::Key {
                chord: vec!["Enter".into()],
            },
        };
        let geometry = WindowGeometry {
            outer_bounds: outer,
            visible_frame_bounds: Some(visible),
        };
        let mut after = before.clone();
        after.observation_id = 2;
        Arc::make_mut(&mut after.frame).put_pixel(100, 10, image::Rgba([255; 4]));
        (before, after, pin, geometry)
    }

    fn foreground(frame: &Observation) -> WindowIdentity {
        WindowIdentity::from(frame.active_window.as_ref().unwrap())
    }

    #[test]
    fn maximized_enter_checks_the_visible_frame_at_both_captures() {
        let (before, mut after, pin, geometry) = maximized();
        let evidence = |frame: &Observation| Some((foreground(frame), geometry));
        assert_eq!(recheck(&before, &after, &pin, evidence), Ok(()));
        after.observation_id = 3;
        Arc::make_mut(&mut after.frame).put_pixel(63, 55, image::Rgba([255; 4]));
        assert!(matches!(
            recheck(&before, &after, &pin, evidence),
            Err(ReviewRejection::TargetChanged)
        ));
    }

    #[test]
    fn maximized_enter_requires_matching_observation_evidence() {
        let (before, after, pin, geometry) = maximized();
        let original = (foreground(&before), geometry);
        let mut changed = original.clone();
        changed.1.visible_frame_bounds.as_mut().unwrap().height -= 1;
        let mut reused = original.clone();
        reused.0.process_id = Some(42);
        let mut stale = original.clone();
        stale.1.outer_bounds.x += 1;
        for other in [None, Some(changed), Some(reused), Some(stale)] {
            let result = recheck(&before, &after, &pin, |frame| {
                if frame.observation_id == before.observation_id {
                    Some(original.clone())
                } else {
                    other.clone()
                }
            });
            assert!(matches!(result, Err(ReviewRejection::TargetChanged)));
        }
    }

    #[test]
    fn maximized_enter_rejects_missing_empty_or_spanning_frames() {
        let (before, after, pin, mut geometry) = maximized();
        let visible = geometry.visible_frame_bounds.unwrap();
        for width in [None, Some(0), Some(65)] {
            geometry.visible_frame_bounds = width.map(|width| Rect { width, ..visible });
            let result = recheck(&before, &after, &pin, |f| Some((foreground(f), geometry)));
            assert!(matches!(result, Err(ReviewRejection::TargetChanged)));
        }
    }

    #[test]
    fn maximized_enter_requires_the_entire_frame_inside_the_capture() {
        let (mut before, mut after, mut pin, geometry) = maximized();
        before.bounds.x = 1;
        after.bounds = before.bounds;
        pin.bounds = before.bounds;
        let result = recheck(&before, &after, &pin, |f| Some((foreground(f), geometry)));
        assert!(matches!(result, Err(ReviewRejection::TargetChanged)));
    }

    #[test]
    fn maximized_enter_does_not_narrow_modified_keys_or_text() {
        let (before, after, mut pin, geometry) = maximized();
        for step in [
            ResolvedStep::Key {
                chord: vec!["Ctrl".into(), "Enter".into()],
            },
            ResolvedStep::Text("x".into()),
        ] {
            pin.step = step;
            let result = recheck(&before, &after, &pin, |f| Some((foreground(f), geometry)));
            assert!(matches!(result, Err(ReviewRejection::TargetChanged)));
        }
    }

    #[test]
    fn identical_pixels_do_not_hide_focus_or_display_changes() {
        let (before, _, _, _) = maximized();
        let mut after = before.clone();
        after.observation_id += 1;
        assert!(!progressed(&before, &after));
        after.frame = Arc::new((*before.frame).clone());
        assert!(!progressed(&before, &after));
        after.active_window.as_mut().unwrap().id = "other".into();
        assert!(progressed(&before, &after));
        after.active_window = before.active_window.clone();
        after.monitors[0].scale_factor = 2.0;
        assert!(progressed(&before, &after));
        after.monitors = before.monitors.clone();
        after.frame = Arc::new(image::RgbaImage::new(64, 128));
        assert!(progressed(&before, &after));
    }

    #[test]
    fn progress_counts_a_dot_edit_but_not_a_caret_blink() {
        // The progress guard trusts compare_roi: a 4x4 dot appearing is real
        // progress, a blinking caret is not, and a disconnected glyph edit
        // (dot over stem, like a typed i) is progress too.
        let base = image::RgbaImage::from_pixel(200, 200, image::Rgba([10, 10, 10, 255]));
        let before = obs_with(base.clone());
        let paint = |blocks: &[(u32, u32, u32, u32)]| {
            let mut frame = base.clone();
            for &(x, y, w, h) in blocks {
                for row in y..y + h {
                    for col in x..x + w {
                        frame.put_pixel(col, row, image::Rgba([240, 240, 240, 255]));
                    }
                }
            }
            obs_with(frame)
        };
        assert!(progressed(&before, &paint(&[(50, 40, 4, 4)])));
        assert!(progressed(
            &before,
            &paint(&[(50, 40, 2, 2), (50, 44, 2, 10)])
        ));
        assert!(!progressed(&before, &paint(&[(50, 40, 2, 16)])));
    }

    fn click(x: f64, y: f64, button: MouseButton, count: u8) -> Update {
        Update::Ready(Action::Click {
            target: Target::Point(NormPoint { x, y }),
            button,
            count,
        })
    }

    #[test]
    fn a_repeated_click_can_change_count_or_cross_a_block_boundary() {
        let prior = click(0.5, 0.3, MouseButton::Left, 1);
        let nearby = click(0.505, 0.301, MouseButton::Left, 2);
        let step = ActionBlockStep::Click {
            target: Target::Point(NormPoint { x: 0.5, y: 0.3 }),
            button: MouseButton::Left,
            count: 1,
        };
        let block = |steps| Update::Block(ActionBlock::new(steps).unwrap());
        let wait_and_click = block(vec![ActionBlockStep::Wait { ms: 100 }, step.clone()]);
        let click_and_type = block(vec![step, ActionBlockStep::TypeText { text: "ok".into() }]);
        assert!(repeats_click(&prior, &nearby));
        assert!(repeats_click(&nearby, &wait_and_click));
        assert!(repeats_click(&wait_and_click, &click_and_type));
        assert!(!repeats_click(&click_and_type, &prior));
        assert!(!repeats_click(
            &prior,
            &click(0.509, 0.3, MouseButton::Left, 1)
        ));
        assert!(!repeats_click(
            &prior,
            &click(0.5, 0.3, MouseButton::Right, 1)
        ));
    }

    #[test]
    fn neighboring_point_clicks_keep_the_streak_even_after_a_block() {
        let mut guard = RepeatGuard::default();
        for step in 0..5 {
            let offset = f64::from(step) * 0.004;
            let update = click(0.25 + offset, 0.5 - offset, MouseButton::Left, 1);
            assert_eq!(guard.blocks(&update), step >= 3);
        }

        let mut boundary = RepeatGuard::default();
        for step in 0..4 {
            let x = if step < 3 { 0.25 } else { 0.258 };
            assert_eq!(
                boundary.blocks(&click(x, 0.5, MouseButton::Left, 1)),
                step == 3
            );
        }
    }

    #[test]
    fn either_axis_button_or_count_can_break_a_point_click_streak() {
        let original = click(0.25, 0.5, MouseButton::Left, 1);
        for different in [
            click(0.259, 0.5, MouseButton::Left, 1),
            click(0.25, 0.509, MouseButton::Left, 1),
            click(0.25, 0.5, MouseButton::Right, 1),
            click(0.25, 0.5, MouseButton::Left, 2),
        ] {
            let mut guard = RepeatGuard::default();
            for _ in 0..3 {
                assert!(!guard.blocks(&original));
            }
            assert!(!guard.blocks(&different));
            assert!(!guard.blocks(&original));
        }
    }
}
