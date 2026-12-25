use crate::{
    control::{Action, ActionBlockStep, Update},
    desktop::NormPoint,
    models::{Target, brain::screen_labels::Label},
};

// Не сравниваем части составных кодов, не отбрасываем ведущие нули.
fn number(text: &str) -> Option<&str> {
    let start = text.find(|ch: char| ch.is_ascii_digit())?;
    let (prefix, tail) = text.split_at(start);
    let end = tail
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(tail.len());
    let (digits, rest) = tail.split_at(end);
    let after = rest.trim_start_matches(['.', ',', '!', '?', ';', ':', '»', '”', '"', ')', ']']);
    if !(2..=18).contains(&end)
        || prefix.contains(char::is_numeric)
        || rest.contains(char::is_numeric)
        || (!after.is_empty() && !after.starts_with(char::is_whitespace))
        || after
            .trim_start()
            .starts_with(['-', '‑', '–', '—', '/', '_'])
    {
        return None;
    }
    let prefix = prefix.trim_end();
    let marker = prefix.rsplit(|ch: char| !ch.is_alphabetic()).next()?;
    (prefix.ends_with(['#', '№'])
        || matches!(
            marker.to_lowercase().as_str(),
            "номер" | "номером" | "number" | "nº" | "id"
        )
        || prefix.ends_with("N°")
        || prefix.ends_with("No."))
    .then_some(digits)
}

// Упоминание номера в исключении или в описании другой строки не задаёт цель.
pub(super) fn single_target(text: &str) -> Option<&str> {
    let id = number(text)?;
    let normalized = text.to_lowercase();
    let mut words = normalized
        .split(|c: char| !c.is_alphabetic())
        .filter(|s| !s.is_empty());
    let verb = words.find(|s| !matches!(*s, "пожалуйста" | "please"))?;
    if !matches!(
        verb,
        "открой"
            | "откройте"
            | "выбери"
            | "выберите"
            | "найди"
            | "найдите"
            | "покажи"
            | "нажми"
            | "отметь"
            | "перейди"
            | "open"
            | "select"
            | "find"
            | "show"
            | "click"
            | "mark"
    ) || words.any(|w| {
        matches!(
            w,
            "не" | "ни"
                | "без"
                | "кроме"
                | "вместо"
                | "помимо"
                | "все"
                | "всё"
                | "до"
                | "после"
                | "перед"
                | "между"
                | "not"
                | "except"
                | "all"
                | "other"
                | "without"
                | "but"
                | "before"
                | "after"
                | "skip"
                | "ignore"
                | "excluding"
                | "exclude"
                | "don"
                | "never"
        ) || w.starts_with("исключ")
            || w.starts_with("пропуст")
    }) {
        return None;
    }
    Some(id)
}

struct Neighbour {
    point: NormPoint,
    dy: f64,
}

// Только геометрия текущего кадра. Координаты действий модели не подменяются.
pub(super) struct Check {
    pub y: f64,
    wrong: Vec<Neighbour>,
}

impl Check {
    pub fn from_labels(objective: &str, labels: &[Label]) -> Option<Self> {
        let expected = single_target(objective)?;
        let numbered: Vec<_> = labels
            .iter()
            .filter(|l| !l.hint)
            .filter_map(|l| {
                let id = number(&l.text)?;
                l.text.trim_end().ends_with(id).then_some((l, id))
            })
            .collect();
        let mut matches = numbered.iter().filter(|(_, id)| *id == expected);
        let (target, _) = *matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let mut wrong = Vec::new();
        for &(peer, id) in &numbered {
            if id == expected || (peer.x - target.x).abs() > 0.04 {
                continue;
            }
            let gap = numbered
                .iter()
                .filter(|(l, _)| !std::ptr::eq(*l, peer) && (l.x - peer.x).abs() <= 0.04)
                .map(|(l, _)| (l.y - peer.y).abs())
                .fold(1.0, f64::min);
            if gap < 0.024 {
                continue;
            }
            let dy = (gap * 0.4).min(0.033);
            for l in labels
                .iter()
                .filter(|l| !l.hint && (l.y - peer.y).abs() <= dy / 2.0)
            {
                if std::ptr::eq(l, peer)
                    || labels.iter().any(|t| {
                        !t.hint
                            && (t.y - target.y).abs() <= dy / 2.0
                            && (t.x - l.x).abs() <= 0.03
                            && t.text == l.text
                    })
                {
                    wrong.push(Neighbour {
                        point: NormPoint { x: l.x, y: l.y },
                        dy,
                    });
                }
            }
        }
        (!wrong.is_empty()).then_some(Self { y: target.y, wrong })
    }

