// Закрытый канал между окном macOS и одним локальным сеансом.
use std::io::{self, BufRead, Read, Write};

use freedive::{
    cli::{Cli, Command},
    config::{AppConfig, CredentialsStore, ProviderConfig, SecretSource, SecretValue},
    control::{
        ClaimError, ControlHandle, ControlStatus, ExecutionMode, SessionEvent, SessionState,
    },
    daemon::RuntimeSettings,
    models::{BrainPlan, Catalog, ModelError, RoutePlan, SpeechPlan},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

#[cfg(any(target_os = "macos", test))]
pub(super) mod preflight;

const ROUTER_API: &str = "https://routerai.ru/api/v1";
const MAX_FRAME: u64 = 16 * 1024;
type Frame = Zeroizing<Vec<u8>>;

#[derive(Deserialize)]
enum Model {
    #[serde(rename = "openai/gpt-6.1-terra")]
    RouterTerra,
    #[serde(rename = "openai/gpt-6.2-sol")]
    RouterSol,
    #[serde(rename = "openai/gpt-5.6-luna")]
    RouterLuna,
    #[serde(rename = "openai/gpt-6-luna")]
    RouterLuna6,
    #[serde(rename = "anthropic/claude-haiku-5.5")]
    RouterHaiku,
    #[serde(rename = "google/gemini-3.8-flash")]
    RouterFlash,
    #[serde(rename = "google/gemini-4-hydrogen")]
    RouterHydrogen,
    #[serde(rename = "deepseek/deepseek-v4.1-flash-1214")]
    RouterDeepSeek,
    #[serde(rename = "qwen/qwen4-35b-a3b")]
    RouterQwen,
    #[serde(rename = "gpt-6.1-terra")]
    Terra,
    #[serde(rename = "gpt-realtime-2.1")]
    Realtime,
    #[serde(rename = "gemini-4-live")]
    Gemini,
}

enum TranscriptionModel {
    Mini,
    Full,
    Qwen,
}

impl TranscriptionModel {
    fn id(&self) -> &'static str {
        match self {
            Self::Mini => "openai/gpt-4o-mini-transcribe",
            Self::Full => "openai/gpt-4o-transcribe",
            Self::Qwen => "qwen/qwen-audio-3.1-asr-flash",
        }
    }

    fn selected<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Self>, D::Error> {
        let id = String::deserialize(input)?;
        [Self::Mini, Self::Full, Self::Qwen]
            .into_iter()
            .find(|model| model.id() == id)
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom("Invalid transcription model"))
    }
}

#[derive(Deserialize)]
enum Start {
    #[serde(rename = "start")]
    Start,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(rename = "type")]
    _start: Start,
    model: Model,
    #[serde(default, deserialize_with = "TranscriptionModel::selected")]
    transcription_model: Option<TranscriptionModel>,
    mode: ExecutionMode,
    key: String,
    #[serde(default)]
    text_only: bool,
    #[serde(default)]
    priority: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Pause {},
    Resume {},
    Reconnect {},
    Text { text: String },
    Stop {},
}

struct SessionKey(SecretValue);

fn invalid() -> ModelError {
    ModelError::Config("Invalid voice session settings".into())
}

impl CredentialsStore for SessionKey {
    fn resolve(
        &self,
        p: &ProviderConfig,
    ) -> Result<(Option<SecretValue>, SecretSource), ModelError> {
        if p.credential_name.as_deref() != Some("studio") {
            return Err(invalid());
        }
        Ok((
            Some(SecretValue::new(self.0.expose())),
            SecretSource::Session,
        ))
    }
    fn store(&self, _: &str, _: &SecretValue) -> Result<(), ModelError> {
        Err(invalid())
    }
    fn remove(&self, _: &str) -> Result<(), ModelError> {
        Err(invalid())
    }
}

