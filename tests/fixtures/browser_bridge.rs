use super::*;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const STEPS: usize = 20;

pub(super) async fn exercise(home: &Path, root: &Path, freehand: &Path, node: PathBuf) {
    let mut child = Command::new(node)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/reaction.cjs"
        ))
        .arg(env::var_os("FREEDIVE_TEST_PLAYWRIGHT").expect("path to playwright-core"))
        .arg(env::var_os("FREEDIVE_TEST_CHROME").expect("path to Chrome"))
        .arg(STEPS.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut input = child.stdin.take().unwrap();
    let service = Service::start(root, 0).await;
    for step in 1..=STEPS {
        let ready = timeout(Duration::from_secs(15), lines.next_line())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready, Some(format!("frame {step}")));
        let png = home.join("view.png");
        let frame = image::open(&png).unwrap().into_rgba8();
        fs::remove_file(png).unwrap();
        service.desktop.set_frame(frame).unwrap();
        let response = call(freehand, "desktop_observe", &json!({})).await;
        let view = meta(&response);
        let point = locate(&response, home, true);
        let action = json!({
           "envelope": view["envelope"],
           "action":{"click":{"target":{"point":point},"button":"left","count":1}},
           "post_action":"client_managed"
        });
        let result = meta(&call(freehand, "desktop_act", &action).await);
        assert_eq!(result["status"], "executed", "{result}");
        assert_eq!(result["observation_id"], view["observation_id"]);
        let (x, y) = service.last_click(step);
        input
            .write_all(format!("{x} {y}\n").as_bytes())
            .await
            .unwrap();
    }
    drop(input);
    assert!(
        timeout(Duration::from_secs(15), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    service.stop().await;
    let report: Value =
        serde_json::from_slice(&fs::read(home.join("reaction.json")).unwrap()).unwrap();
    assert_eq!(report["scenario"], "freedive-reaction-v1");
    let data = &report["runs"][0];
    assert_eq!(data["actor"], "other");
    assert_eq!(data["rows"].as_array().unwrap().len(), STEPS);
    assert_eq!(data["summary"]["hits"], STEPS);
    assert_eq!(data["summary"]["misses"], 0);
    assert_eq!(data["summary"]["skipped"], 0);
    eprintln!("freehand_browser {report}");
}
