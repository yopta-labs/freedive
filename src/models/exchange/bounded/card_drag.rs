use crate::{
    control::{Action, Update},
    desktop::NormPoint,
    models::{Target, brain::screen_labels::Label},
};

// Ограничиваем проверку явными командами с одним названием карточки.
pub(super) fn source(task: &str) -> Option<String> {
    if task.len() > 1024 {
        return None;
    }
    let task = task.trim().to_lowercase();
    if task.split(|c: char| !c.is_alphabetic()).any(|w| {
        matches!(
            w,
            "не" | "кроме"
                | "без"
                | "исключением"
                | "вместо"
                | "или"
                | "и"
                | "перед"
                | "после"
                | "not"
                | "except"
                | "instead"
                | "without"
                | "or"
                | "and"
                | "before"
                | "after"
        )
    }) {
        return None;
    }
    let task = task
        .strip_prefix("пожалуйста, ")
        .or_else(|| task.strip_prefix("please "))
        .unwrap_or(&task);
    let rest = [
        "перетащи карточку ",
        "перенеси карточку ",
        "перемести карточку ",
        "drag card ",
        "drag the card ",
        "move card ",
        "move the card ",
    ]
    .iter()
    .find_map(|p| task.strip_prefix(p))?;
    let directions = [" из ", " в ", " from ", " to "];
    let title = match rest.chars().next()? {
        open @ ('«' | '“' | '„' | '"') => {
            let close = match open {
                '«' => '»',
                '“' => '”',
                '„' => '“',
                _ => '"',
            };
            let (name, suffix) = rest[open.len_utf8()..].split_once(close)?;
            directions
                .iter()
                .any(|d| suffix.starts_with(d))
                .then_some(name)?
        }
        _ => &rest[..directions.iter().filter_map(|d| rest.find(d)).min()?],
    }
    .trim();
    let n = title.chars().filter(|c| c.is_alphabetic()).count();
    ((3..=48).contains(&n) && title.chars().all(|c| c.is_alphabetic() || c == ' '))
        .then(|| title.to_owned())
}

// Смена окончания допустима только для локального отказа от перемещения.
fn matches_title(label: &str, title: &str) -> bool {
    let name = label.to_lowercase();
    if name == title {
        return true;
    }
    let Some(stem) = name.strip_suffix(['а', 'я']) else {
        return false;
    };
    stem.chars().count() >= 4
        && stem.chars().all(|c| matches!(c, 'а'..='я' | 'ё'))
        && title.strip_suffix(['ы', 'и', 'у', 'ю']) == Some(stem)
}

pub(super) struct Check {
    title: NormPoint,
    gap: f64,
    retrying: bool,
    others: Vec<(NormPoint, f64)>,
}

