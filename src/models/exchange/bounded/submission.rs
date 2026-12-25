use crate::control::{
    Action, ActionBlockStep, BlockOutcome, Evidence, ResultMsg, Update, repeats_click,
};
use crate::models::{ModelError, Verdict};
use std::{collections::VecDeque, sync::Arc};

const REMEMBER_SUBMISSIONS: usize = 16;
const REMEMBER_CLICKS: usize = 16;

type ScreenClick = (u128, Arc<Update>);

fn paste(chord: &[String]) -> bool {
    let has = |s: &str| chord.iter().any(|key| key.eq_ignore_ascii_case(s));
    (has("insert") && has("shift"))
        || (has("v")
            && ["ctrl", "control", "cmd", "command", "meta", "super", "win"]
                .iter()
                .any(|s| has(s)))
}

fn requires_field(action: &Action) -> bool {
    match action {
        Action::Text(_) => true,
        Action::Key { chord } => {
            paste(chord)
                || chord.iter().any(|k| {
                    ["enter", "return", "space", " "]
                        .iter()
                        .any(|s| k.eq_ignore_ascii_case(s))
                        || (chord.len() == 1 && k.chars().count() == 1)
                })
        }
        _ => false,
    }
}

#[derive(Clone, Default)]
struct Entry {
    window: Option<u64>,
    typed: Option<u128>,
    submitted: VecDeque<(u128, Arc<Update>)>,
    clicks: VecDeque<ScreenClick>,
    needs_field: bool,
}

impl Entry {
    fn input(&mut self, text: &str) {
        self.typed = Some(xxhash_rust::xxh3::xxh3_128_with_seed(
            text.as_bytes(),
            self.window.unwrap_or_default(),
        ));
    }

