use freedive::{
    config::AppConfig,
    control::ExecutionMode,
    desktop::{Capabilities, CaptureRequest, DesktopBackend, DesktopError},
};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.code())]
pub(crate) enum AccessError {
    NoDisplay,
    Capture,
    Post,
    Monitor,
}

impl AccessError {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::NoDisplay => "no_display",
            Self::Capture => "permission_capture",
            Self::Post => "permission_post",
            Self::Monitor => "permission_monitor",
        }
    }
}

fn permissions(caps: Capabilities, mode: ExecutionMode) -> Result<(), AccessError> {
    if !caps.capture || !caps.capture_exclusion {
        return Err(AccessError::Capture);
    }
    if !caps.physical_input_monitoring || caps.intervention.is_none() {
        return Err(AccessError::Monitor);
    }
    if matches!(mode, ExecutionMode::Standard | ExecutionMode::StepConfirm) && !caps.input_injection
    {
        return Err(AccessError::Post);
    }
    Ok(())
}

async fn verify(
    desktop: &dyn DesktopBackend,
    app: &AppConfig,
    arm: impl FnOnce() -> Result<(), DesktopError> + Send + 'static,
) -> Result<(), AccessError> {
    permissions(desktop.capabilities(), app.control.execution_mode)?;
    desktop
        .configure_exclusions(&app.privacy.excluded_apps)
        .map_err(|_| AccessError::Capture)?;
    // Проверочный кадр остаётся локальным и не попадает в историю наблюдений.
    let request = CaptureRequest {
        monitor_id: app.control.monitor_id.clone(),
        max_size: Some((64, 64)),
    };
    tokio::time::timeout(Duration::from_secs(5), desktop.observe_passive(request))
        .await
        .map_err(|_| AccessError::Capture)?
        .map_err(|_| AccessError::Capture)?;
    tokio::task::spawn_blocking(arm)
        .await
        .map_err(|_| AccessError::Monitor)?
        .map_err(|_| AccessError::Monitor)
}

#[cfg(target_os = "macos")]
pub(crate) async fn desktop(
    app: &AppConfig,
) -> Result<std::sync::Arc<dyn DesktopBackend>, AccessError> {
    let desktop = freedive::desktop::MacDesktop::when_active()
        .map_err(|_| AccessError::Capture)?
        .ok_or(AccessError::NoDisplay)?;
    let monitor = desktop.clone();
    verify(&desktop, app, move || monitor.prepare_input_monitor()).await?;
    let panel = unsafe { libc::getppid() };
    if panel <= 1 {
        return Err(AccessError::Monitor);
    }
    Ok(std::sync::Arc::new(desktop.with_controller(panel as u32)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use freedive::desktop::FakeDesktop;

    #[test]
    fn permission_errors_distinguish_the_missing_capability() {
        assert_eq!(AccessError::NoDisplay.code(), "no_display");
        let all = FakeDesktop::new().capabilities();
        let mut caps = all;
        caps.input_injection = false;
        for mode in [ExecutionMode::Standard, ExecutionMode::StepConfirm] {
            assert_eq!(
                permissions(caps, mode).unwrap_err().code(),
                "permission_post"
            );
        }
        for mode in [ExecutionMode::DryRun, ExecutionMode::Guide] {
            permissions(caps, mode).unwrap();
        }
        let mut caps = all;
        caps.physical_input_monitoring = false;
        assert_eq!(
            permissions(caps, ExecutionMode::Guide),
            Err(AccessError::Monitor)
        );
        let mut caps = all;
        caps.intervention = None;
        assert_eq!(
            permissions(caps, ExecutionMode::Standard),
            Err(AccessError::Monitor)
        );
        let mut caps = all;
        caps.capture = false;
        assert_eq!(
            permissions(caps, ExecutionMode::Guide),
            Err(AccessError::Capture)
        );
        let mut caps = all;
        caps.capture_exclusion = false;
        assert_eq!(
            permissions(caps, ExecutionMode::Standard),
            Err(AccessError::Capture)
        );
    }

    #[tokio::test]
    async fn passive_probe_does_not_publish_a_frame_or_act() {
        let desktop = FakeDesktop::new();
        let mut app = AppConfig::default();
        app.control.monitor_id = Some("primary".into());
        verify(&desktop, &app, || Ok(())).await.unwrap();
        assert!(desktop.observations().is_empty());
        assert!(desktop.observation_metadata().is_empty());
        assert!(desktop.recorded().is_empty());
        assert_eq!(
            desktop
                .observe(CaptureRequest::default())
                .await
                .unwrap()
                .observation_id,
            1
        );
    }

    #[tokio::test]
    async fn invalid_display_and_excluded_app_stop_before_monitoring() {
        let desktop = FakeDesktop::new();
        let mut app = AppConfig::default();
        app.control.monitor_id = Some("missing".into());
        let result = verify(&desktop, &app, || panic!()).await;
        assert_eq!(result.unwrap_err().code(), "permission_capture");
        app.control.monitor_id = None;
        app.privacy.excluded_apps = vec!["Fake".into()];
        desktop.set_windows(Some(vec![]));
        assert_eq!(
            verify(&desktop, &app, || panic!()).await,
            Err(AccessError::Capture)
        );
    }

    #[tokio::test]
    async fn advertised_monitor_permission_does_not_prove_tap_installation() {
        let result = verify(&FakeDesktop::new(), &AppConfig::default(), || {
            Err(DesktopError::Unavailable("CGEventTapCreate".into()))
        })
        .await;
        assert_eq!(result.unwrap_err().code(), "permission_monitor");
    }
}