fn router_profile(model: &str) -> String {
    let speech = TranscriptionModel::Mini.id();
    let effort = match model {
        "anthropic/claude-haiku-5.5" => "",
        "openai/gpt-6.2-sol"
        | "google/gemini-3.8-flash"
        | "google/gemini-4-hydrogen"
        | "deepseek/deepseek-v4.1-flash-1214"
        | "qwen/qwen4-35b-a3b" => "reasoning_effort = \"low\"",
        _ => "reasoning_effort = \"none\"",
    };
    format!(
        r#"
[providers.router]
kind = "openai-compat"
model = "{model}"
endpoint = "{ROUTER_API}"
thinking = true
{effort}
credential_name = "studio"
[providers.stt]
kind = "openai-transcribe"
model = "{speech}"
endpoint = "{ROUTER_API}"
transcription_language = "ru"
timeout_secs = 15
credential_name = "studio"
[routing]
brain = "router"
speech = "stt"
"#
    )
}

fn profile(settings: Settings, base: AppConfig) -> Result<(AppConfig, SessionKey), ModelError> {
    let raw = Zeroizing::new(settings.key);
    if settings.priority
        && !matches!(
            settings.model,
            Model::RouterTerra | Model::RouterLuna | Model::RouterLuna6
        )
    {
        return Err(invalid());
    }
    // Имя модели выбирает фиксированный адрес. Внешний профиль не получает ключ.
    let providers = match settings.model {
        Model::RouterTerra => router_profile("openai/gpt-6.1-terra"),
        Model::RouterSol => router_profile("openai/gpt-6.2-sol"),
        Model::RouterLuna => router_profile("openai/gpt-5.6-luna"),
        Model::RouterLuna6 => router_profile("openai/gpt-6-luna"),
        Model::RouterHaiku => router_profile("anthropic/claude-haiku-5.5"),
        Model::RouterFlash => router_profile("google/gemini-3.8-flash"),
        Model::RouterHydrogen => router_profile("google/gemini-4-hydrogen"),
        Model::RouterDeepSeek => router_profile("deepseek/deepseek-v4.1-flash-1214"),
        Model::RouterQwen => router_profile("qwen/qwen4-35b-a3b"),
        Model::Terra => r#"
[providers.terra]
kind = "openai-responses"
model = "gpt-6.1-terra"
reasoning_effort = "low"
supports_store_false = true
credential_name = "studio"
[providers.stt]
kind = "openai-transcribe"
model = "gpt-4o-mini-transcribe"
transcription_language = "ru"
credential_name = "studio"
[routing]
brain = "terra"
speech = "stt"
"#
        .to_owned(),
        Model::Realtime => r#"
[providers.live]
kind = "openai"
protocol = "openai-realtime"
model = "gpt-realtime-2.1"
credential_name = "studio"
[routing]
brain = "live"
speech = "passthrough"
"#
        .to_owned(),
        Model::Gemini => r#"
[providers.live]
kind = "gemini-live"
model = "gemini-4-live"
credential_name = "studio"
[routing]
brain = "live"
speech = "passthrough"
"#
        .to_owned(),
    };
    let mut app = AppConfig::from_toml_str(&format!(
        "version = 1\n{providers}\ndecide = \"local\"\nmotor = \"direct\"\nverify = \"os\"\n"
    ))?;
    let router = app.providers.contains_key("router");
    if let Some(selected) = settings.transcription_model {
        if !router || settings.text_only {
            return Err(invalid());
        }
        app.providers.get_mut("stt").ok_or_else(invalid)?.model = Some(selected.id().to_owned());
    }
    let mut secret = raw.trim();
    if router
        && let Some((name, value)) = secret.split_once('=')
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && value.trim().starts_with("sk-")
    {
        secret = value.trim();
    }
    let key = SessionKey(SecretValue::new(secret));
    let bytes = key.0.expose().as_bytes();
    if bytes.is_empty() || bytes.len() > 4096 || !bytes.iter().all(u8::is_ascii_graphic) {
        return Err(invalid());
    }
    app.privacy = base.privacy;
    app.policy = base.policy;
    app.control = base.control;
    app.control.speech_eot = None;
    if app.providers.contains_key("stt") {
        app.control.model_timeout_secs.get_or_insert(120);
    }
    app.control.execution_mode = app.control.execution_mode.max(settings.mode);
    if settings.priority {
        app.providers
            .get_mut("router")
            .ok_or_else(invalid)?
            .service_tier = Some(freedive::config::ServiceTier::Priority);
    }
    if settings.text_only {
        app.control.wake_enabled = false;
        if app.providers.remove("stt").is_none() {
            return Err(invalid());
        }
        app.routing.speech = "disabled".into();
    } else if app.control.min_silence_ms == AppConfig::default().control.min_silence_ms {
        app.control.min_silence_ms = 440;
    }
    app.ui = base.ui;
    app.ui.locale = Some("ru".into());
    app.validate()?;
    Ok((app, key))
}