    fn conflicts(&self, target: &Target) -> bool {
        let Target::Point(at) = target else {
            return false;
        };
        self.wrong.iter().any(|peer| {
            (peer.point.x - at.x).abs() <= 0.055
                && (peer.point.y - at.y).abs() <= peer.dy
                && (peer.point.y - at.y).abs() < (self.y - at.y).abs()
        })
    }

    pub fn rejects(&self, updates: &[Update]) -> bool {
        updates.iter().any(|update| {
            match update {
            Update::Ready(Action::Click { target, .. }) => self.conflicts(target),
            Update::Block(block) => block.steps().iter().any(|step| {
                matches!(step, ActionBlockStep::Click { target, .. } if self.conflicts(target))
            }),
            _ => false,
        }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{control::ActionBlock, desktop::MouseButton};

    fn label(text: &str, x: f64, y: f64) -> Label {
        Label {
            text: text.into(),
            x,
            y,
            hint: false,
        }
    }

    #[test]
    fn only_a_single_explicit_identifier_is_eligible() {
        for text in [
            "№0021",
            "Открой счёт НОМЕР 0021",
            "ID0021",
            "#0021",
            "Nº 0021",
            "No. 0021",
        ] {
            assert_eq!(number(text), Some("0021"));
        }
        for text in [
            "21",
            "оплати 21 ₽",
            "#21/2",
            "ID 21-Z",
            "№21‑Б",
            "№21–Б",
            "№21.Б",
            "№21 / Б",
            "ID 21a",
            "№21 и №42",
            "grid 21",
            "№1",
        ] {
            assert_eq!(number(text), None);
        }
    }

    #[test]
    fn regular_commands_and_exceptions_are_not_interchangeable() {
        let labels = [label("№ 83", 0.1, 0.2), label("№ 38", 0.1, 0.6)];
        for task in [
            "Открой запись №83.",
            "Пожалуйста, выбери счёт номер 83 и покажи его.",
            "Select ID 83",
        ] {
            assert!(Check::from_labels(task, &labels).is_some(), "{task}");
        }
        for task in [
            "Отметь все, кроме №83",
            "Открой не №83",
            "Не выбирай №83",
            "Найди запись перед №83",
            "Покажи заказы за исключением №83",
            "Select all but #83",
            "Mark any except ID83",
            "Don't open #83",
            "Open the row after #83",
            "Введи «№83» в комментарий",
        ] {
            assert!(Check::from_labels(task, &labels).is_none(), "{task}");
        }
        for code in ["№ 83.Б", "№ 83–b", "№ 83‑Б", "№ 83 А"] {
            let list = [label("№ 38", 0.1, 0.3), label(code, 0.1, 0.6)];
            assert!(Check::from_labels("Открой №83", &list).is_none());
        }
    }

    #[test]
    fn rejects_a_different_row_at_repeated_controls_including_inside_a_block() {
        let mut labels = vec![
            label("Nº 315", 0.187, 0.365),
            label("Nº 351", 0.187, 0.537),
            label("Открыть", 0.735, 0.365),
            label("Открыть", 0.735, 0.536),
            label("Назад", 0.35, 0.365),
            label("Nº 110", 0.9, 0.684),
        ];
        let task = "открой документ с номером 351";
        let check = Check::from_labels(task, &labels).unwrap();
        let point = |x, y| Target::Point(NormPoint { x, y });
        let click = |target| {
            Update::Ready(Action::Click {
                target,
                button: MouseButton::Left,
                count: 1,
            })
        };
        assert!(check.rejects(&[click(point(0.736, 0.386))]));
        assert!(check.rejects(&[click(point(0.19, 0.37))]));
        assert!(!check.rejects(&[click(point(0.736, 0.549)), click(point(0.35, 0.365))]));
        assert!(!check.rejects(&[click(point(0.90, 0.684)), click(point(0.73, 0.748))]));
        let block = ActionBlock::new(vec![
            ActionBlockStep::TypeText {
                text: "тест".into(),
            },
            ActionBlockStep::Click {
                target: point(0.736, 0.38),
                button: MouseButton::Left,
                count: 1,
            },
        ])
        .unwrap();
        assert!(check.rejects(&[Update::Block(block)]));
        labels[1].hint = true;
        assert!(Check::from_labels(task, &labels).is_none());
        labels[1].hint = false;
        labels.push(label("№351", 0.7, 0.7));
        assert!(Check::from_labels(task, &labels).is_none());
        assert!(Check::from_labels("#0351", &labels).is_none());
    }
}
