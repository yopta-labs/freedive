pub(in crate::models) struct Label {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub hint: bool,
}

#[derive(Default)]
pub(in crate::models) struct Readout {
    pub shared: Vec<Label>,
    private: Vec<Label>,
}

impl Readout {
    pub fn local_labels(&self) -> impl Iterator<Item = &Label> {
        self.shared.iter().chain(&self.private)
    }
}

#[cfg(not(target_os = "macos"))]
pub(in crate::models) async fn recognize(
    _jpeg: String,
    _objective: Option<&str>,
    _numbered: bool,
    _check_drag: bool,
) -> Readout {
    Readout::default()
}

#[cfg(target_os = "macos")]
pub(in crate::models) use vision::recognize;

#[cfg(target_os = "macos")]
mod vision {
    use std::time::Duration;

    use base64::{Engine, engine::general_purpose::STANDARD};
    use tokio::{sync::Mutex, time::Instant};

    use super::{Label, Readout};

    const MAX_BASE64_BYTES: usize = 4 * 1024 * 1024;
    const MAX_LABELS: usize = 48;
    const MAX_TEXT_BYTES: usize = 2048;
    const MAX_OBJECTIVE_BYTES: usize = 8192;
    static WORKER_STARTED: Mutex<bool> = Mutex::const_new(false);

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RawLabel {
        x: f64,
        y: f64,
        confidence: f32,
        length: usize,
        text: [u8; 96],
    }

    const _: () = {
        assert!(size_of::<RawLabel>() == 128);
        assert!(std::mem::offset_of!(RawLabel, confidence) == 16);
        assert!(std::mem::offset_of!(RawLabel, length) == 24);
        assert!(std::mem::offset_of!(RawLabel, text) == 32);
    };

    unsafe extern "C" {
        fn fd_recognize_labels(
            jpeg: *const u8,
            length: usize,
            labels: *mut RawLabel,
            capacity: usize,
            stride: usize,
            timeout_ns: i64,
        ) -> usize;
    }