fn read_frame(reader: &mut impl BufRead) -> Option<Frame> {
    let mut line = Zeroizing::new(Vec::new());
    reader.take(MAX_FRAME).read_until(b'\n', &mut line).ok()?;
    line.ends_with(b"\n").then_some(line)
}

fn input(cancel: CancellationToken) -> io::Result<mpsc::Receiver<Frame>> {
    let (tx, rx) = mpsc::channel(8);
    std::thread::Builder::new()
        .name("freedive-voice".into())
        .spawn(move || {
            let _guard = cancel.drop_guard();
            let mut reader = io::stdin().lock();
            while let Some(line) = read_frame(&mut reader) {
                if matches!(
                    serde_json::from_slice::<Request>(&line),
                    Ok(Request::Stop {})
                ) {
                    break;
                }
                if tx.try_send(line).is_err() {
                    break;
                }
            }
        })?;
    Ok(rx)
}

fn write_event(event: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &event)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn error(code: &'static str) -> Value {
    json!({"type":"error","code":code})
}

fn provider_error(status: Option<u16>, fallback: &'static str) -> Value {
    error(match status {
        Some(401 | 403) => "auth",
        Some(402) => "balance",
        Some(429) => "limit",
        Some(404) => "model",
        _ => fallback,
    })
}

fn state(status: &ControlStatus, mode: ExecutionMode) -> Value {
    json!({"type":"state","state":status.state,"cause":status.pause_cause,
        "error_pause":status.error_pause,"mode":mode})
}

fn emit_text(
    emit: &mut impl FnMut(Value) -> io::Result<()>,
    kind: &str,
    text: String,
) -> io::Result<()> {
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let mut end = rest.len().min(10000);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (part, next) = rest.split_at(end);
        emit(json!({"type":kind, "text":part}))?;
        rest = next;
    }
    Ok(())
}

