#![cfg(unix)]

use freedive::{
    config::AppConfig,
    control::{ControlConfig, DesktopClaim, start_control},
    daemon::{DaemonServer, default_ipc_endpoint, spawn_ipc_server},
    desktop::{FakeDesktop, MouseButton, NormPoint, Primitive, Rect},
    models::routing::{RoutingConfig, build_models},
    overlay::FakeOverlay,
    telemetry::JsonlLedger,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{process::Command, time::timeout};

const FREEDIVE: &str = env!("CARGO_BIN_EXE_freedive");
const CHILD_HOME: &str = "_FREEDIVE_BRIDGE_TEST_HOME";

async fn run(bin: &Path, args: &[&str]) -> String {
    let output = timeout(
        Duration::from_secs(30),
        Command::new(bin).args(args).kill_on_drop(true).output(),
    )
    .await
    .unwrap_or_else(|_| panic!("Timeout: {bin:?} {args:?}"))
    .unwrap();
    assert!(output.status.success(), "{bin:?} {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

async fn call(freehand: &Path, tool: &str, args: Value) -> Value {
    let stdout = run(
        freehand,
        &["mcp", "call", "freedive", tool, &args.to_string()],
    )
    .await;
    // Freehand печатает метаданные одной строкой, затем путь к изображению.
    serde_json::from_str(stdout.lines().next().expect("MCP result")).unwrap()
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
    let desktop = Arc::new(FakeDesktop::new());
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
    let listener = spawn_ipc_server(endpoint, server.clone()).unwrap();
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
    let status = call(&freehand, "session_status", json!({})).await;
    let session_id = control.status().await.unwrap().session_id;
    assert_eq!(status["session_id"], session_id);
    assert_eq!(status["host_capabilities"]["operations"]["observe"], true);
    let mut frame = image::RgbaImage::from_pixel(1280, 720, image::Rgba([21, 31, 44, 255]));
    let expected = Rect {
        x: 896,
        y: 416,
        width: 48,
        height: 48,
    };
    for x in 896..944 {
        for y in 416..464 {
            frame.put_pixel(x, y, image::Rgba([0, 255, 0, 255]));
        }
    }
    desktop.set_frame(frame).unwrap();
    let start = Instant::now();
    let response = run(
        &freehand,
        &["mcp", "call", "freedive", "desktop_observe", "{}"],
    )
    .await;
    let mut lines = response.lines();
    let view: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let saved = lines
        .find_map(|line| {
            line.strip_prefix("[image (image/jpeg) saved to ")?
                .strip_suffix(']')
        })
        .expect("JPEG from Freehand");
    let saved = PathBuf::from(saved).canonicalize().unwrap();
    assert!(saved.starts_with(home.canonicalize().unwrap()));
    let jpeg = image::open(saved).unwrap().into_rgb8();
    let (width, height) = jpeg.dimensions();
    let mut center = (0u64, 0u64, 0u64);
    for (x, y, px) in jpeg.enumerate_pixels() {
        if px[1] > 200 && px[0] < 50 && px[2] < 50 {
            center.0 += u64::from(x);
            center.1 += u64::from(y);
            center.2 += 1;
        }
    }
    assert!(center.2 > 0);
    let point = NormPoint::from_pixel(
        Rect {
            x: 0,
            y: 0,
            width,
            height,
        },
        (center.0 / center.2) as i32,
        (center.1 / center.2) as i32,
    )
    .unwrap();
    let located = start.elapsed();
    assert_eq!(view["envelope"]["session_id"], session_id);
    let id = view["observation_id"].as_u64().unwrap();
    assert_eq!(control.status().await.unwrap().observation_id, Some(id));
    assert!(!desktop.observations().is_empty());
    assert!(desktop.recorded().is_empty());

    // Отдельный процесс mcp call использует координаты и контекст предыдущего наблюдения.
    let result = call(
        &freehand,
        "desktop_act",
        json!({
            "envelope": view["envelope"],
            "action": {"click": {"target": {"point": point}, "button":"left","count":1}},
            "post_action": "client_managed"
        }),
    )
    .await;
    let elapsed = start.elapsed();
    assert_eq!(result["status"], "executed", "{result}");
    assert_eq!(result["observation_id"], id);
    let recorded = desktop.recorded();
    let [
        Primitive::Click {
            point,
            button: MouseButton::Left,
            count: 1,
        },
    ] = recorded.as_slice()
    else {
        panic!("Expected a single click, got {recorded:?}");
    };
    let (x, y) = point
        .to_pixel(Rect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        })
        .unwrap();
    assert!(expected.contains(x, y));
    assert!(desktop.held_buttons().is_empty());
    eprintln!(
        "freehand_bridge_us observe_and_locate={} total={}",
        located.as_micros(),
        elapsed.as_micros()
    );

    run(freedive, &["disconnect", "freehand"]).await;
    let servers = run(&freehand, &["mcp", "list"]).await;
    assert!(!servers.contains("freedive"), "{servers}");
    server.cancellation_token().cancel();
    listener.await.unwrap().unwrap();
}
