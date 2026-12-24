use super::*;
use std::time::Duration;

#[derive(Clone)]
enum Item {
    Group(Vec<Item>),
    Button(Option<&'static str>),
    Protected,
    Broken,
}

impl Element for Item {
    fn string(&self, name: &CStr) -> Result<Option<String>, ProtectedEntryReason> {
        match (self, name.to_bytes()) {
            (Self::Broken, _) => Err(QueryFailed),
            (Self::Group(_), b"AXRole") => Ok(Some("AXGroup".into())),
            (Self::Protected | Self::Button(_), b"AXRole") => Ok(Some("AXButton".into())),
            (Self::Protected, b"AXSubrole") => Ok(Some("AXSecureTextField".into())),
            (_, b"AXSubrole") => Err(ProtectedEntryReason::Unsupported),
            (Self::Button(label), b"AXTitle") => Ok(label.map(str::to_owned)),
            _ => panic!("unexpected attribute {name:?}"),
        }
    }

    fn bounds(&self, _: impl FnOnce() -> bool) -> Option<Rect> {
        panic!("no geometry before uniqueness")
    }

    fn children(
        &self,
        limit: usize,
        _: impl FnMut() -> bool,
    ) -> Result<Vec<Self>, ProtectedEntryReason> {
        match self {
            Self::Group(nodes) => Ok(nodes.iter().take(limit).cloned().collect()),
            Self::Button(_) => Ok(Vec::new()),
            _ => panic!("protected children"),
        }
    }
}

fn lookup(root: Item, label: &str) -> Result<Option<Item>, DesktopError> {
    unique(
        root,
        &normalized(label),
        Instant::now() + Duration::from_secs(1),
    )
}

#[test]
fn cfstring_does_not_confuse_a_prefix_with_the_full_title() {
    unsafe extern "C" {
        fn CFStringCreateWithBytes(
            allocator: CFRef,
            bytes: *const u8,
            count: isize,
            encoding: u32,
            external: u8,
        ) -> CFRef;
    }
    let decode = |label: &str| {
        let reference = unsafe {
            CFStringCreateWithBytes(
                std::ptr::null(),
                label.as_ptr(),
                label.len() as isize,
                UTF8,
                0,
            )
        };
        assert!(!reference.is_null());
        OwnedCF(reference).decode_string()
    };
    assert_eq!(decode("Сохранить").unwrap(), "Сохранить");
    assert!(decode("Сохранить\0 как").is_err());
}

#[test]
fn exact_labels_preserve_punctuation_digits_and_distinct_letters() {
    use Item::*;
    let tree = Group(vec![
        Protected,
        Button(None),
        Button(Some("Save As…")),
        Group(vec![Button(Some("Ещё\u{a0}  раз")), Button(Some("Save 2"))]),
    ]);
    assert!(lookup(tree.clone(), "  ЕЩЁ раз ").unwrap().is_some());
    assert!(lookup(tree.clone(), "SAVE 2").unwrap().is_some());
    for label in ["save", "Save As", "Save 1", "еще раз"] {
        assert!(lookup(tree.clone(), label).unwrap().is_none());
    }
}

#[test]
fn even_a_matching_label_cannot_override_ambiguity_or_an_incomplete_search() {
    use Item::*;
    let button = Button(Some("OK"));
    let mut deep = button.clone();
    for _ in 0..MAX_DEPTH {
        deep = Group(vec![deep]);
    }
    for branch in [
        Group(vec![Button(Some("ok"))]),
        Broken,
        deep,
        Group(vec![Button(None); MAX_NODES]),
    ] {
        assert!(lookup(Group(vec![button.clone(), branch]), "OK").is_err());
    }
    assert!(unique(button, "ok", Instant::now()).is_err());
}

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn probe() -> Probe {
    let bounds = rect(-2000, -50, 2000, 1000);
    Probe {
        meta: ObservationMeta {
            observation_id: 7,
            captured_at: Instant::now(),
            bounds,
            frame_size: (500, 250),
            monitors: vec![MonitorInfo {
                id: "2".into(),
                bounds,
                scale_factor: 2.,
                primary: false,
                work_area: None,
            }],
            monitor_id: Some("2".into()),
        },
        window: WindowIdentity {
            id: "42".into(),
            app: Some("org.example.editor".into()),
            process_id: Some(19),
            lifetime: None,
        },
        outer: rect(-1900, -40, 1600, 800),
        excluded: vec!["org.example.secret".into()],
    }
}

#[test]
fn center_uses_original_pixels_and_only_fully_visible_buttons() {
    let mut probe = probe();
    let button = rect(-1800, -30, 101, 42);
    let point = probe.center(button).unwrap();
    assert_eq!(point.to_pixel(probe.meta.bounds).unwrap(), (-1750, -9));
    for invalid in [
        rect(-1800, -30, 0, 30),
        rect(-400, 0, 101, 5),
        rect(-1000, -42, 4, 4),
    ] {
        assert!(probe.center(invalid).is_err());
    }
    probe.meta.monitors[0].bounds.x = -1750;
    assert!(probe.center(button).is_err());
}

#[test]
fn both_foregrounds_and_the_capture_must_refer_to_the_same_allowed_window() {
    let mut probe = probe();
    let identity = probe.window.clone();
    let info = WindowInfo {
        id: identity.id.clone(),
        app: identity.app.clone(),
        bounds: Some(probe.outer),
        title: String::new(),
        editable: None,
    };
    let front = Some((info.clone(), identity.clone()));
    assert!(probe.check_window(&identity, front.clone()).is_ok());
    assert!(probe.check_window(&identity, None).is_err());
    let mut changed = identity.clone();
    changed.process_id = Some(20);
    assert!(probe.check_window(&changed, front.clone()).is_err());
    let mut changed = identity.clone();
    changed.id = "43".into();
    assert!(
        probe
            .check_window(&identity, Some((info.clone(), changed)))
            .is_err()
    );
    let mut moved = info;
    moved.bounds.as_mut().unwrap().x += 1;
    assert!(
        probe
            .check_window(&identity, Some((moved, identity.clone())))
            .is_err()
    );
    probe.excluded.push("ORG.EXAMPLE.EDITOR".into());
    assert!(probe.check_window(&identity, front).is_err());
}

#[tokio::test]
async fn virtual_surface_does_not_query_native_ax() {
    let desktop = FakeDesktop::new();
    let observed = desktop.observe(CaptureRequest::default()).await.unwrap();
    assert_eq!(desktop.named_button(&observed, "Save").await.unwrap(), None);
    assert!(desktop.recorded().is_empty());
}
