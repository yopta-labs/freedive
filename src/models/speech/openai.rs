//! Split live audio into bounded WAVs. Only a confirmed pause commits the
//! joined utterance. File transcription also flushes its last WAV on EOF.
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use futures::{FutureExt, StreamExt, future::BoxFuture};
use tokio::time::{Duration, Instant, timeout_at};
use uuid::Uuid;

use super::{
    Ctx, Input, ModelError, Output, Pcm, ProfileConfig, Speech, SpeechEvent, TranscriptionStage,
    keyword::open_epoch,
};
use crate::models::brain::transport::{Events, Transport, invalid_response, output};
use crate::models::exchange::{
    bounded::{BoundedWire, Reports},
    usage::Billing,
};

const RATE: usize = 16_000;
const BLOCK: usize = RATE / 50;
const PRE_ROLL: usize = 4 * BLOCK; // 80 ms, including the first loud block
const MIN_FLOOR: f32 = 160.0;
const MAX_FLOOR: f32 = 512.0;
const MIC_MIN_FLOOR: f32 = 40.0;
const MIC_MAX_FLOOR: f32 = 960.0;
const MIC_STRONG: f32 = 1_280.0;
const MIC_WINDOW: usize = RATE / 100;
const MIC_PRE_ROLL: usize = RATE / 10;
const MIC_ONSET_RATIO: f32 = 2.25;
pub(super) const MAX_SAMPLES: usize = RATE * 30;

// Сразу после старта или возобновления микрофона первый звук «Стоп» может идти без паузы.
fn pad_short_command(pcm: &mut Pcm, model: &str, language: Option<&str>) {
    if pcm.is_empty()
        || pcm.len() > RATE
        || language != Some("ru")
        || !matches!(
            model.rsplit('/').next(),
            Some("gpt-4o-mini-transcribe" | "gpt-4o-transcribe")
        )
    {
        return;
    }
    let existing = pcm
        .iter()
        .take(MIC_PRE_ROLL)
        .take_while(|&&s| s == 0)
        .count();
    let missing = MIC_PRE_ROLL - existing;
    if missing > 0 {
        let len = pcm.len();
        pcm.resize(len + missing, 0);
        pcm.copy_within(..len, missing);
        pcm[..missing].fill(0);
    }
}
const SILENCE: usize = RATE * 2 / 5;
const PREVIEW_CHARS: usize = 512;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(100);

fn stream_rejected(message: &str) -> bool {
    let status = message
        .split_once(" (")
        .map_or(message, |(status, _)| status);
    matches!(status, "HTTP 400" | "HTTP 422" | "HTTP 501")
}

fn supports_streaming(endpoint: &url::Url, model: &str) -> bool {
    // RouterAI возвращает одну расшифровку JSON на весь аудиофайл.
    model != "whisper-1" && endpoint.host_str() != Some("routerai.ru")
}

#[derive(Clone)]
pub(super) struct Transcriber {
    billing: Billing,
    local: bool,
    timeout_secs: Option<u64>,
    transport: Transport,
    model: String,
    streaming: Arc<AtomicBool>,
}

impl Transcriber {
    pub fn new(
        profile: &ProfileConfig,
        key: Option<&str>,
        billing: Billing,
    ) -> Result<Self, ModelError> {
        let endpoint = profile.endpoint_url()?;
        let transport = Transport::new(endpoint, key, "authorization")?.with_http_headers(&billing);
        if transport.websocket() {
            return Err(ModelError::Config(
                "Transcription requires an HTTP endpoint".into(),
            ));
        }
        let model = profile
            .model_id()
            .ok_or_else(|| ModelError::Config("Transcription requires a model".into()))?;
        let url = url::Url::parse(endpoint)
            .map_err(|_| ModelError::Config("Invalid speech endpoint".into()))?;
        Ok(Self {
            billing,
            timeout_secs: profile.timeout_secs,
            local: super::loopback(&url),
            transport,
            streaming: Arc::new(AtomicBool::new(supports_streaming(&url, &model))),
            model,
        })
    }