    pub(in crate::models) async fn recognize(
        jpeg: String,
        objective: Option<&str>,
        numbered: bool,
        check_drag: bool,
    ) -> Readout {
        if jpeg.is_empty() || jpeg.len() > MAX_BASE64_BYTES {
            return Readout::default();
        }
        let Ok(mut started) = WORKER_STARTED.try_lock() else {
            return Readout::default();
        };
        let budget_ms = match (numbered, *started) {
            (true, false) => 1600,
            (true, true) | (false, false) => 800,
            (false, true) => 350,
        };
        let deadline = Instant::now() + Duration::from_millis(budget_ms);
        let mut job = tokio::task::spawn_blocking(move || {
            if Instant::now() >= deadline {
                return Vec::new();
            }
            let Ok(bytes) = STANDARD.decode(jpeg) else {
                return Vec::new();
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !bytes.starts_with(&[0xff, 0xd8, 0xff]) || remaining.is_zero() {
                return Vec::new();
            }
            // Блокировку держит сам обработчик до возврата Vision, в том числе после тайм-аута.
            *started = true;
            recognize_bytes(&bytes, remaining)
        });
        match tokio::time::timeout_at(deadline, &mut job).await {
            Ok(Ok(raw)) => readout(&raw, objective, check_drag),
            Ok(Err(_)) => Readout::default(),
            Err(_) => {
                job.abort();
                Readout::default()
            }
        }
    }

    fn recognize_bytes(jpeg: &[u8], remaining: Duration) -> Vec<RawLabel> {
        let mut raw = vec![
            RawLabel {
                x: 0.0,
                y: 0.0,
                confidence: 0.0,
                length: 0,
                text: [0; 96],
            };
            MAX_LABELS * 2
        ];
        // Оба буфера живут до возврата синхронного вызова, Vision получает свою копию JPEG.
        let count = unsafe {
            fd_recognize_labels(
                jpeg.as_ptr(),
                jpeg.len(),
                raw.as_mut_ptr(),
                raw.len(),
                size_of::<RawLabel>(),
                remaining.as_nanos() as i64,
            )
        };
        if count > raw.len() {
            return Vec::new();
        }
        raw.truncate(count);
        raw
    }

    fn mentioned(text: &str, objective: &[&str]) -> bool {
        let mut letters = 0;
        for ch in text.chars() {
            if ch.is_alphabetic() && !ch.is_numeric() {
                letters += 1;
            } else if ch != ' ' {
                return false;
            }
        }
        if letters < 3 {
            return false;
        }
        let phrase: Vec<_> = text.split_whitespace().collect();
        objective.windows(phrase.len()).any(|words| {
            words
                .iter()
                .zip(&phrase)
                .enumerate()
                .all(|(i, (word, expected))| {
                    let mut word = *word;
                    if i == 0 {
                        word = word.trim_start_matches(['«', '„', '“', '"', '‘', '\'', '(', '[']);
                    }
                    if i + 1 == phrase.len() {
                        word = word.trim_end_matches([
                            '»', '”', '“', '"', '’', '\'', ')', ']', ',', '.', '!', '?', ':', ';',
                        ]);
                    }
                    word.chars()
                        .flat_map(char::to_lowercase)
                        .eq(expected.chars().flat_map(char::to_lowercase))
                })
        })
    }

    fn readout(raw: &[RawLabel], objective: Option<&str>, check_drag: bool) -> Readout {
        let words: Vec<_> = objective
            .filter(|s| s.len() <= MAX_OBJECTIVE_BYTES)
            .unwrap_or_default()
            .split_whitespace()
            .collect();
        let mut budget = MAX_TEXT_BYTES;
        let mut labels = Readout::default();
        for hint in [false, true] {
            if hint && words.is_empty() {
                break;
            }
            for item in raw {
                if !(0.5..=1.0).contains(&item.confidence)
                    || (item.confidence <= 0.6) != hint
                    || !(0.0..=1.0).contains(&item.x)
                    || !(0.0..=1.0).contains(&item.y)
                {
                    continue;
                }
                let Some(raw_text) = item
                    .text
                    .get(..item.length)
                    .and_then(|b| std::str::from_utf8(b).ok())
                else {
                    continue;
                };
                let text = raw_text.trim();
                if text.is_empty() || raw_text.chars().any(char::is_control) {
                    continue;
                }
                let label = || Label {
                    text: text.to_owned(),
                    x: item.x,
                    y: item.y,
                    hint,
                };
                if hint && !mentioned(text, &words) {
                    if check_drag && labels.private.len() < MAX_LABELS {
                        labels.private.push(label());
                    }
                    continue;
                }
                if text.len() > budget {
                    continue;
                }
                budget -= text.len();
                labels.shared.push(label());
                if labels.shared.len() == MAX_LABELS || budget == 0 {
                    return labels;
                }
            }
        }
        labels
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn collect_labels(raw: &[RawLabel], objective: Option<&str>) -> Vec<Label> {
            readout(raw, objective, false).shared
        }

        #[test]
        fn local_drag_check_never_expands_the_shared_hints() {
            let entries = [weak("Афиша"), weak("чужое"), weak("Новая"), raw(b"Board")];
            let task = Some("Перетащи карточку афиши в колонку Новая");
            let public = collect_labels(&entries, task);
            let local = readout(&entries, task, true);
            assert_eq!(local.local_labels().count(), 4);
            let names =
                |labels: &[Label]| labels.iter().map(|l| l.text.clone()).collect::<Vec<_>>();
            assert_eq!(names(&public), ["Board", "Новая"]);
            assert_eq!(names(&public), names(&local.shared));
            assert_eq!(readout(&entries, task, false).local_labels().count(), 2);
        }

        fn raw(text: &[u8]) -> RawLabel {
            let mut item = RawLabel {
                x: 0.125,
                y: 0.625,
                confidence: 0.9,
                length: text.len(),
                text: [0; 96],
            };
            item.text[..text.len()].copy_from_slice(text);
            item
        }

        fn weak(text: &str) -> RawLabel {
            RawLabel {
                confidence: 0.5,
                ..raw(text.as_bytes())
            }
        }

        #[test]
        fn preserves_utf8_and_rejects_malformed_labels() {
            let valid = raw(" Маяк ".as_bytes());
            let labels = collect_labels(
                &[
                    raw(b""),
                    raw(b"line\nfeed"),
                    raw(&[0xff]),
                    RawLabel {
                        length: usize::MAX,
                        ..valid
                    },
                    RawLabel {
                        x: f64::NAN,
                        ..valid
                    },
                    RawLabel { y: 1.001, ..valid },
                    valid,
                    raw(b"Create"),
                ],
                None,
            );
            assert_eq!(labels.len(), 2);
            assert_eq!(labels[0].text, "Маяк");
            assert_eq!((labels[0].x, labels[0].y), (valid.x, valid.y));
            assert_eq!(labels[1].text, "Create");
            assert!(labels.iter().all(|l| !l.hint));
        }

        #[test]
        fn accepts_only_requested_whole_phrases_as_hints() {
            let objective = "Перенеси вторую карточку «АФИША», затем открой «Северное сияние».";
            let entries = [
                weak("Другая"),
                weak(" Афиша "),
                weak("Северное сияние"),
                weak("Северное озеро"),
            ];
            let labels = collect_labels(&entries, Some(objective));
            assert_eq!(labels.len(), 2);
            assert_eq!(labels[0].text, "Афиша");
            assert_eq!(labels[1].text, "Северное сияние");
            assert!(labels.iter().all(|label| label.hint));
            for command in [None, Some(""), Some("   "), Some("Перетащи карточку афиши")]
            {
                assert!(collect_labels(&entries, command).is_empty());
            }
            let long = format!("Афиша {}", "x".repeat(MAX_OBJECTIVE_BYTES));
            assert!(collect_labels(&entries, Some(&long)).is_empty());
        }

        #[test]
        fn ignores_fragments_numbers_and_identifiers_even_if_requested() {
            for command in [
                "скот",
                "котик",
                "кот2",
                "кот_тест",
                "ID-кот",
                "кот.txt",
                "@кот",
                "кот/дом",
                "№кот",
            ] {
                assert!(collect_labels(&[weak("кот")], Some(command)).is_empty());
            }
            for name in [
                "да",
                "№742",
                "742",
                "UT482",
                "A_БВ",
                "Кот-123",
                "AⅡＢ",
                "Кот 78",
                "Кот\n",
                "Кот\0",
            ] {
                assert!(collect_labels(&[weak(name)], Some(name)).is_empty());
            }
            let labels = collect_labels(&[weak("кот")], Some("Скот или кОт?"));
            assert_eq!(labels.len(), 1);
            assert!(labels[0].hint);
        }

        #[test]
        fn validates_confidence_boundaries_and_keeps_confident_labels_first() {
            let mut entries = vec![weak("Афиша")];
            for confidence in [
                0.6,
                0.5f32.next_down(),
                f32::NAN,
                f32::INFINITY,
                1.0f32.next_up(),
            ] {
                entries.push(RawLabel {
                    confidence,
                    ..weak("Маяк")
                });
            }
            entries.extend([
                RawLabel {
                    confidence: 0.6f32.next_up(),
                    ..raw(b"742")
                },
                RawLabel {
                    confidence: 1.0,
                    ..raw(b"Save")
                },
            ]);
            let labels = collect_labels(&entries, Some("Афиша и маяк"));
            assert_eq!(
                labels
                    .iter()
                    .map(|item| (item.text.as_str(), item.hint))
                    .collect::<Vec<_>>(),
                [
                    ("742", false),
                    ("Save", false),
                    ("Афиша", true),
                    ("Маяк", true)
                ]
            );
            assert_eq!(collect_labels(&entries, None).len(), 2);
        }

        #[test]
        fn hints_never_displace_confident_labels_by_count_or_bytes() {
            let mut by_count = vec![weak("Афиша"); MAX_LABELS];
            by_count.extend([raw(b"Title"); MAX_LABELS]);
            let full = collect_labels(&by_count, Some("Афиша"));
            assert_eq!(full.len(), MAX_LABELS);
            assert!(full.iter().all(|l| !l.hint));
            let mut by_bytes = vec![weak("Афиша")];
            by_bytes.extend([raw(&[b'x'; 96]); MAX_TEXT_BYTES / 96]);
            by_bytes.push(raw(&[b'y'; MAX_TEXT_BYTES % 96]));
            let full = collect_labels(&by_bytes, Some("Афиша"));
            assert_eq!(
                full.iter().map(|l| l.text.len()).sum::<usize>(),
                MAX_TEXT_BYTES
            );
            assert!(full.iter().all(|l| !l.hint));
        }

        #[test]
        fn limits_text_by_bytes_without_splitting_labels() {
            let labels = collect_labels(&[raw(&[b'x'; 96]); MAX_LABELS], None);
            assert_eq!(labels.len(), MAX_TEXT_BYTES / 96);
            assert!(labels.iter().all(|l| l.text.len() == 96));
        }
    }
}