async fn session(
    control: &ControlHandle,
    mut settings: tokio::sync::watch::Receiver<RuntimeSettings>,
    text_only: bool,
    mut input: mpsc::Receiver<Frame>,
    cancel: CancellationToken,
    mut emit: impl FnMut(Value) -> io::Result<()>,
) -> Result<(), super::Error> {
    let mut events = control.events().await?;
    let initial = control.status().await?;
    if initial.state == SessionState::Ready && !settings.borrow().muted && !text_only {
        emit(error("audio"))?;
        return Ok(());
    }
    emit(state(&initial, settings.borrow().mode))?;
    if initial.state == SessionState::Terminated {
        return Ok(());
    }
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            frame = input.recv() => {
                let Some(frame) = frame else { break };
                let result = match serde_json::from_slice::<Request>(&frame) {
                    Ok(Request::Stop {}) => break,
                    Ok(Request::Pause {}) => control.pause().await,
                    Ok(Request::Reconnect {}) => {
                        let status = control.status().await?;
                        if status.state != SessionState::Paused || status.pause_cause != Some(freedive::control::PauseCause::MonitorLost) {
                            emit(error("blocked"))?;
                            continue;
                        }
                        control.reconnect_monitor().await
                    }
                    Ok(Request::Resume {}) => {
                        if !matches!(control.status().await?.state, SessionState::Paused | SessionState::Editing) {
                            emit(error("blocked"))?;
                            continue;
                        }
                        control.resume().await
                    }
                    Ok(Request::Text { text }) => {
                        let text = text.trim();
                        let state = control.status().await?.state;
                        if text.is_empty() || !(matches!(state, SessionState::Listening | SessionState::Running) || (text_only && state == SessionState::Ready)) {
                            emit(error("blocked"))?;
                            continue;
                        }
                        control.command(text.to_owned()).await
                    }
                    Err(_) => {
                        emit(error("protocol"))?;
                        break;
                    }
                };
                if result.is_err() { emit(error("blocked"))?; }
            }
            changed = settings.changed() => {
                if changed.is_err() { break; }
                let latest = control.status().await?;
                emit(state(&latest, settings.borrow_and_update().mode))?;
            }
            event = events.recv() => match event? {
                SessionEvent::State(SessionState::Terminated) => {
                    emit(json!({"type":"state","state":"terminated"}))?;
                    break;
                }
                SessionEvent::State(_) => emit(state(&control.status().await?, settings.borrow().mode))?,
                SessionEvent::Text(text) => emit_text(&mut emit, "text", text)?,
                SessionEvent::Transcript(text) => emit_text(&mut emit, "transcript", text)?,
                SessionEvent::Voice(freedive::control::VoiceProgress::InputFailed) => {
                    emit(error("audio"))?;
                    break;
                }
                SessionEvent::Voice(progress) => emit(json!(progress))?,
                SessionEvent::SpeechStopped(status) => {
                    emit(provider_error(status, "speech"))?;
                    break;
                }
                SessionEvent::ProviderError(status) => {
                    emit(provider_error(Some(status), "model"))?;
                    break;
                }
                SessionEvent::Error(_) => {
                    use freedive::control::PauseCause;
                    if !matches!(control.status().await?.pause_cause, Some(PauseCause::MonitorLost | PauseCause::NoProgress)) {
                        emit(error("session"))?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn verify_budget(app: &AppConfig) -> Result<(), &'static str> {
    if app.control.max_session_micro_usd.is_some() {
        let routes = RoutePlan::resolve(app, &Catalog::builtin()).map_err(|_| "config")?;
        if matches!(routes.brain, BrainPlan::Remote(r) if r.tariff.is_none())
            || matches!(routes.speech, SpeechPlan::Remote(r) if r.tariff.is_none())
        {
            return Err("unpriced");
        }
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
#[error("{}", .0)]
pub(super) struct ProviderCheck(&'static str);

fn credit_error(status: u16) -> ProviderCheck {
    match status {
        401 | 403 => ProviderCheck("auth"),
        402 => ProviderCheck("balance"),
        429 => ProviderCheck("limit"),
        _ => ProviderCheck("network"),
    }
}

fn check_credits(report: &Value) -> Result<(), ProviderCheck> {
    if let Some(error) = report.get("error").filter(|e| !e.is_null()) {
        let code = error.get("code").and_then(|code| {
            code.as_u64()
                .and_then(|v| v.try_into().ok())
                .or_else(|| code.as_str()?.parse().ok())
        });
        return Err(credit_error(code.unwrap_or_default()));
    }
    let balance = report
        .pointer("/data/credits")
        .and_then(|n| n.as_f64().or_else(|| n.as_str()?.parse().ok()))
        .filter(|n| n.is_finite())
        .ok_or(ProviderCheck("network"))?;
    if balance <= 0.0 {
        return Err(ProviderCheck("balance"));
    }
    Ok(())
}

pub(super) async fn check_provider(
    app: &AppConfig,
    store: &dyn CredentialsStore,
) -> Result<(), ProviderCheck> {
    let Some(provider) = app.providers.get("router") else {
        return Ok(());
    };
    if provider.endpoint.as_deref() != Some(ROUTER_API) {
        return Err(ProviderCheck("config"));
    }
    let (key, _) = store.resolve(provider).map_err(|_| ProviderCheck("auth"))?;
    let key = key.ok_or(ProviderCheck("auth"))?;
    let response = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(|_| ProviderCheck("network"))?
        .get(format!("{ROUTER_API}/credits"))
        .bearer_auth(key.expose())
        .send()
        .await
        .map_err(|_| ProviderCheck("network"))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(credit_error(status));
    }
    let report: Value = response
        .json()
        .await
        .map_err(|_| ProviderCheck("network"))?;
    check_credits(&report)
}

async fn start(cli: &Cli, cancel: CancellationToken) -> Result<(), &'static str> {
    let mut frames = input(cancel.clone()).map_err(|_| "protocol")?;
    let settings: Settings = {
        let line = frames.recv().await.ok_or("protocol")?;
        serde_json::from_slice(&line).map_err(|_| "protocol")?
    };
    if cancel.is_cancelled() {
        return Ok(());
    }
    let (path, base) = super::management_app_config(cli).map_err(|_| "config")?;
    if base.control.wake_enabled && !settings.text_only {
        return Err("wake");
    }
    let text_only = settings.text_only;
    let (app, key) = profile(settings, base).map_err(|_| "config")?;
    verify_budget(&app)?;
    let hud = cli.hud_options(&app);
    let runtime = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(()),
        result = super::launch(
            &Command::Studio,
            app,
            hud,
            path.with_file_name("voice-ui.toml"),
            false,
            false,
            Some(&key),
        ) => result,
    }
    .map_err(|e| {
        if let Some(denied) = e.downcast_ref::<ProviderCheck>() {
            return denied.0;
        }
        #[cfg(any(target_os = "macos", test))]
        if let Some(denied) = e.downcast_ref::<preflight::AccessError>() {
            return denied.code();
        }
        if let Some(ClaimError::Busy(_)) = e.downcast_ref::<ClaimError>() {
            "busy"
        } else if e.is::<freedive::audio::AudioError>() {
            "audio"
        } else if e.is::<ModelError>() {
            "config"
        } else {
            "startup"
        }
    })?;
    drop(key);
    let server = runtime.server.ok_or("startup")?;
    let panel = server.run_background();
    let shutdown = server.cancellation_token();
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(()),
        _ = shutdown.cancelled() => Ok(()),
        _ = tokio::signal::ctrl_c() => Ok(()),
        result = session(server.control(), server.settings(), text_only, frames, cancel.clone(), write_event) => result,
    };
    shutdown.cancel();
    panel.await.map_err(|_| "session")?;
    result.map_err(|_| "session")
}

pub(super) async fn run(cli: &Cli) -> Result<(), super::Error> {
    let cancel = CancellationToken::new();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        let token = cancel.clone();
        tokio::spawn(async move {
            terminate.recv().await;
            token.cancel();
        });
    }
    if let Err(code) = start(cli, cancel).await {
        write_event(error(code))?;
        return Err("Voice session unavailable".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use freedive::{
        audio::MockAudio, control::start_control, desktop::FakeDesktop,
        models::routing::build_models_for_app, overlay::NoopOverlay,
    };
    use std::{sync::Arc, time::Duration};

    const KEY: &str = "test-session-secret";

    fn settings(model: &str) -> Settings {
        serde_json::from_value(json!({"type":"start","model":model, "key":KEY,"mode":"standard"}))
            .unwrap()
    }

    #[test]
    fn router_key_accepts_a_single_assignment_and_respects_text_only() {
        let mut start = settings("openai/gpt-6.1-terra");
        start.key = "PROVIDER_KEY=sk-synthetic-key".into();
        start.text_only = true;
        let mut base = AppConfig::default();
        base.control.wake_enabled = true;
        let (app, store) = profile(start, base).unwrap();
        assert!(!app.control.wake_enabled);
        assert_eq!(store.0.expose(), "sk-synthetic-key");
        assert!(!app.providers.contains_key("stt"));
        let models = build_models_for_app(&app, &store).unwrap();
        assert!(!models.capabilities.speech_input);
    }

    #[test]
    fn priority_is_session_only_and_never_used_for_transcription() {
        for model in [
            "openai/gpt-6.1-terra",
            "openai/gpt-6-luna",
            "openai/gpt-5.6-luna",
        ] {
            for enabled in [false, true] {
                let mut start = settings(model);
                start.priority = enabled;
                let (app, _) = profile(start, AppConfig::default()).unwrap();
                assert_eq!(app.providers["router"].service_tier.is_some(), enabled);
                assert_eq!(app.providers["stt"].service_tier, None);
            }
        }
        for model in ["openai/gpt-6.2-sol", "gpt-6.1-terra", "qwen/qwen4-35b-a3b"] {
            let mut start = settings(model);
            start.priority = true;
            assert!(profile(start, AppConfig::default()).is_err());
        }
    }

    #[tokio::test]
    async fn routerai_transcription_selection_preserves_the_brain_and_speech_transport() {
        let model = "openai/gpt-6-luna";
        for (selection, priority) in [
            (None, false),
            (Some("openai/gpt-4o-mini-transcribe"), true),
            (Some("openai/gpt-4o-transcribe"), false),
            (Some("qwen/qwen-audio-3.1-asr-flash"), true),
        ] {
            let mut input = json!({
                "type":"start", "model":model, "key":KEY, "mode":"standard", "priority":priority
            });
            if let Some(id) = selection {
                input["transcription_model"] = json!(id);
            }
            let start = serde_json::from_value::<Settings>(input).unwrap();
            let (app, store) = profile(start, AppConfig::default()).unwrap();
            let routes = RoutePlan::resolve(&app, &Catalog::builtin()).unwrap();
            let (BrainPlan::Remote(brain), SpeechPlan::Remote(speech)) =
                (&routes.brain, &routes.speech)
            else {
                panic!()
            };
            assert_eq!(brain.model.as_deref(), Some(model));
            assert_eq!(
                app.providers["router"].service_tier,
                priority.then_some(freedive::config::ServiceTier::Priority)
            );
            assert_eq!(
                speech.model.as_deref(),
                Some(selection.unwrap_or("openai/gpt-4o-mini-transcribe"))
            );
            assert_eq!(speech.endpoint.0, ROUTER_API);
            assert_eq!(speech.transcription_language.as_deref(), Some("ru"));
            assert_eq!(speech.timeout_secs, 15);
            assert_eq!(speech.tariff, None);
            let stt = &app.providers[&speech.provider_name];
            assert_eq!(stt.kind, "openai-transcribe");
            assert_eq!(stt.service_tier, None);
            assert_eq!(store.resolve(stt).unwrap().0.unwrap().expose(), KEY);
            let models = build_models_for_app(&app, &store).unwrap();
            assert!(models.capabilities.speech_input && !models.capabilities.brain_audio_input);
        }
    }

    #[test]
    fn transcription_selection_requires_routerai_voice_and_an_exact_model_id() {
        for (model, text_only) in [
            ("openai/gpt-6-luna", true),
            ("gpt-6.1-terra", false),
            ("gpt-realtime-2.1", false),
            ("gemini-4-live", false),
        ] {
            let mut start = settings(model);
            start.text_only = text_only;
            start.transcription_model = Some(TranscriptionModel::Mini);
            assert!(profile(start, AppConfig::default()).is_err());
        }
        for invalid in [
            json!("openai/gpt-6-luna"),
            json!("gpt-4o-transcribe"),
            json!("qwen/qwen-audio-3.1-asr-flash "),
            json!({"openai/gpt-4o-transcribe":null}),
            Value::Null,
        ] {
            assert!(
                serde_json::from_value::<Settings>(json!({
                    "type":"start", "model":"openai/gpt-6-luna", "key":KEY,
                    "mode":"standard", "transcription_model":invalid
                }))
                .is_err()
            );
        }
    }

    #[test]
    fn check_router_credits_before_capturing_audio() {
        for (status, expected) in [
            (401, "auth"),
            (402, "balance"),
            (429, "limit"),
            (503, "network"),
        ] {
            assert_eq!(credit_error(status).0, expected);
            assert_eq!(
                check_credits(&json!({"error":{"code":status}}))
                    .unwrap_err()
                    .0,
                expected
            );
        }
        for balance in [json!(0.0), json!("0"), json!(-5)] {
            assert_eq!(
                check_credits(&json!({"data":{"credits":balance}}))
                    .unwrap_err()
                    .0,
                "balance"
            );
        }
        for unknown in [
            json!({}),
            json!({"data":{"credits":"NaN"}}),
            json!({"error":"bad"}),
        ] {
            assert_eq!(check_credits(&unknown).unwrap_err().0, "network");
        }
        assert!(check_credits(&json!({"data":{"credits":0.01}})).is_ok());
    }

    #[tokio::test]
    async fn all_presets_bind_with_one_ephemeral_key_and_preserve_limits() {
        for model in ["gpt-6.1-terra", "gpt-realtime-2.1", "gemini-4-live"] {
            let mut base = AppConfig::default();
            base.control.execution_mode = ExecutionMode::StepConfirm;
            base.control.speech_eot = Some(freedive::config::SpeechEotConfig {
                enabled: true,
                endpoint: Some("https://example.invalid/eot".into()),
                ..Default::default()
            });
            base.privacy.excluded_apps.push("example.private".into());
            let (app, store) = profile(settings(model), base).unwrap();
            assert_eq!(app.control.execution_mode, ExecutionMode::StepConfirm);
            assert!(app.control.speech_eot.is_none());
            assert!(
                app.privacy
                    .excluded_apps
                    .contains(&"example.private".to_string())
            );
            assert!(!serde_json::to_string(&app).unwrap().contains(KEY));
            assert_eq!(
                app.providers[app.routing.brain.provider()].model.as_deref(),
                Some(model)
            );
            for p in app.providers.values() {
                assert!(p.endpoint.is_none());
                assert_eq!(store.resolve(p).unwrap().0.unwrap().expose(), KEY);
            }
            let models = build_models_for_app(&app, &store).unwrap();
            assert!(models.capabilities.speech_input);
            assert_eq!(
                models.capabilities.brain_audio_input,
                model != "gpt-6.1-terra"
            );
            if model == "gpt-6.1-terra" {
                assert_eq!(
                    app.providers["stt"].model.as_deref(),
                    Some("gpt-4o-mini-transcribe")
                );
                assert_eq!(
                    app.providers["stt"].transcription_language.as_deref(),
                    Some("ru")
                );
            }
        }
    }

    #[test]
    fn multi_step_studio_commands_respect_explicit_time_limits() {
        for (limit, expected) in [(None, 120), (Some(24), 24)] {
            let mut base = AppConfig::default();
            base.control.model_timeout_secs = limit;
            let (app, _) = profile(settings("openai/gpt-6.1-terra"), base).unwrap();
            assert_eq!(app.control.model_timeout_secs, Some(expected));
            assert_eq!(app.providers["stt"].timeout_secs, Some(15));
        }
    }

    #[tokio::test]
    async fn routerai_pins_both_roles_and_ignores_saved_endpoints() {
        for model in [
            "openai/gpt-6.1-terra",
            "openai/gpt-6.2-sol",
            "openai/gpt-5.6-luna",
            "openai/gpt-6-luna",
            "anthropic/claude-haiku-5.5",
            "google/gemini-3.8-flash",
            "google/gemini-4-hydrogen",
            "deepseek/deepseek-v4.1-flash-1214",
            "qwen/qwen4-35b-a3b",
        ] {
            let mut base = AppConfig::default();
            base.providers.insert(
                "router".into(),
                ProviderConfig {
                    endpoint: Some("https://example.invalid/v1".into()),
                    ..Default::default()
                },
            );
            let (mut app, store) = profile(settings(model), base).unwrap();
            assert!(verify_budget(&app).is_ok());
            let routes = RoutePlan::resolve(&app, &Catalog::builtin()).unwrap();
            let BrainPlan::Remote(brain) = &routes.brain else {
                panic!()
            };
            let SpeechPlan::Remote(speech) = &routes.speech else {
                panic!()
            };
            assert_eq!(brain.model.as_deref(), Some(model));
            assert_eq!(
                speech.model.as_deref(),
                Some("openai/gpt-4o-mini-transcribe")
            );
            assert_eq!(speech.transcription_language.as_deref(), Some("ru"));
            for r in [brain, speech] {
                assert_eq!(r.endpoint.0, "https://routerai.ru/api/v1");
                assert_eq!(
                    store
                        .resolve(&app.providers[&r.provider_name])
                        .unwrap()
                        .0
                        .unwrap()
                        .expose(),
                    KEY
                );
            }
            assert_eq!(app.providers["router"].kind, "openai-compat");
            assert_eq!(
                app.providers["router"].reasoning_effort.as_deref(),
                match model {
                    "anthropic/claude-haiku-5.5" => None,
                    "openai/gpt-6.2-sol"
                    | "google/gemini-3.8-flash"
                    | "google/gemini-4-hydrogen"
                    | "deepseek/deepseek-v4.1-flash-1214"
                    | "qwen/qwen4-35b-a3b" => Some("low"),
                    _ => Some("none"),
                }
            );
            assert_eq!(app.providers["router"].thinking, Some(true));
            assert!(!serde_json::to_string(&app).unwrap().contains(KEY));
            let models = build_models_for_app(&app, &store).unwrap();
            assert!(models.capabilities.speech_input && !models.capabilities.brain_audio_input);
            app.control.max_session_micro_usd = Some(10_000);
            assert_eq!(verify_budget(&app), Err("unpriced"));
        }
    }

    #[test]
    fn rejects_incomplete_unknown_or_oversized_commands() {
        assert!(read_frame(&mut b"{}".as_slice()).is_none());
        let long = format!("{}\n", "a".repeat(MAX_FRAME as usize));
        assert!(read_frame(&mut long.as_bytes()).is_none());
        assert!(serde_json::from_str::<Request>(r#"{"type":"pause","key":"extra"}"#).is_err());
        assert!(serde_json::from_str::<Request>(r#"{"type":"start"}"#).is_err());
        assert!(matches!(
            serde_json::from_str::<Request>(r#"{"type":"reconnect"}"#),
            Ok(Request::Reconnect {})
        ));
        assert!(
            serde_json::from_value::<Settings>(
                json!({"type":"start","model":"test","mode":"standard","key":KEY})
            )
            .is_err()
        );
        let mut bad = settings("gpt-6.1-terra");
        bad.key = "x\ny".into();
        assert!(profile(bad, AppConfig::default()).is_err());
        assert_eq!(provider_error(Some(401), "speech")["code"], "auth");
        assert_eq!(provider_error(Some(402), "speech")["code"], "balance");
        assert_eq!(provider_error(Some(429), "speech")["code"], "limit");
    }

    #[tokio::test]
    async fn pause_releases_capture_and_transport_loss_ends_session() {
        let (app, store) = profile(settings("gpt-6.1-terra"), AppConfig::default()).unwrap();
        let audio = Arc::new(MockAudio::new());
        let desktop = Arc::new(FakeDesktop::new());
        let control = start_control(
            (&app).into(),
            desktop.clone(),
            Arc::new(NoopOverlay::new()),
            Some(audio.clone()),
            build_models_for_app(&app, &store).unwrap(),
        )
        .await
        .unwrap();
        let (tx, rx) = mpsc::channel(8);
        let (ui, mut events) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let (settings_tx, settings) = tokio::sync::watch::channel(RuntimeSettings::default());
        let task = async {
            session(
                &control,
                settings,
                false,
                rx,
                cancel.clone(),
                move |event| {
                    ui.send(event).unwrap();
                    Ok(())
                },
            )
            .await
            .unwrap();
            control.stop().await.unwrap();
        };
        let window = async {
            let send = |cmd: &str| {
                tx.try_send(Zeroizing::new(
                    format!(r#"{{"type":"{cmd}"}}"#).into_bytes(),
                ))
                .unwrap()
            };
            assert_eq!(events.recv().await.unwrap()["state"], "listening");
            settings_tx.send_modify(|s| s.mode = ExecutionMode::Guide);
            assert_eq!(events.recv().await.unwrap()["mode"], "guide");
            send("pause");
            let pause = events.recv().await.unwrap();
            assert_eq!(pause["state"], "paused");
            assert!(audio.push_capture(vec![0; 320]).is_err());
            send("resume");
            assert_eq!(events.recv().await.unwrap()["state"], "listening");
            assert!(audio.push_capture(vec![0; 320]).is_ok());
            cancel.cancel();
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(task, window);
        })
        .await
        .unwrap();
        assert!(audio.push_capture(vec![0; 320]).is_err());
        assert!(desktop.recorded().is_empty());
    }

    #[tokio::test]
    async fn early_loss_of_capture_never_announces_listening() {
        let (app, store) = profile(settings("gpt-6.1-terra"), AppConfig::default()).unwrap();
        let control = start_control(
            (&app).into(),
            Arc::new(FakeDesktop::new()),
            Arc::new(NoopOverlay::new()),
            None,
            build_models_for_app(&app, &store).unwrap(),
        )
        .await
        .unwrap();
        let (_tx, rx) = mpsc::channel(8);
        let (_settings_tx, settings) = tokio::sync::watch::channel(RuntimeSettings::default());
        let mut events = Vec::new();
        session(
            &control,
            settings,
            false,
            rx,
            CancellationToken::new(),
            |event| {
                events.push(event);
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(events, vec![error("audio")]);
        control.stop().await.unwrap();
    }
}
