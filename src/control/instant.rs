//! Recognizes exact local commands and hands their updates to the control gate.
use url::Url;

use super::{Action, NormPoint, Target, Update};
use crate::desktop::{DesktopError, Observation, Rect, WindowInfo};

pub(super) fn button_label(text: &str) -> Option<&str> {
    let text = text
        .trim()
        .trim_end_matches(['.', '!', '。', '！'])
        .trim_end();
    let (verb, rest) = text.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    let pattern = match verb.to_lowercase().as_str() {
        "нажми" | "нажмите" => ["кнопку ", "на кнопку "],
        "кликни" | "щёлкни" | "щелкни" | "кликните" | "щёлкните" | "щелкните" => {
            ["по кнопке ", "на кнопку "]
        }
        "click" => ["button ", "the button "],
        _ => return None,
    };
    let lower = rest.to_lowercase();
    let prefix = pattern.iter().find(|p| lower.starts_with(**p))?;
    let label = rest.get(prefix.len()..)?.trim();
    let label = unquote(label).unwrap_or(label);
    if label.is_empty()
        || label.chars().count() > 80
        || label.contains(char::is_control)
        || label.contains(['?', ';', '«', '»', '"', '“', '”'])
    {
        return None;
    }
    Some(label)
}

pub(super) fn unquote(text: &str) -> Option<&str> {
    for (open, close) in [('«', '»'), ('"', '"'), ('“', '”')] {
        if let Some(value) = text.strip_prefix(open).and_then(|v| v.strip_suffix(close)) {
            return (!value.is_empty() && !value.contains([open, close])).then_some(value);
        }
    }
    None
}

pub(super) fn parse(text: &str) -> Option<Update> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 80 {
        return None;
    }
    let lower = text.to_lowercase();
    if [" and ", " then ", "然后", "接着", "并且", ";", "，", ","]
        .iter()
        .any(|connector| lower.contains(connector))
    {
        return None;
    }
    if lower.starts_with("open ") {
        return open_url(text["open ".len()..].trim());
    }

    let phrase = lower.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let phrase = phrase.trim_end_matches(['.', '!', '。', '！']);
    let phrase = phrase.strip_prefix("теперь ").unwrap_or(phrase);
    #[cfg(target_os = "macos")]
    if let Some(app) = mac_app(phrase) {
        return Some(Update::SemanticAction {
            intent: "launch_app".into(),
            target: app.into(),
            expected_effect: format!("Open {app}"),
        });
    }
    let action = match phrase {
        "clear"
        | "clear screen"
        | "clear annotations"
        | "clear overlay"
        | "清除标注"
        | "清空标注"
        | "убери подсказки"
        | "очисти аннотации"
        | "убери разметку" => Action::Clear,
        "нажми таб" | "нажми tab" | "нажми табуляцию" | "нажмите таб" | "нажмите tab" => {
            Action::Key {
                chord: vec!["Tab".into()],
            }
        }
        "нажми escape"
        | "нажми esc"
        | "нажми эскейп"
        | "нажмите escape"
        | "нажмите esc"
        | "нажмите эскейп" => Action::Key {
            chord: vec!["Escape".into()],
        },
        _ => Action::Scroll {
            target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
            delta: scroll_delta(phrase)?,
        },
    };
    Some(Update::Ready(action))
}

#[cfg(target_os = "macos")]
fn mac_app(phrase: &str) -> Option<&'static str> {
    let name = ["открой ", "откройте ", "запусти ", "запустите "]
        .iter()
        .find_map(|prefix| phrase.strip_prefix(prefix))?;
    let name = name.strip_prefix("приложение ").unwrap_or(name);
    Some(match unquote(name).unwrap_or(name) {
        "калькулятор" | "calculator" => "Calculator",
        "заметки" | "notes" => "Notes",
        "календарь" | "calendar" => "Calendar",
        "сафари" | "safari" => "Safari",
        "хром" | "google chrome" | "гугл хром" | "chrome" => "Google Chrome",
        "файндер" | "finder" => "Finder",
        "текстэдит" | "textedit" | "текст эдит" => "TextEdit",
        _ => return None,
    })
}

pub(super) fn requires_browser(chord: &[String]) -> bool {
    !matches!(chord, [key] if key == "Tab" || key == "Escape")
}

fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let axis = |a, m, b, n, start| {
        let end = (i64::from(a) + i64::from(m)).min(i64::from(b) + i64::from(n));
        u32::try_from(end - i64::from(start))
            .ok()
            .filter(|len| *len > 0)
    };
    Some(Rect {
        x,
        y,
        width: axis(a.x, a.width, b.x, b.width, x)?,
        height: axis(a.y, a.height, b.y, b.height, y)?,
    })
}