    async fn transcribe(
        &self,
        ctx: &Ctx,
        mut pcm: Pcm,
        previews: Option<&Events<SpeechEvent>>,
        controlled: bool,
        can_upload: impl Fn() -> bool,
    ) -> Result<String, ModelError> {
        let try_stream = self.streaming.load(Ordering::Relaxed);
        let language = super::transcription_language(&self.billing);
        if controlled {
            pad_short_command(&mut pcm, &self.model, language);
        }
        let send = async |stream| {
            let boundary = Uuid::new_v4().simple().to_string();
            let request = self
                .transport
                .post("/audio/transcriptions")?
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(multipart(&boundary, &self.model, language, &pcm, stream));
            // Admission can wait behind another paid request. Recheck before
            // each attempt (including retry), but keep reading an admitted
            // response: it may contain a spoken Stop.
            let admitted = AtomicBool::new(false);
            let mut attempt = std::pin::pin!(BoundedWire::start(
                ctx,
                &self.billing,
                self.timeout_secs,
                Reports::Cumulative(None),
                || {
                    admitted.store(true, Ordering::Relaxed);
                    Ok(request)
                },
            ));
            std::future::poll_fn(|cx| {
                if !admitted.load(Ordering::Relaxed) && !can_upload() {
                    return std::task::Poll::Ready(Err(ModelError::Cancelled));
                }
                attempt.as_mut().poll(cx).map_err(|e| e.error)
            })
            .await
        };
        let (mut records, retried_without_streaming) = match send(try_stream).await {
            Ok(records) => (records, false),
            Err(ModelError::Http {
                status: 400 | 422 | 501,
                ..
            }) if try_stream => (send(false).await?, true),
            Err(ModelError::Transport(ref msg)) if try_stream && stream_rejected(msg) => {
                (send(false).await?, true)
            }
            Err(error) => return Err(error),
        };
        let mut text = String::new();
        let mut due = None;
        let mut dirty = false;
        loop {
            let mut next = std::pin::pin!(records.next());
            // Coalesce each burst without cancelling the pending record read.
            let record = match (controlled, previews, due) {
                (true, Some(events), Some(at)) => match timeout_at(at, &mut next).await {
                    Ok(record) => record,
                    Err(_) => {
                        events.emit(SpeechEvent::Partial(preview(&text))).await?;
                        due = None;
                        next.await
                    }
                },
                _ => next.await,
            };
            let Some(record) = record.map_err(|e| e.error)? else {
                break;
            };
            match record["type"].as_str() {
                Some("transcript.text.delta") => {
                    let delta = record["delta"].as_str().ok_or_else(invalid_response)?;
                    if let Some(events) = previews
                        && !delta.is_empty()
                    {
                        text.push_str(delta);
                        if text.len() > PREVIEW_CHARS * 4 {
                            text = preview(&text);
                        }
                        let now = Instant::now();
                        if controlled {
                            due.get_or_insert(now + PREVIEW_INTERVAL);
                        } else if due.is_none_or(|at| now >= at) {
                            events.emit(SpeechEvent::Partial(preview(&text))).await?;
                            due = Some(now + PREVIEW_INTERVAL);
                            dirty = false;
                        } else {
                            dirty = true;
                        }
                    }
                }
                Some("transcript.text.done") | None => {
                    let final_text = record["text"].as_str().ok_or_else(invalid_response)?;
                    if retried_without_streaming {
                        self.streaming.store(false, Ordering::Relaxed);
                    }
                    if let Some(events) = previews
                        && dirty
                    {
                        events.emit(SpeechEvent::Partial(preview(&text))).await?;
                    }
                    return Ok(final_text.into());
                }
                _ => {}
            }
        }
        Err(ModelError::Protocol(
            "Transcription ended without final text".into(),
        ))
    }
}

fn preview(text: &str) -> String {
    if let Some((index, ch)) = text.char_indices().rev().nth(PREVIEW_CHARS - 1)
        && index > 0
    {
        format!("…{}", &text[index + ch.len_utf8()..])
    } else {
        text.into()
    }
}

fn append_segment(text: &mut String, segment: &str) {
    if !text.is_empty()
        && !segment.is_empty()
        && !text.ends_with(char::is_whitespace)
        && !segment.starts_with(char::is_whitespace)
    {
        text.push(' ');
    }
    text.push_str(segment);
}

// Zero padding can share a block with a short clip. Keep it in the WAV
// and count the trailing samples toward the pause without diluting the RMS.
fn block_level(block: &[i16]) -> (f32, usize) {
    let Some(last) = block.iter().rposition(|&s| s != 0) else {
        return (0.0, block.len());
    };
    let first = block.iter().take_while(|&&s| s == 0).count();
    let signal = &block[first..=last];
    let energy: i64 = signal.iter().map(|&s| i64::from(s).pow(2)).sum();
    let rms = (energy as f32 / signal.len() as f32).sqrt();
    (rms, block.len() - last - 1)
}

