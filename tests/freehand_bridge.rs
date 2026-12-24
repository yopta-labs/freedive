#![cfg(unix)]

#[path = "fixtures/browser_bridge.rs"]
mod browser;

use freedive::{
    config::AppConfig,
    control::{ControlConfig, ControlHandle, DesktopClaim, start_control},
    daemon::{DaemonServer, default_ipc_endpoint, spawn_ipc_server},
    desktop::{DesktopBackend, FakeDesktop, InputKind, MouseButton, NormPoint, Primitive, Rect},
    models::routing::{RoutingConfig, build_models},
    overlay::FakeOverlay,
    telemetry::JsonlLedger,
};
use futures::StreamExt;
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Output,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

const FREEDIVE: &str = env!("CARGO_BIN_EXE_freedive");
const CHILD_HOME: &str = "_FREEDIVE_BRIDGE_TEST_HOME";
const OPTIONS: [&str; 5] = [
    "FREEDIVE_BRIDGE_STEPS",
    "FREEDIVE_BRIDGE_MODE",
    "FREEDIVE_BRIDGE_DELAY_MS",
    "FREEDIVE_BRIDGE_RESTART",
    "FREEDIVE_BRIDGE_POST_ACTION",
];
const DISPLAY: Rect = Rect {
    x: 0,
    y: 0,
    width: 1280,
    height: 720,
};

async fn invoke(bin: &Path, args: &[&str]) -> Output {
    timeout(
        Duration::from_secs(30),
        Command::new(bin).args(args).kill_on_drop(true).output(),
    )
    .await
    .unwrap_or_else(|_| panic!("Timeout: {bin:?} {args:?}"))
    .unwrap()
}

