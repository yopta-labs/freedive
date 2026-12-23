//! Reproducible observation-to-click timing on a virtual display.
use std::time::{Duration, Instant};

use freedive::{
    config::ControlSettings,
    control::ActionPacing,
    desktop::{
        CaptureRequest, DesktopBackend, DesktopError, FakeDesktop, MonitorInfo, MouseButton,
        NormPoint, Primitive, Rect,
    },
};
use image::{Rgba, RgbaImage};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    width: 2560,
    height: 1440,
};
const TARGET: Rgba<u8> = Rgba([0, 255, 0, 255]);

#[derive(Debug, Serialize)]
struct Timings {
    p50_ms: f64,
    p95_ms: f64,
}

fn timings(values: &mut [Duration]) -> Timings {
    values.sort_unstable();
    let percentile =
        |p: usize| values[(p * values.len()).div_ceil(100) - 1].as_micros() as f64 / 1000.0;
    Timings {
        p50_ms: percentile(50),
        p95_ms: percentile(95),
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    scenario: &'static str,
    pacing: ActionPacing,
    hits: u32,
    samples: u32,
    observe: Timings,
    locate: Timings,
    click: Timings,
    total: Timings,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "Virtual display, no model or network. Hits {}/{} ({:?})",
            self.hits, self.samples, self.pacing
        )?;
        writeln!(f, "{:<18}{:>10}{:>10}", "Stage", "p50 ms", "p95 ms")?;
        for (label, stats) in [
            ("Observe + resize", &self.observe),
            ("Find target", &self.locate),
            ("Click", &self.click),
            ("Total", &self.total),
        ] {
            writeln!(f, "{label:<18}{:>10.2}{:>10.2}", stats.p50_ms, stats.p95_ms)?;
        }
        Ok(())
    }
}

fn scene(seed: &mut u32) -> RgbaImage {
    let mut next = |size| {
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        16 + (*seed >> 8) % (size - 31)
    };
    let (x, y) = (next(SCREEN.width), next(SCREEN.height));
    let mut frame = RgbaImage::from_pixel(SCREEN.width, SCREEN.height, Rgba([29, 33, 45, 255]));
    for row in y - 16..y + 16 {
        for col in x - 16..x + 16 {
            frame.put_pixel(col, row, TARGET);
        }
    }
    frame
}

fn locate(frame: &RgbaImage) -> Result<NormPoint, DesktopError> {
    let (width, height) = frame.dimensions();
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    for (i, px) in frame.as_raw().as_chunks::<4>().0.iter().enumerate() {
        if px[1] > 200 && px[0] < 40 && px[2] < 40 {
            let (x, y) = (i as u32 % width, i as u32 / width);
            left = left.min(x);
            top = top.min(y);
            right = right.max(x);
            bottom = bottom.max(y);
        }
    }
    if left == width {
        return Err(DesktopError::Backend(
            "No green target in observation".into(),
        ));
    }
    NormPoint::from_pixel(
        Rect {
            x: 0,
            y: 0,
            width,
            height,
        },
        ((left + right) / 2) as i32,
        ((top + bottom) / 2) as i32,
    )
}

pub async fn run(samples: u32, pacing: Option<ActionPacing>) -> Result<Report, DesktopError> {
    if !(1..=1000).contains(&samples) {
        return Err(DesktopError::InvalidInput(
            "Expected 1 to 1000 samples".into(),
        ));
    }
    let pacing = pacing.unwrap_or_else(|| ControlSettings::default().pacing);
    let desktop = FakeDesktop::with_monitors(vec![MonitorInfo {
        id: "virtual".into(),
        bounds: SCREEN,
        scale_factor: 2.0,
        primary: true,
        work_area: None,
    }])?;
    let mut seed = 20261224;
    let (mut observe, mut locate_times, mut click, mut total) = (vec![], vec![], vec![], vec![]);
    for index in 0..=samples {
        desktop.set_frame(scene(&mut seed))?;
        let start = Instant::now();
        let observation = desktop
            .observe(CaptureRequest {
                max_size: Some((1280, 720)),
                monitor_id: None,
            })
            .await?;
        let observed = Instant::now();
        let point = locate(&observation.frame)?;
        let found = Instant::now();
        let action = Primitive::Click {
            point,
            button: MouseButton::Left,
            count: 1,
        };
        desktop
            .apply_paced(
                observation.observation_id,
                action.clone(),
                pacing,
                CancellationToken::new(),
            )
            .await?;
        let finished = Instant::now();
        let after = desktop.observe_passive(CaptureRequest::default()).await?;
        let pointer = after
            .pointer
            .ok_or_else(|| DesktopError::Backend("No pointer".into()))?;
        let (x, y) = pointer.point.to_pixel(after.bounds)?;
        if pointer.left
            || after.frame.get_pixel(x as u32, y as u32) != &TARGET
            || desktop.recorded().last() != Some(&action)
        {
            return Err(DesktopError::Backend(format!(
                "Missed target on trial {index}"
            )));
        }
        if index != 0 {
            observe.push(observed - start);
            locate_times.push(found - observed);
            click.push(finished - found);
            total.push(finished - start);
        }
    }
    Ok(Report {
        scenario: "virtual-2560x1440-to-1280x720-green-target-v1",
        pacing,
        hits: samples,
        samples,
        observe: timings(&mut observe),
        locate: timings(&mut locate_times),
        click: timings(&mut click),
        total: timings(&mut total),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_image_cannot_trigger_click() {
        assert!(locate(&RgbaImage::new(10, 10)).is_err());
    }

    #[test]
    fn nearest_rank_includes_slowest_for_small_runs() {
        let mut values = [3, 5, 2, 1, 4].map(Duration::from_millis);
        let result = timings(&mut values);
        assert_eq!((result.p50_ms, result.p95_ms), (3., 5.));
    }

    #[tokio::test]
    async fn virtual_target_is_hit_with_the_application_default() {
        let result = run(1, None).await.unwrap();
        assert_eq!(result.hits, 1);
        assert_eq!(result.pacing, ActionPacing::Fast);
        assert!(run(0, None).await.is_err());
    }
}