#[derive(Default)]
struct LevelRun {
    low: f32,
    high: f32,
    samples: usize,
}

impl LevelRun {
    fn push(&mut self, level: f32, samples: usize) {
        self.low = if self.samples == 0 {
            level
        } else {
            self.low.min(level)
        };
        self.high = self.high.max(level);
        self.samples += samples;
    }

    fn steady(&self) -> bool {
        self.high <= self.low * 1.45
    }

    fn background(&self) -> f32 {
        ((self.low + self.high) * 0.5).clamp(MIC_MIN_FLOOR, MIC_MAX_FLOOR)
    }
}

struct VoiceGate {
    floor: f32,
    levels: LevelRun,
    peak: f32,
    pre_roll: VecDeque<i16>,
    controlled: bool,
    pending_samples: usize,
    in_speech: bool,
    quiet: usize,
    samples: Vec<i16>,
}

impl VoiceGate {
    fn new(controlled: bool) -> Self {
        Self {
            floor: if controlled { MIC_MIN_FLOOR } else { MIN_FLOOR },
            levels: LevelRun::default(),
            peak: 0.0,
            controlled,
            pre_roll: VecDeque::with_capacity(PRE_ROLL),
            pending_samples: 0,
            in_speech: false,
            quiet: 0,
            samples: Vec::new(),
        }
    }

    // A clip consisting of just one loud block can also be confirmed by
    // digital silence or EOF. A lone spike amid mic noise doesn't qualify.
    fn isolated_burst(&self) -> bool {
        self.pending_samples != 0 && self.pending_samples == self.pre_roll.len()
    }

    fn starts(&mut self, block: &[i16], level: f32) -> bool {
        if self.controlled {
            if self.mic_onset(block.len(), level) {
                self.peak = self.levels.high;
                self.levels = LevelRun::default();
                self.pending_samples = 0;
                return true;
            }
            self.pending_samples = self.levels.samples;
            self.buffer(block, MIC_PRE_ROLL + self.pending_samples);
            return false;
        }
        let loud = level >= 3.0 * self.floor;
        if (loud && self.pending_samples != 0) || (level == 0.0 && self.isolated_burst()) {
            self.pending_samples = 0;
            return true;
        }

        self.pending_samples = if loud { block.len() } else { 0 };
        // At startup the onset threshold can be below MAX_FLOOR. Let even
        // an unconfirmed peak in the ambient range inform the next block.
        if !loud || level <= MAX_FLOOR {
            // Adapt upward quickly within the ambient cap so a short warm-up noise
            // raises the noise floor before speech starts, while decaying slowly.
            let alpha = if level > self.floor { 0.40 } else { 0.05 };
            self.floor = (self.floor + alpha * (level - self.floor)).clamp(MIN_FLOOR, MAX_FLOOR);
        }
        if level == 0.0 {
            self.pre_roll.clear();
        } else {
            self.buffer(block, PRE_ROLL);
        }
        false
    }

    fn buffer(&mut self, block: &[i16], limit: usize) {
        let excess = (self.pre_roll.len() + block.len()).saturating_sub(limit);
        self.pre_roll.drain(..excess);
        self.pre_roll.extend(block);
    }

    fn mic_onset(&mut self, samples: usize, level: f32) -> bool {
        if level < MIC_ONSET_RATIO * self.floor {
            self.levels = LevelRun::default();
            let alpha = if level > self.floor { 0.4 } else { 0.1 };
            self.floor =
                (self.floor + alpha * (level - self.floor)).clamp(MIC_MIN_FLOOR, MIC_MAX_FLOOR);
            return false;
        }
        if (self.levels.high >= MIC_STRONG) != (level >= MIC_STRONG) {
            self.levels = LevelRun::default();
        }
        self.levels.push(level, samples);
        // Тихую речь отличаем по изменению громкости, ровный сигнал относим к фону.
        if (level >= MIC_STRONG && self.levels.samples >= 2 * BLOCK) || !self.levels.steady() {
            return true;
        }
        if self.levels.samples >= MIC_PRE_ROLL {
            self.floor = self.levels.background();
            self.levels = LevelRun::default();
        }
        false
    }

