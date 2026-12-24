use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::{
    StreamExt, TryStreamExt,
    stream::{self, BoxStream},
};
use tokio::{sync::mpsc, time::timeout};

use super::{AudioError, AudioTap, CaptureEvent, Pcm, VoiceDeviceState, microphone, unavailable};

// 32 пакета по 20 мс поглощают короткие задержки планировщика без ожидания в CoreAudio.
const CAPACITY: usize = 32;
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const PACKET_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) fn capture(
    tap: Option<Arc<AudioTap>>,
    state: Arc<Mutex<VoiceDeviceState>>,
) -> BoxStream<'static, Result<Pcm, AudioError>> {
    let (tx, rx) = mpsc::channel(CAPACITY);
    let (notify, events) = mpsc::channel(2);
    let open = tokio::task::spawn_blocking(move || microphone(tx, notify, tap));
    let mut starting = true;
    stream::once(async move {
        let device = timeout(OPEN_TIMEOUT, open)
            .await
            .map_err(|_| unavailable("CoreAudio microphone open timed out"))?
            .map_err(unavailable)?
            .map_err(unavailable)?;
        Ok::<_, AudioError>(packets(device, rx, events))
    })
    .try_flatten()
    .inspect(move |frame| {
        let next = match frame {
            Ok(_) if starting => VoiceDeviceState::Healthy,
            Ok(_) => return,
            Err(error) => VoiceDeviceState::Degraded {
                reason: error.to_string(),
            },
        };
        starting = false;
        *state.lock().unwrap_or_else(|e| e.into_inner()) = next;
    })
    .boxed()
}

fn packets<S: Send + 'static>(
    device: S,
    rx: mpsc::Receiver<Result<Pcm, AudioError>>,
    events: mpsc::Receiver<CaptureEvent>,
) -> BoxStream<'static, Result<Pcm, AudioError>> {
    stream::try_unfold((device, rx, events), |(device, mut rx, mut events)| async move {
        let packet = loop {
            tokio::select! {
                biased;
                event = events.recv() => match event {
                    Some(Ok(())) => continue,
                    Some(Err(error)) => return Err(AudioError::Capture(error.to_string())),
                    None => return Err(AudioError::Capture("CoreAudio disconnected".into())),
                },
                frame = rx.recv() => break frame.ok_or_else(|| AudioError::Capture("CoreAudio closed".into()))??,
                _ = tokio::time::sleep(PACKET_TIMEOUT) => {
                    return Err(AudioError::Capture("CoreAudio microphone stopped delivering PCM".into()));
                }
            }
        };
        Ok(Some((packet, (device, rx, events))))
    }).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::CAPTURE_SAMPLES;
    use cpal::{InputCallbackInfo, InputStreamTimestamp, StreamConfig, StreamInstant};

    #[tokio::test(start_paused = true)]
    async fn watchdog_requires_first_and_subsequent_packets_even_on_silent_input() {
        for silent in [false, true] {
            let (tx, rx) = mpsc::channel(1);
            let (notify, events) = mpsc::channel(2);
            let mut input = packets((), rx, events);
            if silent {
                notify.try_send(Ok(())).unwrap();
                tx.try_send(Ok(vec![0; CAPTURE_SAMPLES])).unwrap();
                assert_eq!(
                    input.try_next().await.unwrap().unwrap(),
                    vec![0; CAPTURE_SAMPLES]
                );
            }
            let start = tokio::time::Instant::now();
            assert!(matches!(
                input.try_next().await,
                Err(AudioError::Capture(_))
            ));
            assert_eq!(start.elapsed(), PACKET_TIMEOUT);
            assert!(tx.is_closed() && notify.is_closed());
            assert!(input.next().await.is_none());
        }
    }

    #[tokio::test]
    async fn overrun_discards_the_incomplete_command_instead_of_joining_frames() {
        let (tx, rx) = mpsc::channel(1);
        let (notify, events) = mpsc::channel(2);
        let config = StreamConfig {
            channels: 1,
            sample_rate: 16_000,
            buffer_size: cpal::BufferSize::Default,
        };
        let info = InputCallbackInfo::new(InputStreamTimestamp {
            capture: StreamInstant::ZERO,
            callback: StreamInstant::ZERO,
        });
        let mut callback = super::super::capture_callback(config, tx, notify, None);
        callback(&[1000i16; CAPTURE_SAMPLES * 2], &info);
        let mut input = packets((), rx, events);
        assert!(matches!(
            input.try_next().await,
            Err(AudioError::Capture(_))
        ));
        assert!(input.next().await.is_none());
    }

    #[tokio::test]
    async fn dropping_capture_immediately_releases_device_and_channels() {
        let (tx, rx) = mpsc::channel(1);
        let (notify, events) = mpsc::channel(2);
        let device = Arc::new(());
        let input = packets(device.clone(), rx, events);
        drop(input);
        assert!(tx.is_closed() && notify.is_closed());
        assert_eq!(Arc::strong_count(&device), 1);
    }
}