    fn screen_click(
        &self,
        image: Option<&str>,
        update: &Update,
    ) -> Result<Option<ScreenClick>, ModelError> {
        let Some(image) = image else { return Ok(None) };
        let click = match update {
            Update::Ready(Action::Click { .. }) => update.clone(),
            Update::Block(block) => match block
                .steps()
                .iter()
                .find(|step| {
                    !matches!(
                        step,
                        ActionBlockStep::Move { .. } | ActionBlockStep::Wait { .. }
                    )
                })
                .cloned()
                .map(Action::from)
            {
                Some(click @ Action::Click { .. }) => Update::Ready(click),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let screen = xxhash_rust::xxh3::xxh3_128_with_seed(
            image.as_bytes(),
            self.window.unwrap_or_default(),
        );
        // После двух других экранов прежняя точка на прежнем кадре может начать цикл заново.
        let mut other = None;
        let mut distinct = false;
        for (prior, previous) in self.clicks.iter().rev() {
            if *prior == screen {
                if distinct && repeats_click(previous, &click) {
                    return Err(ModelError::NoProgress);
                }
            } else {
                distinct |= other.is_some_and(|id| id != *prior);
                other = Some(*prior);
            }
        }
        Ok(Some((screen, Arc::new(click))))
    }

    fn action(&mut self, action: &Action) -> Result<bool, ModelError> {
        if self.needs_field && requires_field(action) {
            return Err(ModelError::NoProgress);
        }
        match action {
            Action::Text(text) => {
                self.input(text);
                return Ok(false);
            }
            Action::Key { chord } if paste(chord) => {
                self.input("");
                return Ok(false);
            }
            Action::Move { .. } | Action::Wait(_) => return Ok(false),
            Action::Inspect { .. } => {
                self.needs_field = false;
                return Ok(false);
            }
            Action::Click { .. } => self.needs_field = false,
            Action::Key { chord } if chord.len() == 1 => {
                let name = &chord[0];
                if !name.eq_ignore_ascii_case("enter") && !name.eq_ignore_ascii_case("return") {
                    if name.eq_ignore_ascii_case("tab") {
                        self.needs_field = false;
                    }
                    self.typed = None;
                    return Ok(false);
                }
            }
            _ => {
                self.typed = None;
                return Ok(false);
            }
        }
        let Some(value) = self.typed.take() else {
            return Ok(false);
        };
        let next = Update::Ready(action.clone());
        if self.submitted.iter().any(|(prior, previous)| {
            value == *prior
                && (repeats_click(previous, &next)
                    || matches!(
                        (previous.as_ref(), action),
                        (Update::Ready(Action::Key { .. }), Action::Key { .. })
                    ))
        }) {
            return Err(ModelError::NoProgress);
        }
        if self.submitted.len() == REMEMBER_SUBMISSIONS {
            self.submitted.pop_front();
        }
        self.submitted.push_back((value, Arc::new(next)));
        self.needs_field = true;
        Ok(true)
    }
}

#[derive(Default)]
pub(super) struct Guard {
    current: Entry,
    pending: Option<Proposal>,
    require_observation: bool,
}

struct Proposal {
    next: Entry,
    submitted: bool,
    click: Option<ScreenClick>,
    inspect: bool,
}

impl Guard {
    pub(super) fn needs_field(&self) -> bool {
        self.current.needs_field
    }

    pub(super) fn observe(&mut self, id: Option<&str>, editable: Option<bool>) {
        if let Some(id) = id.filter(|s| !s.is_empty()) {
            let window = xxhash_rust::xxh3::xxh3_64(id.as_bytes());
            if self
                .current
                .window
                .replace(window)
                .is_some_and(|prev| prev != window)
            {
                self.current.typed = None;
                self.current.needs_field = false;
            }
        }
        if editable == Some(true) || (self.require_observation && editable.is_none()) {
            self.current.needs_field = false;
        }
        self.require_observation = false;
    }

    pub(super) fn blocks_input(&self, updates: &[Update]) -> bool {
        self.needs_field()
            && updates.iter().any(|u| match u {
                Update::Ready(action) => requires_field(action),
                Update::Block(_) => true,
                Update::SemanticAction { intent, .. } => {
                    intent.eq_ignore_ascii_case("clipboard_paste")
                }
                _ => false,
            })
    }

    pub(super) fn stage(
        &mut self,
        updates: &[Update],
        image: Option<&str>,
    ) -> Result<(), ModelError> {
        let [update] = updates else { return Ok(()) };
        if self.blocks_input(updates) {
            return Err(ModelError::NoProgress);
        }
        self.require_observation = false;
        let click = self.current.screen_click(image, update)?;
        let mut next = self.current.clone();
        let submitted = match update {
            Update::Ready(action) => next.action(action)?,
            Update::Block(block) => {
                let mut sent = false;
                for step in block.steps() {
                    sent |= next.action(&step.clone().into())?;
                }
                sent
            }
            Update::SemanticAction { intent, target, .. }
                if intent.eq_ignore_ascii_case("clipboard_paste") =>
            {
                next.input(target);
                false
            }
            _ => false,
        };
        self.pending = Some(Proposal {
            next,
            submitted,
            click,
            inspect: matches!(update, Update::Ready(Action::Inspect { .. })),
        });
        Ok(())
    }

    pub(super) fn settle(&mut self, result: &ResultMsg) -> bool {
        let Some(Proposal {
            mut next,
            submitted,
            click,
            inspect,
        }) = self.pending.take()
        else {
            return false;
        };
        if !matches!(
            result,
            ResultMsg::Executed { .. }
                | ResultMsg::Verified(_)
                | ResultMsg::AppliedUnverified { .. }
                | ResultMsg::Block(BlockOutcome::Completed { .. })
        ) {
            return false;
        }
        let confirmed = matches!(
            result,
            ResultMsg::Verified(Evidence {
                verdict: Verdict::Confirmed { .. },
                ..
            }) | ResultMsg::Block(BlockOutcome::Completed { .. })
        );
        if self.current.needs_field && !next.needs_field && (inspect || !confirmed) {
            next.needs_field = true;
            self.require_observation = confirmed || matches!(result, ResultMsg::Executed { .. });
        }
        if let Some(click) = click
            && confirmed
        {
            if next.clicks.len() == REMEMBER_CLICKS {
                next.clicks.pop_front();
            }
            next.clicks.push_back(click);
        }
        self.current = next;
        submitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        control::ActionBlock,
        desktop::{MouseButton, NormPoint},
        models::Target,
    };

    fn click(x: f64) -> Action {
        Action::Click {
            target: Target::Point(NormPoint { x, y: 0.4 }),
            button: MouseButton::Left,
            count: 1,
        }
    }

    fn apply(guard: &mut Guard, action: Action) -> Result<bool, ModelError> {
        guard.stage(&[Update::Ready(action)], None)?;
        Ok(guard.settle(&ResultMsg::Verified(Evidence {
            observation_id: 1,
            verdict: Verdict::Confirmed {
                reason: "Region changed".into(),
            },
            elapsed: std::time::Duration::ZERO,
        })))
    }

    #[test]
    fn a_new_command_can_request_the_same_submission() {
        let mut history = super::super::Transcript::default();
        for _ in 0..2 {
            apply(&mut history.submission, Action::Text("UT482".into())).unwrap();
            assert!(apply(&mut history.submission, click(0.66)).unwrap());
            history.commit();
        }
    }

    #[test]
    fn clears_do_not_allow_resubmission_but_different_values_and_controls_do() {
        let mut guard = Guard::default();
        let value = Action::Text("UT482".into());
        assert!(!apply(&mut guard, value.clone()).unwrap());
        assert!(apply(&mut guard, click(0.66)).unwrap());
        assert!(!apply(&mut guard, click(0.4)).unwrap());
        apply(
            &mut guard,
            Action::Key {
                chord: vec!["Ctrl".into(), "A".into()],
            },
        )
        .unwrap();
        apply(&mut guard, value).unwrap();
        assert!(matches!(
            apply(&mut guard, click(0.664)),
            Err(ModelError::NoProgress)
        ));
        assert!(apply(&mut guard, click(0.751)).unwrap());
        apply(&mut guard, click(0.25)).unwrap();
        apply(&mut guard, Action::Text("SU743".into())).unwrap();
        assert!(apply(&mut guard, click(0.751)).unwrap());
    }

    #[test]
    fn another_pair_does_not_evict_the_first_submission() {
        let mut guard = Guard::default();
        apply(&mut guard, Action::Text("Маяк".into())).unwrap();
        assert!(apply(&mut guard, click(0.71)).unwrap());
        apply(&mut guard, click(0.1)).unwrap();
        apply(&mut guard, Action::Text("Другой текст".into())).unwrap();
        assert!(apply(&mut guard, click(0.49)).unwrap());
        apply(&mut guard, click(0.2)).unwrap();
        apply(&mut guard, Action::Text("Маяк".into())).unwrap();
        assert!(matches!(
            apply(&mut guard, click(0.711)),
            Err(ModelError::NoProgress)
        ));
    }

    #[test]
    fn require_a_field_after_possible_submission_until_a_real_inspection_or_focus() {
        let mut guard = Guard::default();
        let text = Update::Ready(Action::Text("Готово".into()));
        let block = Update::Block(
            ActionBlock::new(vec![ActionBlockStep::TypeText {
                text: "Готово".into(),
            }])
            .unwrap(),
        );
        let inspect = Action::Inspect { target: None };
        apply(&mut guard, Action::Text("Маяк".into())).unwrap();
        apply(&mut guard, click(0.71)).unwrap();
        assert!(guard.blocks_input(&[block]));
        apply(
            &mut guard,
            Action::Wait(std::time::Duration::from_millis(100)),
        )
        .unwrap();
        guard
            .stage(&[Update::Ready(inspect.clone())], None)
            .unwrap();
        assert!(!guard.settle(&ResultMsg::Failed("inspection failed".into())));
        assert!(guard.blocks_input(std::slice::from_ref(&text)));
        apply(&mut guard, inspect).unwrap();
        assert!(guard.blocks_input(std::slice::from_ref(&text)));
        guard.observe(None, None);
        assert!(!guard.blocks_input(&[text]));
    }

    #[test]
    fn a_confirmation_cannot_use_paste_space_or_same_window_focus() {
        let mut guard = Guard::default();
        let semantic = |intent: &str, target: &str| Update::SemanticAction {
            intent: intent.into(),
            target: target.into(),
            expected_effect: "applied".into(),
        };
        let ok = ResultMsg::Verified(Evidence {
            observation_id: 1,
            verdict: Verdict::Confirmed {
                reason: "Region changed".into(),
            },
            elapsed: std::time::Duration::ZERO,
        });
        guard.observe(Some("A"), None);
        guard
            .stage(&[semantic("clipboard_paste", "Маяк")], None)
            .unwrap();
        guard.settle(&ok);
        apply(&mut guard, click(0.7)).unwrap();
        guard.stage(&[semantic("focus_window", "A")], None).unwrap();
        guard.settle(&ok);
        guard.observe(Some("A"), None);
        for chord in [
            vec!["Space"],
            vec!["Return"],
            vec!["Enter"],
            vec!["Ctrl", "V"],
            vec!["Meta", "v"],
            vec!["Shift", "Insert"],
        ] {
            let key = Action::Key {
                chord: chord.into_iter().map(str::to_owned).collect(),
            };
            assert!(matches!(
                apply(&mut guard, key),
                Err(ModelError::NoProgress)
            ));
        }
        for target in ["", "Готово"] {
            assert!(matches!(
                guard.stage(&[semantic("CLIPBOARD_PASTE", target)], None),
                Err(ModelError::NoProgress)
            ));
        }
        assert!(guard.needs_field());
        guard.observe(Some("B"), Some(true));
        apply(&mut guard, Action::Text("Маяк".into())).unwrap();
        assert!(apply(&mut guard, click(0.7)).unwrap());
        guard.observe(Some("A"), Some(true));
        apply(&mut guard, Action::Text("Маяк".into())).unwrap();
        assert!(matches!(
            apply(&mut guard, click(0.7)),
            Err(ModelError::NoProgress)
        ));
    }

    #[test]
    fn an_unconfirmed_click_after_submit_does_not_authorize_another_text() {
        let mut guard = Guard::default();
        apply(&mut guard, Action::Text("Маяк".into())).unwrap();
        apply(&mut guard, click(0.7)).unwrap();
        guard.stage(&[Update::Ready(click(0.3))], None).unwrap();
        guard.settle(&ResultMsg::Verified(Evidence {
            observation_id: 1,
            verdict: Verdict::Uncertain {
                reason: "No change".into(),
            },
            elapsed: std::time::Duration::ZERO,
        }));
        guard.observe(None, None);
        assert!(matches!(
            apply(&mut guard, Action::Text("Готово".into())),
            Err(ModelError::NoProgress)
        ));
    }

    #[test]
    fn a_block_cannot_type_or_press_space_after_its_own_submission() {
        let mut guard = Guard::default();
        for last in [
            ActionBlockStep::TypeText {
                text: "Готово".into(),
            },
            ActionBlockStep::PressKey {
                chord: vec!["Space".into()],
            },
        ] {
            let block = ActionBlock::new(vec![
                ActionBlockStep::TypeText {
                    text: "Маяк".into(),
                },
                ActionBlockStep::Click {
                    target: Target::Point(NormPoint { x: 0.72, y: 0.54 }),
                    button: MouseButton::Left,
                    count: 1,
                },
                last,
            ])
            .unwrap();
            assert!(matches!(
                guard.stage(&[Update::Block(block)], None),
                Err(ModelError::NoProgress)
            ));
            assert!(guard.pending.is_none());
        }
    }

    #[test]
    fn a_reloaded_form_does_not_start_the_same_click_cycle_again() {
        let mut guard = Guard::default();
        let record = ResultMsg::Verified(Evidence {
            observation_id: 1,
            verdict: Verdict::Confirmed {
                reason: "Region changed".into(),
            },
            elapsed: std::time::Duration::ZERO,
        });
        for (frame, x) in [("form", 0.78), ("theme", 0.63), ("ready", 0.71)] {
            guard
                .stage(&[Update::Ready(click(x))], Some(frame))
                .unwrap();
            guard.settle(&record);
        }
        apply(
            &mut guard,
            Action::Key {
                chord: vec!["Ctrl".into(), "R".into()],
            },
        )
        .unwrap();
        assert!(matches!(
            guard.stage(&[Update::Ready(click(0.784))], Some("form")),
            Err(ModelError::NoProgress)
        ));
        let block = ActionBlock::new(vec![
            ActionBlockStep::Wait { ms: 30 },
            ActionBlockStep::Click {
                target: Target::Point(NormPoint { x: 0.78, y: 0.4 }),
                button: MouseButton::Left,
                count: 1,
            },
        ])
        .unwrap();
        assert!(matches!(
            guard.stage(&[Update::Block(block)], Some("form")),
            Err(ModelError::NoProgress)
        ));
        assert!(
            guard
                .stage(&[Update::Ready(click(0.25))], Some("form"))
                .is_ok()
        );
        guard.settle(&ResultMsg::Failed("Not available".into()));
        assert!(
            guard
                .stage(&[Update::Ready(click(0.78))], Some("different form"))
                .is_ok()
        );
    }

    #[test]
    fn a_missed_click_does_not_count_as_a_confirmed_screen_in_a_cycle() {
        let mut guard = Guard::default();
        for (frame, confirmed) in [
            ("form", true),
            ("other", true),
            ("miss", false),
            ("other", true),
            ("form", true),
        ] {
            guard
                .stage(&[Update::Ready(click(0.7))], Some(frame))
                .unwrap();
            let verdict = if confirmed {
                Verdict::Confirmed {
                    reason: "Region changed".into(),
                }
            } else {
                Verdict::Uncertain {
                    reason: "No change".into(),
                }
            };
            guard.settle(&ResultMsg::Verified(Evidence {
                observation_id: 1,
                verdict,
                elapsed: std::time::Duration::ZERO,
            }));
        }
    }

    #[test]
    fn a_failed_click_can_be_retried() {
        let mut guard = Guard::default();
        apply(&mut guard, Action::Text("UT482".into())).unwrap();
        guard.stage(&[Update::Ready(click(0.6))], None).unwrap();
        assert!(!guard.settle(&ResultMsg::Failed("preflight_unavailable".into())));
        assert!(apply(&mut guard, click(0.6)).unwrap());
    }

    #[test]
    fn a_completed_block_also_prevents_enter_or_return_replay() {
        let block = ActionBlock::new(vec![
            ActionBlockStep::TypeText {
                text: "UT482".into(),
            },
            ActionBlockStep::PressKey {
                chord: vec!["Enter".into()],
            },
        ])
        .unwrap();
        let mut guard = Guard::default();
        guard.stage(&[Update::Block(block.clone())], None).unwrap();
        assert!(guard.settle(&ResultMsg::Block(BlockOutcome::Completed {
            completed_steps: 2
        })));
        assert!(matches!(
            guard.stage(&[Update::Block(block)], None),
            Err(ModelError::NoProgress)
        ));
        apply(&mut guard, click(0.3)).unwrap();
        apply(&mut guard, Action::Text("UT482".into())).unwrap();
        let key = Action::Key {
            chord: vec!["return".into()],
        };
        assert!(matches!(
            apply(&mut guard, key),
            Err(ModelError::NoProgress)
        ));
    }
}