    fn quiet_block(&mut self, samples: usize, level: f32) -> bool {
        if level < 2.0 * self.floor {
            self.levels = LevelRun::default();
            self.quiet += samples;
            if self.controlled && self.quiet >= RATE / 10 && level < self.floor {
                self.floor = (self.floor * 0.9 + level * 0.1).max(MIC_MIN_FLOOR);
            }
            return true;
        }
        if !self.controlled {
            return false;
        }
        self.peak = self.peak.max(level);
        // При известном уровне фона не отрезаем более тихое продолжение речи.
        if level < MIC_STRONG
            && level * MIC_ONSET_RATIO < self.peak
            && (self.floor == MIC_MIN_FLOOR || level >= 3.0 * self.floor)
            && (self.quiet < MIC_WINDOW || self.levels.samples > 0)
        {
            self.levels.push(level, samples);
            if self.levels.steady() {
                // Ровный хвост не должен превращать короткий импульс в целую команду.
                self.quiet += samples;
                if self.levels.samples >= 8 * BLOCK {
                    self.floor = self.levels.background();
                    self.levels = LevelRun::default();
                }
                return true;
            }
        }
        self.levels = LevelRun::default();
        false
    }
}

enum Segment {
    Start,
    Early(Pcm),
    Retract,
    Upload { samples: Pcm, finish: bool },
}

fn segments(
    ctx: Ctx,
    mut pcm: Input<Pcm>,
    mut policy: Option<super::CapturePolicy>,
    local: bool,
) -> Output<(u64, Segment)> {
    output(ctx, move |events| async move {
        let mut gate = VoiceGate::new(policy.is_some());
        let eot = policy.as_mut().and_then(|p| p.eot.take());
        let forwarding = policy.as_mut().and_then(|p| p.gate.take());
        let mut epoch = 0;
        let mut previous_tail = Vec::new();
        let mut extended = false;
        let (early, silence, minimum, check) = policy.map_or((SILENCE, SILENCE, 0, None), |cfg| {
            (cfg.early, cfg.silence, cfg.minimum, cfg.check)
        });
        // Окна live-ввода по 10 мс совпадают с границей раннего распознавания в 250 мс.
        let window = if gate.controlled { MIC_WINDOW } else { BLOCK };
        let mut block = Vec::with_capacity(window);
        let mut speculative = false;
        let mut rolled = false;
        let mut voiced = 0;
        let mut frame = Vec::new().into_iter();
        loop {
            let mut eof = false;
            while block.len() < window {
                if let Some(sample) = frame.next() {
                    block.push(sample);
                    if gate.samples.len() + block.len() == MAX_SAMPLES {
                        break;
                    }
                    if gate.in_speech
                        && [
                            early,
                            if extended {
                                silence.saturating_mul(2)
                            } else {
                                silence
                            },
                        ]
                        .contains(&(gate.quiet + block.len()))
                        && block_level(&block).0 < 2.0 * gate.floor
                    {
                        break;
                    }
                } else if let Some(next) = pcm.next().await {
                    let Some(current) = open_epoch(forwarding.as_ref()) else {
                        continue;
                    };
                    if current != epoch {
                        // Never join pre-roll or an unfinished utterance across a closed gate.
                        epoch = current;
                        gate = VoiceGate::new(true);
                        block.clear();
                        previous_tail.clear();
                        extended = false;
                        speculative = false;
                        rolled = false;
                        voiced = 0;
                    }
                    tokio::task::consume_budget().await;
                    frame = next.into_iter();
                } else {
                    eof = true;
                    break;
                }
            }
            let emit = |segment| events.emit((epoch, segment));
            let (level, padding) = block_level(&block);
            if !gate.in_speech {
                let pending = gate.pending_samples;
                if !gate.starts(&block, level) {
                    gate.quiet = padding;
                    block.clear();
                    if !eof {
                        continue;
                    }
                    if !gate.isolated_burst() || minimum > 0 {
                        break;
                    }
                }
                voiced = pending;
                gate.samples.extend(gate.pre_roll.drain(..));
                if voiced >= minimum {
                    emit(Segment::Start).await?;
                }
            }
            gate.samples.extend_from_slice(&block);
            if !gate.quiet_block(block.len(), level) {
                let previous = voiced;
                voiced += block.len() - padding;
                if previous < minimum && voiced >= minimum {
                    emit(Segment::Start).await?;
                }
                gate.quiet = padding;
                extended = false;
                if speculative {
                    emit(Segment::Retract).await?;
                    speculative = false;
                }
            }
            block.clear();
            let full = gate.samples.len() >= MAX_SAMPLES;
            let mut pause = gate.quiet >= silence && check.is_none_or(|test| test(&gate.samples));
            if pause
                && voiced >= minimum
                && let Some(sidecar) = &eot
                && open_epoch(forwarding.as_ref()) == Some(epoch)
            {
                // A low probability can extend this pause once, never shorten
                // the configured silence or defer an utterance indefinitely.
                if !extended {
                    extended = !sidecar.complete(&previous_tail, &gate.samples).await;
                }
                pause = !extended || gate.quiet >= silence.saturating_mul(2);
            }
            gate.in_speech = !pause;
            if gate.controlled && full && !pause {
                if eot.is_some() {
                    previous_tail =
                        gate.samples[MAX_SAMPLES - crate::models::wire::turn::WINDOW..].to_vec();
                }
                emit(Segment::Upload {
                    samples: std::mem::take(&mut gate.samples),
                    finish: false,
                })
                .await?;
                rolled = true;
                speculative = false;
            } else if eof || full || pause {
                if gate.controlled && pause {
                    let keep = gate.quiet.min(MIC_PRE_ROLL).min(gate.samples.len());
                    gate.pre_roll
                        .extend(&gate.samples[gate.samples.len() - keep..]);
                }
                // Only a real pause can commit a live utterance. A quiet tail
                // across the WAV boundary needs no additional transcription.
                let has_voice = gate.samples.len() > gate.quiet;
                if (!gate.controlled || pause) && (rolled || has_voice) && voiced >= minimum {
                    if !has_voice {
                        gate.samples.clear();
                    }
                    emit(Segment::Upload {
                        samples: std::mem::take(&mut gate.samples),
                        finish: true,
                    })
                    .await?;
                } else if speculative || rolled {
                    emit(Segment::Retract).await?;
                }
                gate.samples.clear();
                speculative = false;
                rolled = false;
                extended = false;
                previous_tail.clear();
            } else if !speculative
                && local
                && early < silence
                && gate.quiet >= early.max(1)
                && voiced >= minimum
                && gate.samples.len() > gate.quiet
            {
                speculative = true;
                emit(Segment::Early(gate.samples.clone())).await?;
            }
            if eof {
                break;
            }
        }
        Ok(())
    })
}

