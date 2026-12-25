use crate::control::{Action, BlockOutcome, ResultMsg, Update, repeats_click};
use crate::models::ModelError;

#[derive(Clone, Default)]
struct Entry {
    typed: Option<u128>,
    submitted: Option<Box<(u128, Update)>>,
}

impl Entry {
    fn action(&mut self, action: &Action) -> Result<bool, ModelError> {
        match action {
            Action::Text(text) => {
                self.typed = Some(xxhash_rust::xxh3::xxh3_128(text.as_bytes()));
                return Ok(false);
            }
            Action::Move { .. } | Action::Wait(_) | Action::Inspect { .. } => return Ok(false),
            Action::Click { .. } => {}
            Action::Key { chord } if matches!(chord.as_slice(), [name] if name.eq_ignore_ascii_case("enter") || name.eq_ignore_ascii_case("return")) =>
                {}
            _ => {
                self.typed = None;
                return Ok(false);
            }
        }
        let Some(value) = self.typed.take() else {
            return Ok(false);
        };
        let next = Update::Ready(action.clone());
        if let Some((prior, previous)) = self.submitted.as_deref()
            && value == *prior
            && (repeats_click(previous, &next)
                || matches!(
                    (previous, action),
                    (Update::Ready(Action::Key { .. }), Action::Key { .. })
                ))
        {
            return Err(ModelError::NoProgress);
        }
        self.submitted = Some(Box::new((value, next)));
        Ok(true)
    }
}

#[derive(Default)]
pub(super) struct Guard {
    current: Entry,
    pending: Option<(Entry, bool)>,
}

impl Guard {
    pub(super) fn stage(&mut self, updates: &[Update]) -> Result<(), ModelError> {
        let [update] = updates else { return Ok(()) };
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
            Update::SemanticAction { intent, .. }
                if intent.eq_ignore_ascii_case("focus_window") =>
            {
                next = Entry::default();
                false
            }
            _ => false,
        };
        self.pending = Some((next, submitted));
        Ok(())
    }

    pub(super) fn settle(&mut self, result: &ResultMsg) -> bool {
        let Some((next, submitted)) = self.pending.take() else {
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
        self.current = next;
        submitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        control::{ActionBlock, ActionBlockStep, Evidence},
        desktop::{MouseButton, NormPoint},
        models::{Target, Verdict},
    };

    fn click(x: f64) -> Action {
        Action::Click {
            target: Target::Point(NormPoint { x, y: 0.4 }),
            button: MouseButton::Left,
            count: 1,
        }
    }

    fn apply(guard: &mut Guard, action: Action) -> Result<bool, ModelError> {
        guard.stage(&[Update::Ready(action)])?;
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
        apply(&mut guard, Action::Text("SU743".into())).unwrap();
        assert!(apply(&mut guard, click(0.751)).unwrap());
    }

    #[test]
    fn a_failed_click_can_be_retried() {
        let mut guard = Guard::default();
        apply(&mut guard, Action::Text("UT482".into())).unwrap();
        guard.stage(&[Update::Ready(click(0.6))]).unwrap();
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
        guard.stage(&[Update::Block(block.clone())]).unwrap();
        assert!(guard.settle(&ResultMsg::Block(BlockOutcome::Completed {
            completed_steps: 2
        })));
        assert!(matches!(
            guard.stage(&[Update::Block(block)]),
            Err(ModelError::NoProgress)
        ));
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