pub(super) fn scroll_target(frame: &Observation) -> Result<NormPoint, DesktopError> {
    let screen = frame.bounds;
    let window = frame
        .active_window
        .as_ref()
        .and_then(|w| w.bounds)
        .unwrap_or(screen);
    let visible = overlap(screen, window)
        .and_then(|part| {
            if frame.monitors.is_empty() {
                return Some(part);
            }
            frame
                .monitors
                .iter()
                .filter_map(|m| overlap(part, m.bounds))
                .max_by_key(|r| u64::from(r.width) * u64::from(r.height))
        })
        .ok_or(DesktopError::StaleObservation(frame.observation_id))?;
    let center = NormPoint { x: 0.5, y: 0.5 };
    if visible == screen {
        return Ok(center);
    }
    let (x, y) = center.to_pixel(visible)?;
    NormPoint::from_pixel(screen, x, y)
}

fn browser_keys(text: &str) -> Option<Vec<String>> {
    if text.trim().chars().count() > 80 {
        return None;
    }
    let phrase = text
        .to_lowercase()
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let (modifier, back, forward) = crate::desktop::BROWSER_SHORTCUTS;
    let keys: &[&str] = match phrase.trim_end_matches(['.', '!', '。', '！']) {
        "next tab" | "下一个标签页" | "следующая вкладка" | "перейди на следующую вкладку" => {
            &["Ctrl", "Tab"]
        }
        "previous tab"
        | "prev tab"
        | "上一个标签页"
        | "предыдущая вкладка"
        | "перейди на предыдущую вкладку" => &["Ctrl", "Shift", "Tab"],
        "select all" | "全选" | "выдели все" | "выдели всё" => &[modifier, "a"],
        "reload"
        | "refresh"
        | "刷新"
        | "刷新页面"
        | "重新加载"
        | "обнови страницу"
        | "перезагрузи страницу" => &[modifier, "r"],
        "back" | "go back" | "后退" | "返回上一页" | "вернись назад" | "назад в браузере" => {
            &back
        }
        "forward" | "go forward" | "前进" | "перейди вперёд" | "перейди вперед" => {
            &forward
        }
        "find" | "查找" | "页内查找" | "открой поиск по странице" => {
            &[modifier, "f"]
        }
        "открой новую вкладку" | "новая вкладка" => &[modifier, "t"],
        "выдели адресную строку" | "перейди в адресную строку" => {
            &[modifier, "l"]
        }
        _ => return None,
    };
    Some(keys.iter().map(|key| (*key).to_owned()).collect())
}

pub(super) fn browser_candidate(text: &str) -> bool {
    browser_keys(text).is_some()
}

pub(super) fn parse_browser(text: &str, active_window: Option<&WindowInfo>) -> Option<Update> {
    if !is_browser(active_window) {
        return None;
    }
    Some(Update::Ready(Action::Key {
        chord: browser_keys(text)?,
    }))
}

fn open_url(target: &str) -> Option<Update> {
    if target.starts_with('-') || target.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let url = Url::parse(target).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| Update::SemanticAction {
        intent: "open_url".into(),
        target: target.into(),
        expected_effect: "Open URL".into(),
    })
}

fn scroll_delta(phrase: &str) -> Option<i32> {
    for verb in [
        "прокрути ",
        "прокрутите ",
        "пролистай ",
        "пролистайте ",
        "листай ",
        "листайте ",
        "проскролль ",
        "скролл ",
    ] {
        if let Some(rest) = phrase.strip_prefix(verb) {
            let rest = rest.strip_prefix("страницу ").unwrap_or(rest);
            return match rest {
                "вверх" | "немного вверх" => Some(3),
                "вниз" | "немного вниз" => Some(-3),
                "вверх на один экран"
                | "на один экран вверх"
                | "на экран вверх"
                | "вверх на экран" => Some(8),
                "вниз на один экран" | "на один экран вниз" | "на экран вниз" | "вниз на экран" => {
                    Some(-8)
                }
                _ => None,
            };
        }
    }
    // The desktop backends use positive for up (X11 button 4) and negative
    // for down (X11 button 5).
    match phrase {
        "scroll up" | "向上滚" => Some(3),
        "scroll down" | "向下滚" => Some(-3),
        "page up" => Some(8),
        "page down" => Some(-8),
        _ => {
            let (direction, count) = phrase.strip_prefix("scroll ")?.split_once(' ')?;
            let sign = match direction {
                "up" => 1,
                "down" => -1,
                _ => return None,
            };
            if !count.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let steps = count.bytes().fold(0, |steps, digit| {
                (steps * 10 + i32::from(digit - b'0')).min(20)
            });
            (steps > 0).then_some(sign * steps)
        }
    }
}