// Keep the microphone draining even while a committed upload or a Decider
// is pending. Bound the queue by utterance events, not by tiny PCM packets.
fn continuous(mut segments: Output<(u64, Segment)>) -> Output<(u64, Segment)> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = tx.closed() => break,
                next = segments.next() => {
                    let Some(event) = next else { break };
                    if tx.send(event).await.is_err() { break; }
                }
            }
        }
    });
    futures::stream::poll_fn(move |cx| rx.poll_recv(cx)).boxed()
}

impl Speech for Transcriber {
    fn open(&self, ctx: Ctx, pcm: Input<Pcm>) -> Output<SpeechEvent> {
        super::capture(ctx, pcm, self.local, |ctx, pcm, policy| {
            self.recognize(ctx, pcm, policy)
        })
    }
}

#[derive(Default)]
struct Utterance {
    prefix: String,
    discard: bool,
    progress: Option<super::TranscriptionProgress>,
}

impl Utterance {
    fn report(&self, stage: TranscriptionStage) {
        if let Some(report) = &self.progress {
            report(stage);
        }
    }

    async fn upload(
        &mut self,
        upload: impl Future<Output = Result<String, ModelError>>,
        finish: bool,
        controlled: bool,
    ) -> Result<(), ModelError> {
        if finish {
            self.report(TranscriptionStage::Recognizing);
        }
        match upload.await {
            Ok(done) => append_segment(&mut self.prefix, &done),
            Err(ModelError::DeadlineExceeded) if controlled => {
                // Пропуск фрагмента отменяет всю фразу до следующей паузы.
                tracing::warn!("Speech upload timed out, dropping incomplete utterance");
                self.prefix.clear();
                self.discard = true;
                self.report(TranscriptionStage::TimedOut);
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn finish(&mut self) -> Option<String> {
        if std::mem::take(&mut self.discard) {
            return None;
        }
        if self.prefix.trim().is_empty() {
            self.report(TranscriptionStage::Empty);
        }
        Some(std::mem::take(&mut self.prefix))
    }
}

impl Transcriber {
    fn recognize(
        &self,
        ctx: Ctx,
        pcm: Input<Pcm>,
        mut policy: Option<super::CapturePolicy>,
    ) -> Output<SpeechEvent> {
        let controlled = policy.is_some();
        let progress = policy.as_mut().and_then(|p| p.progress.take());
        let forwarding = policy.as_ref().and_then(|p| p.gate.clone());
        let free = self.local
            && self
                .billing
                .route()
                .is_none_or(|r| matches!(r.tariff, None | Some(crate::models::Tariff::FreeLocal)));
        let chunks = segments(ctx.clone(), pcm, policy, free);
        let mut chunks = if controlled {
            continuous(chunks)
        } else {
            chunks
        };
        let client = self.clone();
        output(ctx.clone(), move |events| async move {
            let gate = forwarding.as_ref();
            let request = |samples, preview: bool, epoch| {
                client
                    .transcribe(
                        &ctx,
                        samples,
                        preview.then_some(&events),
                        controlled,
                        move || open_epoch(gate) == Some(epoch),
                    )
                    .boxed()
            };
            // Dropping this single speculative future cancels its HTTP request.
            let mut active: Option<BoxFuture<'_, Result<String, ModelError>>> = None;
            let mut text: Option<String> = None;
            let mut utterance = Utterance {
                progress,
                ..Default::default()
            };
            let mut epoch = 0;
            loop {
                let chunk = tokio::select! {
                    biased;
                    chunk = chunks.next() => chunk,
                    result = async { active.as_mut().unwrap().await }, if active.is_some() => {
                        active = None;
                        // Retry a failed speculative upload only at commit.
                        if let Ok(done) = result {
                            let mut hypothesis = preview(&utterance.prefix);
                            append_segment(&mut hypothesis, &done);
                            events.emit(SpeechEvent::Partial(preview(&hypothesis))).await?;
                            text = Some(done);
                        }
                        continue;
                    }
                };
                let Some((current, segment)) = chunk.transpose()? else {
                    return Ok(());
                };
                // The continuous segmenter can run ahead of HTTP and the Owner.
                if open_epoch(gate) != Some(current) {
                    continue;
                }
                if current != epoch {
                    epoch = current;
                    active = None;
                    text = None;
                    utterance.prefix.clear();
                    utterance.discard = false;
                }
                match segment {
                    Segment::Start => events.emit(SpeechEvent::SpeechStarted).await?,
                    Segment::Early(samples) => {
                        if !utterance.discard {
                            active = Some(request(samples, utterance.prefix.is_empty(), epoch));
                        }
                    }
                    Segment::Retract => {
                        active = None;
                        text = None;
                        events.emit(SpeechEvent::Partial(String::new())).await?;
                    }
                    Segment::Upload { samples, finish } => {
                        if let Some(done) = text.take() {
                            append_segment(&mut utterance.prefix, &done);
                        } else if !utterance.discard && !samples.is_empty() {
                            let show_preview = finish && utterance.prefix.is_empty();
                            let upload = active
                                .take()
                                .unwrap_or_else(|| request(samples, show_preview, epoch));
                            match utterance.upload(upload, finish, controlled).await {
                                Ok(()) => {}
                                Err(ModelError::Cancelled) if open_epoch(gate) != Some(epoch) => {
                                    continue;
                                }
                                Err(error) => return Err(error),
                            }
                        }
                        if finish {
                            if let Some(text) = utterance.finish() {
                                events.emit(SpeechEvent::Final(text)).await?;
                            }
                            events.emit(SpeechEvent::SpeechEnded).await?;
                        }
                    }
                }
            }
        })
    }
}

// The frozen reqwest feature set omits multipart. Each upload has a fresh
// boundary, model, optional language and stream fields, and a little-endian PCM WAV.
fn multipart(
    boundary: &str,
    model: &str,
    language: Option<&str>,
    pcm: &[i16],
    stream: bool,
) -> Vec<u8> {
    let field =
        |name: &str| format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"");
    let mut bytes = format!("{}\r\n\r\n{model}\r\n", field("model")).into_bytes();
    if let Some(language) = language {
        bytes.extend(format!("{}\r\n\r\n{language}\r\n", field("language")).bytes());
    }
    if stream {
        bytes.extend(format!("{}\r\n\r\ntrue\r\n", field("stream")).bytes());
    }
    bytes.extend(
        format!(
            "{}; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n",
            field("file")
        )
        .bytes(),
    );

    let size = (pcm.len() * 2) as u32;
    bytes.extend(b"RIFF");
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16_u32.to_le_bytes());
    bytes.extend(1_u16.to_le_bytes()); // PCM
    bytes.extend(1_u16.to_le_bytes()); // mono
    bytes.extend((RATE as u32).to_le_bytes());
    bytes.extend((RATE as u32 * 2).to_le_bytes());
    bytes.extend(2_u16.to_le_bytes());
    bytes.extend(16_u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    bytes.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    bytes.extend(format!("\r\n--{boundary}--\r\n").bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::speech::CapturePolicy;
    use futures::{TryStreamExt, stream};

    fn tone(levels: &[i16]) -> Pcm {
        levels
            .iter()
            .flat_map(|&rms| {
                (0..BLOCK).map(move |n| {
                    let phase = std::f32::consts::TAU * (n as f32 + 0.5) / 80.0;
                    (std::f32::consts::SQRT_2 * f32::from(rms) * phase.sin()).round() as i16
                })
            })
            .collect()
    }

    async fn live(audio: &[i16], packet: usize) -> Vec<Segment> {
        let ctx = Ctx {
            budget: None,
            memory: Default::default(),
            execution_mode: Default::default(),
            command_origin: None,
            session_id: "synthetic".into(),
            generation_id: 1,
            deadline: Instant::now() + Duration::from_secs(5),
            cancellation_token: Default::default(),
        };
        let policy = CapturePolicy {
            echo: None,
            progress: None,
            eot: None,
            hints: None,
            gate: None,
            early: RATE / 4,
            silence: RATE * 3 / 5,
            minimum: RATE / 10,
            check: None,
            restricted: None,
            local_only: false,
        };
        let frames: Vec<_> = audio.chunks(packet).map(<[_]>::to_vec).collect();
        segments(ctx, stream::iter(frames).boxed(), Some(policy), false)
            .map_ok(|(_, segment)| segment)
            .try_collect()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn live_cold_start_learns_hum_without_upload_or_losing_next_command() {
        for rms in [110, 189, 502, 513, 750, 900] {
            let hum = tone(&[rms, rms + 10, rms - 5, rms - 10, rms]).repeat(310);
            let voice = tone(&[2400; 10]);
            let pause = tone(&[rms; 30]);
            let clip = [hum, voice.clone(), pause.clone()].concat();
            let events = live(&clip, BLOCK).await;
            let [
                Segment::Start,
                Segment::Upload {
                    samples,
                    finish: true,
                },
            ] = &events[..]
            else {
                panic!("unexpected number of events at RMS {rms}: {}", events.len());
            };
            assert!(samples.ends_with(&[voice, pause].concat()));
            assert_eq!(samples.len(), 45 * BLOCK);
        }
    }

    #[tokio::test]
    async fn live_quiet_onset_retains_preroll_and_does_not_commit_a_mid_phrase_pause() {
        let lead = tone(&[24; 5]);
        let phrase = tone(&[112, 181, 139, 107, 151, 221, 110]);
        let pause = tone(&[22; 30]);
        let clip = [lead, phrase.clone(), tone(&[24; 17]), phrase, pause].concat();
        for size in [113, BLOCK, 960] {
            let events = live(&clip, size).await;
            let [
                Segment::Start,
                Segment::Upload {
                    samples,
                    finish: true,
                },
            ] = &events[..]
            else {
                panic!("unexpected number of events: {}", events.len());
            };
            assert_eq!(samples.len(), clip.len());
            assert_eq!(samples, &clip);
        }
    }

    #[test]
    fn short_command_padding_preserves_every_sample_and_never_touches_long_clips() {
        let samples = vec![0, 0, 100, -500, 300, 0];
        for model in [
            "gpt-4o-mini-transcribe",
            "openai/gpt-4o-mini-transcribe",
            "gpt-4o-transcribe",
            "openai/gpt-4o-transcribe",
        ] {
            let mut clip = samples.clone();
            pad_short_command(&mut clip, model, Some("ru"));
            assert_eq!(clip.len(), MIC_PRE_ROLL + samples.len() - 2);
            assert!(clip[..MIC_PRE_ROLL].iter().all(|&s| s == 0));
            assert!(clip.ends_with(&samples));
            for mut pcm in [clip, vec![1; RATE + 1], vec![]] {
                let original = pcm.clone();
                pad_short_command(&mut pcm, model, Some("ru"));
                assert_eq!(pcm, original);
            }
        }
    }

    #[test]
    fn short_command_padding_is_limited_to_russian_gpt_4o_transcription() {
        for (model, language) in [
            ("openai/gpt-4o-transcribe", Some("en")),
            ("gpt-4o-mini-transcribe", None),
            ("qwen/qwen-audio-3.1-asr-flash", Some("ru")),
            ("whisper-1", Some("ru")),
        ] {
            let mut clip = vec![800; RATE / 2];
            pad_short_command(&mut clip, model, language);
            assert_eq!(clip, vec![800; RATE / 2]);
        }
    }

    #[tokio::test]
    async fn live_immediate_speech_can_finish_on_a_steady_nonzero_background() {
        let voice = tone(&[2500; 10]);
        let clip = [voice, tone(&[380; 30])].concat();
        let events = live(&clip, BLOCK).await;
        assert!(
            matches!(events.as_slice(), [Segment::Start, Segment::Upload { samples, finish: true }] if *samples == clip)
        );
        let cut = live(&clip[..clip.len() - 1], BLOCK).await;
        assert!(matches!(cut.as_slice(), [Segment::Start]));
    }

    #[tokio::test]
    async fn live_short_burst_in_noise_never_starts_an_action() {
        let clip = [tone(&[520; 4]), tone(&[2400; 4]), tone(&[520; 40])].concat();
        assert!(live(&clip, BLOCK).await.is_empty());
    }

    #[tokio::test]
    async fn live_learned_background_keeps_quieter_syllables_after_a_loud_onset() {
        let speech = [tone(&[2200; 25]), tone(&[750; 40]), tone(&[2400; 6])].concat();
        let pause = tone(&[300; 30]);
        let clip = [tone(&[300; 50]), speech.clone(), pause.clone()].concat();
        let events = live(&clip, BLOCK).await;
        let [
            Segment::Start,
            Segment::Upload {
                samples,
                finish: true,
            },
        ] = &events[..]
        else {
            panic!("unexpected number of events: {}", events.len());
        };
        assert!(samples.ends_with(&[speech, pause].concat()));
    }

    #[tokio::test]
    async fn progress_reports_timeout_and_empty_text_without_reusing_a_stale_prefix() {
        use TranscriptionStage::*;
        use std::future::ready;

        let (tx, rx) = std::sync::mpsc::channel();
        let mut utterance = Utterance {
            progress: Some(Arc::new(move |stage| tx.send(stage).unwrap())),
            ..Default::default()
        };
        utterance
            .upload(ready(Ok("Нажми".into())), false, true)
            .await
            .unwrap();
        assert!(rx.try_recv().is_err());
        utterance
            .upload(ready(Err(ModelError::DeadlineExceeded)), true, true)
            .await
            .unwrap();
        assert_eq!(utterance.finish(), None);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Recognizing, TimedOut]);
        utterance
            .upload(ready(Ok(" ".into())), true, true)
            .await
            .unwrap();
        assert_eq!(utterance.finish().as_deref(), Some(" "));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Recognizing, Empty]);
        utterance
            .upload(ready(Ok("Открой папку".into())), true, true)
            .await
            .unwrap();
        assert_eq!(utterance.finish().as_deref(), Some("Открой папку"));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Recognizing]);
    }

    #[test]
    fn retry_only_recognized_http_statuses_with_or_without_details() {
        for status in ["HTTP 400", "HTTP 422", "HTTP 501"] {
            assert!(stream_rejected(status));
            assert!(stream_rejected(&format!("{status} (unsupported stream)")));
        }
        for other in [
            "HTTP 4000",
            "HTTP 401",
            "HTTP 503 (HTTP 422)",
            "HTTP request failed",
        ] {
            assert!(!stream_rejected(other));
        }
    }
}

#[cfg(test)]
mod router_tests {
    use super::*;

    #[test]
    fn routerai_audio_uses_multipart_without_stream_and_does_not_change_other_gateways() {
        let api = url::Url::parse("https://routerai.ru/api/v1").unwrap();
        let other = url::Url::parse("https://example.org/api/v1").unwrap();
        for model in [
            "openai/gpt-4o-mini-transcribe",
            "openai/gpt-4o-transcribe",
            "qwen/qwen-audio-3.1-asr-flash",
        ] {
            let form = multipart(
                "boundary",
                model,
                Some("ru"),
                &[0; 320],
                supports_streaming(&api, model),
            );
            let body = String::from_utf8_lossy(&form);
            assert!(
                body.contains(&format!("name=\"model\"\r\n\r\n{model}\r\n")),
                "{model}"
            );
            assert!(body.contains("name=\"language\"\r\n\r\nru\r\n"), "{model}");
            assert!(
                body.contains(
                    "name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF"
                ),
                "{model}"
            );
            assert!(!body.contains("name=\"stream\""), "{model}");
            assert!(supports_streaming(&other, model), "{model}");
        }
        assert!(!supports_streaming(&other, "whisper-1"));
    }
}