async fn run(bin: &Path, args: &[&str]) -> String {
    let output = invoke(bin, args).await;
    assert!(output.status.success(), "{bin:?} {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn meta(stdout: &str) -> Value {
    serde_json::from_str(stdout.lines().next().expect("MCP result")).unwrap()
}

async fn call(freehand: &Path, tool: &str, args: &Value) -> String {
    run(
        freehand,
        &["mcp", "call", "freedive", tool, &args.to_string()],
    )
    .await
}

fn number(key: &str, default: usize, max: usize) -> usize {
    let value = env::var(key).map_or(default, |s| s.parse().expect(key));
    assert!(value <= max, "{key} must be <= {max}");
    value
}

fn target(step: usize) -> Rect {
    Rect {
        x: if step.is_multiple_of(2) { 896 } else { 160 } + (step as i32 * 43) % 224,
        y: 64 + (352 + step as i32 * 97) % 576,
        width: 48,
        height: 48,
    }
}

fn frame(step: usize) -> image::RgbaImage {
    let mut frame = image::RgbaImage::from_pixel(
        DISPLAY.width,
        DISPLAY.height,
        image::Rgba([21, 31, 44, 255]),
    );
    let rect = target(step);
    for x in rect.x as u32..rect.x as u32 + rect.width {
        for y in rect.y as u32..rect.y as u32 + rect.height {
            frame.put_pixel(x, y, image::Rgba([0, 255, 0, 255]));
        }
    }
    frame
}

fn locate(stdout: &str, home: &Path, browser: bool) -> NormPoint {
    let saved = stdout
        .lines()
        .find_map(|line| {
            line.strip_prefix("[image (image/jpeg) saved to ")?
                .strip_suffix(']')
        })
        .expect("JPEG from Freehand");
    let saved = PathBuf::from(saved).canonicalize().unwrap();
    assert!(saved.starts_with(home.canonicalize().unwrap()));
    let jpeg = image::open(&saved).unwrap().into_rgb8();
    fs::remove_file(&saved).unwrap();
    let (width, height) = jpeg.dimensions();
    let mut center = (0u64, 0u64, 0u64);
    for (x, y, px) in jpeg.enumerate_pixels() {
        let green = if browser {
            px[0] < 130 && px[1] > 206 && (122..215).contains(&px[2])
        } else {
            px[1] > 200 && px[0] < 50 && px[2] < 50
        };
        if green {
            center.0 += u64::from(x);
            center.1 += u64::from(y);
            center.2 += 1;
        }
    }
    assert!(center.2 > 0);
    NormPoint::from_pixel(
        Rect {
            width,
            height,
            ..DISPLAY
        },
        (center.0 / center.2) as i32,
        (center.1 / center.2) as i32,
    )
    .unwrap()
}

struct Service {
    desktop: Arc<FakeDesktop>,
    control: ControlHandle,
    server: DaemonServer,
    listener: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Service {
    async fn start(root: &Path, step: usize) -> Self {
        let desktop = Arc::new(FakeDesktop::new());
        desktop.set_frame(frame(step)).unwrap();
        let overlay = Arc::new(FakeOverlay::new());
        let app = AppConfig::default();
        let control = start_control(
            ControlConfig::from(&app),
            desktop.clone(),
            overlay.clone(),
            None,
            build_models(&RoutingConfig::default()).unwrap(),
        )
        .await
        .unwrap();
        let server = DaemonServer::new(
            control.clone(),
            overlay,
            root.join("freedive.toml"),
            &app,
            JsonlLedger::new(root.join("logs")).unwrap(),
        )
        .unwrap();
        let listener = spawn_ipc_server(default_ipc_endpoint(), server.clone()).unwrap();
        Self {
            desktop,
            control,
            server,
            listener,
        }
    }

    async fn stop(self) {
        self.server.cancellation_token().cancel();
        timeout(Duration::from_secs(10), self.listener)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(self.desktop.held_buttons().is_empty());
        assert!(self.desktop.held_keys().is_empty());
    }

    fn last_click(&self, clicks: usize) -> (i32, i32) {
        let recorded = self.desktop.recorded();
        assert_eq!(recorded.len(), clicks);
        let Some(Primitive::Click {
            point,
            button: MouseButton::Left,
            count: 1,
        }) = recorded.last()
        else {
            panic!("Expected one click at {clicks}");
        };
        let (x, y) = point.to_pixel(DISPLAY).unwrap();
        assert!(self.desktop.held_buttons().is_empty());
        assert!(self.desktop.held_keys().is_empty());
        (x, y)
    }

    async fn refused(&self, freehand: &Path, action: &Value, reason: &str) {
        let before = self.desktop.recorded();
        let output = invoke(
            freehand,
            &[
                "mcp",
                "call",
                "freedive",
                "desktop_act",
                &action.to_string(),
            ],
        )
        .await;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !output.status.success() && text.contains(reason),
            "expected {reason}: {text}"
        );
        assert_eq!(self.desktop.recorded(), before);
        assert!(self.desktop.held_buttons().is_empty());
    }
}

async fn exercise(home: &Path, root: &Path, freehand: &Path) {
    let steps = number(OPTIONS[0], 1, 10000);
    assert!(steps > 0);
    let mode = env::var(OPTIONS[1]).unwrap_or_else(|_| "split".to_string());
    assert!(matches!(mode.as_str(), "split" | "inline"));
    let inline = mode == "inline";
    let policy = env::var(OPTIONS[4]).unwrap_or_else(|_| "client_managed".to_string());
    assert!(matches!(policy.as_str(), "client_managed" | "automatic"));
    let delay = Duration::from_millis(number(OPTIONS[2], 0, 3600000) as u64);
    let restart = number(OPTIONS[3], 0, 10000);
    let mut service = Service::start(root, 0).await;
    let status = meta(&call(freehand, "session_status", &json!({})).await);
    let mut session_id = service.control.status().await.unwrap().session_id;
    assert_eq!(status["session_id"], session_id);
    assert_eq!(status["host_capabilities"]["operations"]["observe"], true);
    let mut clicks = 0;
    let mut cached = None;
    let mut setup = Duration::ZERO;
    let mut times = Vec::new();
    let mut restarts = 0;
    eprintln!(
        "freehand_start pid={} mode={mode} steps={steps} policy={policy}",
        std::process::id()
    );
    for step in 0..steps {
        if step > 0 && !delay.is_zero() {
            sleep(delay).await;
        }
        let advance = step + 1 < steps || policy == "automatic";
        let next_frame = advance.then(|| frame(step + 1));
        let start = Instant::now();
        let (view, point): (Value, NormPoint) = if let Some(view) = cached.take() {
            view
        } else {
            let response = call(freehand, "desktop_observe", &json!({})).await;
            (meta(&response), locate(&response, home, false))
        };
        let located = start.elapsed();
        let id = view["observation_id"].as_u64().unwrap();
        assert_eq!(view["envelope"]["session_id"], session_id, "{view}");
        assert_eq!(view["envelope"]["observation_id"], id);
        assert_eq!(
            service.control.status().await.unwrap().observation_id,
            Some(id)
        );
        assert!(!service.desktop.observations().is_empty());
        let mut action = json!({
            "envelope": view["envelope"],
            "action": {"click": {"target": {"point": point}, "button":"left","count":1}},
            "post_action": policy
        });
        if inline {
            action["return_observation"] = json!(true);
        }
        // Следующая цель появляется при реальном событии нажатия виртуальной кнопки.
        let change = next_frame.map(|frame| {
            let desktop = service.desktop.clone();
            let mut events = desktop.events();
            tokio::spawn(async move {
                while let Some(event) = events.next().await {
                    if matches!(event.unwrap().kind, InputKind::Button { pressed: true, .. }) {
                        desktop.set_frame(frame).unwrap();
                        return;
                    }
                }
                panic!("no click");
            })
        });
        let response = call(freehand, "desktop_act", &action).await;
        let result = meta(&response);
        if policy == "automatic" {
            assert!(result["verdict"]["confirmed"].is_object(), "{result}");
            assert_eq!(result["status"], "verified", "{result}");
            assert_ne!(result["observation_id"], id);
            if inline {
                assert_eq!(
                    result["observation_id"],
                    result["observation"]["observation_id"]
                );
            }
        } else {
            assert_eq!(result["status"], "executed", "{result}");
            assert_eq!(result["observation_id"], id);
        }
        if inline {
            let view = result["observation"].clone();
            let point = locate(&response, home, false);
            assert_ne!(view["observation_id"], id);
            assert_eq!(view["envelope"]["session_id"], session_id, "{result}");
            assert_eq!(view["envelope"]["observation_id"], view["observation_id"]);
            let (x, y) = point.to_pixel(DISPLAY).unwrap();
            assert!(
                target(step + usize::from(advance)).contains(x, y),
                "stale JPEG at step {step}"
            );
            cached = Some((view, point));
        }
        let elapsed = start.elapsed();
        if let Some(change) = change {
            timeout(Duration::from_secs(2), change)
                .await
                .unwrap()
                .unwrap();
        }
        clicks += 1;
        let (x, y) = service.last_click(clicks);
        assert!(target(step).contains(x, y), "miss at step {step}: {x},{y}");
        let us = elapsed.as_micros();
        if clicks == 1 {
            setup += elapsed;
        } else {
            times.push(us);
        }
        if steps == 1 {
            eprintln!(
                "freehand_bridge_us observe_and_locate={} total={us}",
                located.as_micros()
            );
        } else {
            eprintln!(
                "freehand_step n={} mode={mode} first={} total_us={us} exec_ms={}",
                step + 1,
                clicks == 1,
                result["timings"]["execution_ms"]
            );
        }
        if restart > 0 && clicks == restart && step + 1 < steps {
            let fresh = call(freehand, "desktop_observe", &json!({})).await;
            let fresh_point = locate(&fresh, home, false);
            let mut stale = json!({
                "envelope":meta(&fresh)["envelope"],
                "action":{"click":{"target":{"point":fresh_point},"button":"left","count":1}},
                "post_action":"client_managed"
            });
            let newer = call(freehand, "desktop_observe", &json!({})).await;
            assert_eq!(locate(&newer, home, false), fresh_point);
            service.refused(freehand, &stale, "Stale observation").await;
            stale["envelope"] = meta(&newer)["envelope"].take();
            service.control.pause().await.unwrap();
            service.refused(freehand, &stale, "paused").await;
            service.control.resume().await.unwrap();
            service.refused(freehand, &stale, "nack").await;
            service.stop().await;
            let offline = invoke(
                freehand,
                &["mcp", "call", "freedive", "session_status", "{}"],
            )
            .await;
            assert!(
                !offline.status.success()
                    && format!("{offline:?}").contains("freedive daemon start"),
                "{offline:?}"
            );
            service = Service::start(root, step + 1).await;
            let next_session = service.control.status().await.unwrap().session_id;
            assert_ne!(session_id, next_session);
            service.refused(freehand, &stale, "nack").await;
            session_id = next_session;
            cached = None;
            clicks = 0;
            restarts += 1;
            eprintln!("freehand_recovered n={} checks=5", step + 1);
        }
    }
    service.stop().await;
    if !times.is_empty() {
        times.sort_unstable();
        let rank = |p: usize| times[(times.len() * p).div_ceil(100) - 1];
        eprintln!(
            "freehand_summary steps={steps} mode={mode} restarts={restarts} first_us={} warm={} median_us={} p95_us={}",
            setup.as_micros() / (restarts + 1),
            times.len(),
            rank(50),
            rank(95)
        );
    }
}

#[tokio::test]
async fn freehand_bridge() {
    let Some(bin) = env::var_os("FREEHAND_BIN") else {
        eprintln!("Set FREEHAND_BIN to the Freehand Rust 0.0.5 CLI to run the bridge test.");
        return;
    };
    let freehand = PathBuf::from(bin).canonicalize().expect("FREEHAND_BIN");
    let binary = env::var_os("FREEDIVE_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(FREEDIVE))
        .canonicalize()
        .unwrap();
    let Some(home) = env::var_os(CHILD_HOME).map(PathBuf::from) else {
        // Сам IPC-сервер тоже читает HOME. Весь сценарий выполняется в отдельном процессе.
        let dir = tempfile::Builder::new()
            .prefix("freedive-bridge-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = dir.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", "freehand_bridge", "--nocapture"])
            .env_clear()
            .envs(
                OPTIONS
                    .iter()
                    .chain(
                        [
                            "FREEDIVE_TEST_NODE",
                            "FREEDIVE_TEST_PLAYWRIGHT",
                            "FREEDIVE_TEST_CHROME",
                        ]
                        .iter(),
                    )
                    .filter_map(|key| env::var_os(key).map(|v| (key, v))),
            )
            .kill_on_drop(true)
            .env(CHILD_HOME, root)
            .env("HOME", root)
            .env("FREEHAND_HOME", root.join("freehand"))
            .env("FREEHAND_BIN", freehand)
            .env("FREEDIVE_BIN", binary)
            .env("TMPDIR", root)
            .env("XDG_CONFIG_HOME", root.join(".config"))
            .env("XDG_STATE_HOME", root.join(".local/state"))
            .env("XDG_CACHE_HOME", root.join(".cache"))
            .env("XDG_DATA_HOME", root.join(".local/share"))
            .env("XDG_RUNTIME_DIR", root)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(root)
            .status()
            .await
            .unwrap();
        assert!(result.success(), "bridge test failed: {result}");
        assert!(root.join("freehand/config.json").is_file());
        return;
    };

    assert_eq!(env::home_dir().unwrap(), home);
    assert_eq!(
        PathBuf::from(env::var_os("FREEHAND_HOME").unwrap()),
        home.join("freehand")
    );
    let version = run(&freehand, &["--version"]).await;
    assert!(
        version.split_whitespace().any(|v| v == "0.0.5"),
        "{version}"
    );
    let root = home.join(".config/freedive");
    let endpoint = default_ipc_endpoint();
    assert_eq!(endpoint, root.join("run/freedive.sock"));
    // При потере IPC второй владелец не сможет запустить нативный рабочий стол.
    let _claim = DesktopClaim::try_acquire(&root.join("run")).unwrap();
    let freedive = binary.as_path();
    run(freedive, &["connect", "freehand"]).await;
    let servers = run(&freehand, &["mcp", "list"]).await;
    assert!(
        servers
            .lines()
            .any(|line| line.starts_with("freedive  [stdio] ")),
        "{servers}"
    );
    let tools = run(&freehand, &["mcp", "tools", "freedive", "--json"]).await;
    let tools: Vec<Value> = serde_json::from_str(&tools).unwrap();
    for tool in ["session_status", "desktop_observe", "desktop_act"] {
        assert!(tools.iter().any(|entry| entry["name"] == tool), "{tool}");
    }
    if let Some(node) = env::var_os("FREEDIVE_TEST_NODE") {
        browser::exercise(&home, &root, &freehand, PathBuf::from(node)).await;
    } else {
        exercise(&home, &root, &freehand).await;
    }
    run(freedive, &["disconnect", "freehand"]).await;
    let servers = run(&freehand, &["mcp", "list"]).await;
    assert!(!servers.contains("freedive"), "{servers}");
}