pub(super) fn is_browser(window: Option<&WindowInfo>) -> bool {
    const NAMES: &[&str] = &[
        "firefox", "chrome", "chromium", "brave", "safari", "vivaldi", "opera",
    ];
    const TITLE_EXACT: &[&str] = &[
        "firefox",
        "mozilla firefox",
        "google chrome",
        "chromium",
        "brave",
        "safari",
        "vivaldi",
        "opera",
        "microsoft edge",
    ];
    const TITLE_BROWSERS: &[&str] = &[
        "google chrome",
        "chrome",
        "chromium",
        "mozilla firefox",
        "firefox",
        "brave",
        "microsoft edge",
        "edge",
        "vivaldi",
        "opera",
        "safari",
    ];
    let Some(window) = window else { return false };
    let boundary = |c: char| !c.is_alphanumeric();
    let app = window
        .app
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    // Windows reports window classes here. Electron shares Chromium's classes.
    let generic = app.starts_with("chrome_widgetwin_")
        || matches!(
            app.as_str(),
            "chrome_renderwidgethosthwnd" | "mozillawindowclass"
        );
    if !app.is_empty() && !generic {
        // Hyphenated app IDs such as google-chrome and microsoft-edge split into tokens.
        return app
            .split(boundary)
            .any(|token| NAMES.contains(&token) || matches!(token, "msedge" | "edge" | "arc"));
    }
    let title = window.title.trim().to_ascii_lowercase();
    TITLE_EXACT.contains(&title.as_str())
        || TITLE_BROWSERS.iter().any(|browser| {
            title.ends_with(&format!(" - {browser}"))
                || title.ends_with(&format!(" — {browser}"))
                || title.ends_with(&format!(" | {browser}"))
                || title.ends_with(&format!(" ({browser})"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn a_local_application_launch_must_be_one_exact_command() {
        for (text, name) in [
            ("Открой Калькулятор.", "Calculator"),
            ("Запусти приложение «Заметки»", "Notes"),
            ("Откройте Сафари", "Safari"),
        ] {
            assert!(
                matches!(parse(text), Some(Update::SemanticAction { intent, target, .. }) if intent == "launch_app" && target == name)
            );
        }
        for text in [
            "Открой Заметки и создай запись",
            "Открой Терминал",
            "Запусти /tmp/Foo",
            "Не открывай Сафари",
        ] {
            assert_eq!(parse(text), None);
        }
    }

    #[test]
    fn a_named_button_is_one_complete_label() {
        assert_eq!(
            button_label("Нажми кнопку «Создать проект»."),
            Some("Создать проект")
        );
        assert_eq!(button_label("Кликни по кнопке Далее!"), Some("Далее"));
        assert_eq!(button_label(r#"Click the button "Go"."#), Some("Go"));
        assert!(button_label("Не нажми кнопку «Создать»").is_none());
        assert!(button_label("Нажми кнопку «Готово» и закрой окно").is_none());
        assert!(button_label("Нажми кнопку?").is_none());
    }

    #[test]
    fn exact_clear_and_scroll_phrases_follow_the_desktop_scroll_sign() {
        for text in [
            "clear",
            "  CLEAR\t SCREEN!  ",
            "clear annotations.",
            "clear overlay",
            "清除标注。",
            "清空标注！",
        ] {
            assert_eq!(parse(text), Some(Update::Ready(Action::Clear)), "{text}");
        }
        for (text, delta) in [
            ("scroll up", 3),
            ("向上滚", 3),
            ("scroll up 5", 5),
            ("scroll up 100000000000000000000", 20),
            ("page up", 8),
            ("scroll down", -3),
            ("向下滚", -3),
            ("scroll down 25", -20),
            ("page down", -8),
            ("Прокрути страницу вниз.", -3),
            ("Прокрутите страницу вниз на один экран.", -8),
            ("Теперь прокрути вверх!", 3),
            ("Пролистай вниз на один экран", -8),
            ("Прокрути на экран вверх", 8),
        ] {
            assert_eq!(
                parse(text),
                Some(Update::Ready(Action::Scroll {
                    target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
                    delta,
                })),
                "{text}"
            );
        }
    }

    #[test]
    fn rejects_composite_and_unrecognized_commands() {
        for text in [
            "",
            "   ",
            "clear screen AND scroll up",
            "clear THEN next tab",
            "清除标注然后向上滚",
            "清除标注接着向上滚",
            "清除标注并且向上滚",
            "clear;scroll down",
            "clear,scroll down",
            "清除标注，向上滚",
            "scroll down 0",
            "scroll up -5",
            "scroll down 3 pages",
            "click here",
            "type hello",
            "again",
            "open terminal",
            "Не прокрути страницу вниз",
            "Прокрути вниз и нажми кнопку",
            "Прокрути страницу вниз?",
            "Прокрути вниз до кнопки оплаты",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        let long = format!("open https://example.com/{}", "界".repeat(60));
        assert_eq!(parse(&long), None);
    }

    #[test]
    fn tab_switching_requires_a_browser_name_or_token() {
        let window = |app: &str, title: &str| WindowInfo {
            editable: None,
            id: String::new(),
            title: title.into(),
            app: Some(app.into()),
            bounds: None,
        };
        let firefox = window("FireFox", "Inbox");
        let chrome = window("org.chromium.Chromium", "Draft");
        let safari = window("", "Inbox (Safari)");
        let editor = window("Editor", "Knowledge");
        let next = Some(Update::Ready(Action::Key {
            chord: vec!["Ctrl".into(), "Tab".into()],
        }));
        assert_eq!(parse_browser("Следующая вкладка.", Some(&chrome)), next);
        assert!(browser_candidate("Открой новую вкладку."));
        assert!(parse_browser("Открой новую вкладку.", Some(&editor)).is_none());
        assert!(!browser_candidate("Открой новую вкладку и введи запрос"));
        let previous = Some(Update::Ready(Action::Key {
            chord: vec!["Ctrl".into(), "Shift".into(), "Tab".into()],
        }));
        for app in [
            "Chrome_WidgetWin_1",
            "chrome_widgetwin_0",
            "Chrome_WidgetWin_2",
            "Chrome_RenderWidgetHostHWND",
        ] {
            assert_eq!(
                parse_browser(
                    "next tab",
                    Some(&window(app, "main.rs — Visual Studio Code"))
                ),
                None
            );
            for title in ["Inbox — Google Chrome", "Inbox — Microsoft Edge"] {
                assert_eq!(parse_browser("next tab", Some(&window(app, title))), next);
            }
        }
        assert_eq!(
            parse_browser(
                "next tab",
                Some(&window("MozillaWindowClass", "Docs — Mozilla Firefox"))
            ),
            next
        );
        assert_eq!(
            parse_browser("next tab", Some(&window("MozillaWindowClass", "Notes"))),
            None
        );
        assert_eq!(parse_browser("next tab", Some(&firefox)), next);
        assert_eq!(parse_browser("下一个标签页", Some(&chrome)), next);
        for text in ["previous tab", "prev tab", "上一个标签页"] {
            assert_eq!(parse_browser(text, Some(&safari)), previous);
        }
        assert_eq!(parse_browser("next tab", Some(&editor)), None);
        assert_eq!(parse_browser("next tab", None), None);
        assert_eq!(parse("next tab"), None);
        for w in [
            window("Editor", "Google Chrome"),
            window("", "Edge Case Handling — VS Code"),
            window("", "Arc"),
            window("", "Microsoft Edgeware"),
            window("", "firefox-notes.md"),
        ] {
            assert_eq!(parse_browser("next tab", Some(&w)), None);
        }
        assert_eq!(
            parse_browser("NEXT TAB!", Some(&window("", "Inbox — Microsoft Edge"))),
            next
        );
    }

    #[test]
    fn opens_only_a_single_http_url_and_preserves_its_spelling() {
        for target in ["https://example.com/Mixed?q=2", "http://localhost:8080"] {
            assert_eq!(
                parse(&format!("  OpEn  {target}  ")),
                Some(Update::SemanticAction {
                    intent: "open_url".into(),
                    target: target.into(),
                    expected_effect: "Open URL".into(),
                })
            );
        }
        for text in [
            "open ",
            "open example.com",
            "open https://",
            "open -https://example.com",
            "open ftp://example.com/",
            "open file:///tmp/example",
            "open https://example.com/ next please",
            "open https://exam\tple.com",
            "open https://example.com/\0abc",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn browser_shortcuts_are_exact_and_require_browser_focus() {
        let mut window = WindowInfo {
            editable: None,
            id: String::new(),
            title: "Inbox".into(),
            app: Some("Firefox".into()),
            bounds: None,
        };
        for text in [
            "select all and press delete",
            "find foo",
            "全选然后删除",
            "刷新并提交",
        ] {
            assert_eq!(parse_browser(text, Some(&window)), None, "{text}");
        }
        assert_eq!(
            parse_browser("  SELECT   ALL！ ", Some(&window)),
            parse_browser("全选", Some(&window))
        );
        window.app = Some("Editor".into());
        for text in ["select all", "刷新", "back", "forward", "查找"] {
            assert_eq!(parse_browser(text, Some(&window)), None);
            assert_eq!(parse_browser(text, None), None);
        }
    }
}
