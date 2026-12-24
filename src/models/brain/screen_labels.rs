pub(in crate::models) struct Label {
    pub text: String,
    pub x: f64,
    pub y: f64,
}

#[cfg(not(target_os = "macos"))]
pub(in crate::models) async fn recognize(_jpeg: String) -> Vec<Label> {
    Vec::new()
}

#[cfg(target_os = "macos")]
pub(in crate::models) use vision::recognize;

#[cfg(target_os = "macos")]
mod vision {
    use std::time::Duration;

    use base64::{Engine, engine::general_purpose::STANDARD};
    use tokio::{sync::Mutex, time::Instant};

    use super::Label;

    const MAX_BASE64_BYTES: usize = 4 * 1024 * 1024;
    const MAX_LABELS: usize = 48;
    const MAX_TEXT_BYTES: usize = 2048;
    static WORKER_STARTED: Mutex<bool> = Mutex::const_new(false);

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RawLabel {
        x: f64,
        y: f64,
        length: usize,
        text: [u8; 96],
    }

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

    pub(in crate::models) async fn recognize(jpeg: String) -> Vec<Label> {
        if jpeg.is_empty() || jpeg.len() > MAX_BASE64_BYTES {
            return Vec::new();
        }
        let Ok(mut started) = WORKER_STARTED.try_lock() else {
            return Vec::new();
        };
        let budget_ms = if *started { 350 } else { 800 };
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
            Ok(result) => result.unwrap_or_default(),
            Err(_) => {
                job.abort();
                Vec::new()
            }
        }
    }

    fn recognize_bytes(jpeg: &[u8], remaining: Duration) -> Vec<Label> {
        let mut raw = [RawLabel {
            x: 0.0,
            y: 0.0,
            length: 0,
            text: [0; 96],
        }; MAX_LABELS];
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
        collect_labels(&raw[..count.min(raw.len())])
    }

    fn collect_labels(raw: &[RawLabel]) -> Vec<Label> {
        let mut budget = MAX_TEXT_BYTES;
        raw.iter()
            .filter_map(|item| {
                let text = std::str::from_utf8(item.text.get(..item.length)?)
                    .ok()?
                    .trim();
                if text.is_empty()
                    || text.chars().any(char::is_control)
                    || !(0.0..=1.0).contains(&item.x)
                    || !(0.0..=1.0).contains(&item.y)
                {
                    return None;
                }
                budget = budget.checked_sub(text.len())?;
                Some(Label {
                    text: text.to_owned(),
                    x: item.x,
                    y: item.y,
                })
            })
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn raw(text: &[u8]) -> RawLabel {
            let mut item = RawLabel {
                x: 0.125,
                y: 0.625,
                length: text.len(),
                text: [0; 96],
            };
            item.text[..text.len()].copy_from_slice(text);
            item
        }

        #[test]
        fn preserves_utf8_and_rejects_malformed_labels() {
            let valid = raw(" Маяк ".as_bytes());
            let labels = collect_labels(&[
                raw(b""),
                raw(b"line
feed"),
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
            ]);
            assert_eq!(labels.len(), 2);
            assert_eq!(labels[0].text, "Маяк");
            assert_eq!((labels[0].x, labels[0].y), (valid.x, valid.y));
            assert_eq!(labels[1].text, "Create");
        }

        #[test]
        fn limits_text_by_bytes_without_splitting_labels() {
            let labels = collect_labels(&[raw(&[b'x'; 96]); MAX_LABELS]);
            assert_eq!(labels.len(), MAX_TEXT_BYTES / 96);
            assert!(labels.iter().all(|l| l.text.len() == 96));
        }
    }
}