impl Check {
    pub fn from_labels<'a>(title: &str, labels: impl Iterator<Item = &'a Label>) -> Option<Self> {
        let all: Vec<_> = labels.collect();
        let mut candidates = all
            .iter()
            .copied()
            .filter(|l| matches_title(&l.text, title));
        let target = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        // Сравниваем только повторяющиеся двухстрочные карточки одной колонки.
        let subtitle = |header: &Label| {
            all.iter()
                .copied()
                .filter(|l| {
                    !l.hint
                        && (l.x - header.x).abs() <= 0.06
                        && (0.012..=0.07).contains(&(l.y - header.y))
                })
                .min_by(|a, b| a.y.total_cmp(&b.y))
        };
        let caption = subtitle(target)?;
        let gap = caption.y - target.y;
        let mut others = Vec::new();
        for peer in all.iter().copied() {
            if peer.hint
                || (peer.x - target.x).abs() > 0.08
                || (peer.y - target.y).abs() < 2.5 * gap
                || !peer.text.chars().all(|c| c.is_alphabetic() || c == ' ')
            {
                continue;
            }
            let Some(note) = subtitle(peer) else {
                continue;
            };
            let h = note.y - peer.y;
            if (note.x - caption.x).abs() <= 0.04 && (h - gap).abs() <= gap * 0.25 {
                others.push((
                    NormPoint {
                        x: peer.x,
                        y: peer.y,
                    },
                    h,
                ));
            }
        }
        (!others.is_empty()).then_some(Self {
            title: NormPoint {
                x: target.x,
                y: target.y,
            },
            gap,
            retrying: false,
            others,
        })
    }

    pub fn needs_retry(&mut self, updates: &[Update]) -> Result<bool, super::ModelError> {
        if self.retrying {
            // После отказа принимаем только новый перенос с различимой исходной строкой.
            let [
                Update::Ready(Action::Drag {
                    from: Target::Point(start),
                    ..
                }),
            ] = updates
            else {
                return Err(super::ModelError::NoProgress);
            };
            if (start.x - self.title.x).abs() > 0.1
                || !(-0.5..=1.5).contains(&((start.y - self.title.y) / self.gap))
            {
                return Err(super::ModelError::NoProgress);
            }
        }
        self.retrying = updates.iter().any(|u| {
            let Update::Ready(Action::Drag {
                from: Target::Point(start),
                ..
            }) = u
            else {
                return false;
            };
            self.others.iter().any(|(peer, h)| {
                (start.x - peer.x).abs() <= 0.06 && (start.y - peer.y).abs() <= h * 0.75
            })
        });
        Ok(self.retrying)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ModelError;

    fn label(text: &str, x: f64, y: f64, hint: bool) -> Label {
        Label {
            text: text.into(),
            x,
            y,
            hint,
        }
    }

    fn board() -> Vec<Label> {
        vec![
            label("Обложка буклета", 0.154, 0.324, false),
            label("Саша • 10 июня", 0.136, 0.362, false),
            label("Афиша", 0.118, 0.458, true),
            label("Вера • 11 июня", 0.134, 0.496, false),
            label("Логотип", 0.42, 0.324, false),
            label("Саша • 12 июня", 0.43, 0.362, false),
        ]
    }

    fn point(x: f64, y: f64) -> Target {
        Target::Point(NormPoint { x, y })
    }
    fn drag(from: Target, to: Target) -> Update {
        Update::Ready(Action::Drag { from, to })
    }
    fn wrong() -> Update {
        drag(point(0.203, 0.342), point(0.62, 0.428))
    }
    fn check() -> Check {
        Check::from_labels("афиши", board().iter()).unwrap()
    }

    #[test]
    fn single_explicit_card_title_only() {
        for (command, expected) in [
            (
                "Перетащи карточку афиши из колонки Запланировано в колонку В работе.",
                "афиши",
            ),
            (
                "Пожалуйста, перенеси карточку «Текст в рамке» в план",
                "текст в рамке",
            ),
            (
                "Перемести карточку Обложка буклета в Готово",
                "обложка буклета",
            ),
            (
                "Please move the card “April” from Ideas to In progress",
                "april",
            ),
            ("Drag card Summer to Done", "summer"),
        ] {
            assert_eq!(source(command).as_deref(), Some(expected), "{command}");
        }
        for command in [
            "Перетащи карточку не Афиша в работу",
            "Не переноси карточку Афиша из плана в работу",
            "Перетащи карточку Афиша и Логотип в Готово",
            "Перетащи карточку Афиша или Логотип в Готово",
            "Перетащи карточку кроме Афиши в Готово",
            "Перетащи карточку «Афиша в план",
            "Перетащи карточку № 742 в Готово",
            "Нарисуй карточку Афиша в центре доски",
            "Перетащи карточку вверх",
            "Перенеси карточку до «Лето»",
            "Move the card after Summer to Done",
            "Move the card only",
            "Draw a house from left to right",
        ] {
            assert!(source(command).is_none(), "{command}");
        }
        assert!(source(&format!("Перенеси карточку {} в план", "Ж".repeat(1024))).is_none());
    }

    #[test]
    fn only_a_conflict_with_a_different_card_can_veto_drag() {
        for at in [
            point(0.203, 0.342),
            point(0.202, 0.344),
            point(0.154, 0.324),
        ] {
            assert!(check().needs_retry(&[drag(at, point(0.2, 0.46))]).unwrap());
        }
        for at in [
            point(0.20, 0.466),
            point(0.20, 0.496),
            point(0.42, 0.324),
            point(0.20, 0.60),
            Target::Query("Обложка".into()),
            Target::Node(42),
        ] {
            assert!(
                !check()
                    .needs_retry(&[drag(at, point(0.203, 0.342))])
                    .unwrap()
            );
        }
        assert!(
            !check()
                .needs_retry(&[Update::Ready(Action::Move {
                    target: point(0.203, 0.342)
                })])
                .unwrap()
        );
        assert!(!check().needs_retry(&[]).unwrap());
    }

    #[test]
    fn ambiguous_cards_and_unrelated_rows_do_not_create_a_veto() {
        for name in ["Афиша", "Афиши"] {
            let mut labels = board();
            labels.push(label(name, 0.60, 0.8, false));
            assert!(Check::from_labels("афиши", labels.iter()).is_none());
        }
        for i in [0, 1, 2, 3] {
            let mut labels = board();
            labels.remove(i);
            assert!(Check::from_labels("афиши", labels.iter()).is_none());
        }
        let mut labels = board();
        labels[0].hint = true;
        assert!(Check::from_labels("афиши", labels.iter()).is_none());
        labels[0].hint = false;
        labels[1].y = 0.382;
        assert!(Check::from_labels("афиши", labels.iter()).is_none());
        assert!(!matches_title("Оса", "осы"));
        assert!(!matches_title("Текст 1", "текст"));
        assert!(!matches_title("Зимняя афиша", "афиши"));
        assert!(!matches_title("Афишка", "афиши"));
    }

    #[test]
    fn a_rejected_drag_can_only_be_replaced_by_a_drag_from_the_named_card() {
        let mut state = check();
        assert!(state.needs_retry(&[wrong()]).unwrap());
        let good = drag(point(0.13, 0.472), point(0.52, 0.434));
        for other in [
            vec![],
            vec![wrong()],
            vec![drag(point(0.20, 0.38), point(0.5, 0.4))],
            vec![Update::Ready(Action::Text("готово".into()))],
            vec![good.clone(), wrong()],
        ] {
            assert!(matches!(
                state.needs_retry(&other),
                Err(ModelError::NoProgress)
            ));
        }
        assert!(!state.needs_retry(&[good]).unwrap());
    }
}
