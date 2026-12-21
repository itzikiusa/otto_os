//! Persist the same physical coordinates older Otto builds read. Perform
//! display selection and positioning in the shared AppKit point space.
use super::{clamp_frame, fit_frame, WinFrame};
use crate::native::{AppHandle, LogicalPosition, LogicalSize, Window};
use serde::{Deserialize, Serialize};

type Bounds = (i32, i32, u32, u32);
pub(crate) struct Displays {
    areas: Vec<Bounds>,
    scales: Vec<f64>,
}

/// One window whose coordinates were recovered after a monitor was removed (OT-38.20).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecoveredWindow {
    pub label: String,
    pub previous: WinFrame,
    pub recovered: WinFrame,
    pub reason: String,
}

/// Result of checking every open/saved window against currently attached displays (OT-38.20).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowRecoveryReport {
    pub recovered: Vec<RecoveredWindow>,
    pub unchanged: Vec<String>,
    pub display_count: usize,
}

impl Displays {
    pub(crate) fn current(app: &AppHandle) -> Self {
        let mut areas = Vec::new();
        let mut scales = Vec::new();
        for m in app.available_monitors().unwrap_or_default() {
            let scale = m.scale_factor();
            let work = m.work_area();
            let p = work.position.to_logical::<i32>(scale);
            let s = work.size.to_logical::<u32>(scale);
            areas.push((p.x, p.y, s.width, s.height));
            scales.push(scale);
        }
        Self { areas, scales }
    }

    /// Pre-Rune records have no scale. Interpret the old physical rectangle
    /// on each display and prefer a window with a reachable title bar and a
    /// plausible size. If several interpretations fit, prefer screen order.
    fn legacy_scale(&self, frame: &WinFrame) -> f64 {
        let (min_w, min_h) = if frame.label.starts_with(crate::popout::PREFIX) {
            (480., 360.)
        } else {
            (980., 640.)
        };
        let mut best = None;
        for (&scale, &(x, y, w, h)) in self.scales.iter().zip(&self.areas) {
            let dx = frame.x as f64 / scale - x as f64;
            let dy = frame.y as f64 / scale - y as f64;
            let width = frame.w as f64 / scale;
            let height = frame.h as f64 / scale;
            let score = (
                dx + width > 40. && dx < w as f64 - 40. && dy >= -40. && dy < h as f64 - 40.,
                width >= min_w && height >= min_h,
                dx >= 0. && dx + width <= w as f64 && dy + height <= h as f64,
            );
            if best.is_none_or(|(prev, _)| score > prev) {
                best = Some((score, scale));
            }
        }
        best.map_or(1., |(_, scale)| scale)
    }

    pub(crate) fn points(&self, mut frame: WinFrame) -> WinFrame {
        let scale = frame
            .scale
            .filter(|s| (0.5..=8.).contains(s))
            .unwrap_or_else(|| self.legacy_scale(&frame));
        frame.x = (frame.x as f64 / scale).round() as i32;
        frame.y = (frame.y as f64 / scale).round() as i32;
        frame.w = (frame.w as f64 / scale).round() as u32;
        frame.h = (frame.h as f64 / scale).round() as u32;
        frame.scale = Some(1.);
        frame
    }

    pub(crate) fn fit(&self, frame: &mut WinFrame) {
        clamp_frame(frame, &self.areas);
        fit_frame(frame, &self.areas);
    }

    pub(crate) fn restore(&self, saved: WinFrame) -> WinFrame {
        let mut frame = self.points(saved);
        // Retain a deliberately spanning layout when its title bar can still
        // be grabbed. Fit a relocated window to the remaining display.
        let prior = (frame.x, frame.y);
        clamp_frame(&mut frame, &self.areas);
        if (frame.x, frame.y) != prior {
            fit_frame(&mut frame, &self.areas);
        }
        frame
    }

    /// Recover any window left off-screen after a monitor is disconnected
    /// (OT-38.20). Multiple recovered windows receive a gentle +28 px cascade
    /// clamped inside the surviving display so none are hidden behind another.
    pub(crate) fn recover_after_monitor_removal(
        &self,
        frames: &[WinFrame],
    ) -> WindowRecoveryReport {
        let mut recovered = Vec::new();
        let mut unchanged = Vec::new();
        let mut cascade_index: i32 = 0;

        for saved in frames {
            let logical = self.points(saved.clone());
            let mut next = logical.clone();
            clamp_frame(&mut next, &self.areas);
            let moved_for_display = (next.x, next.y) != (logical.x, logical.y);
            if moved_for_display {
                if cascade_index > 0 {
                    next.x = next.x.saturating_add(cascade_index * 28);
                    next.y = next.y.saturating_add(cascade_index * 28);
                }
                fit_frame(&mut next, &self.areas);
                cascade_index += 1;
                recovered.push(RecoveredWindow {
                    label: saved.label.clone(),
                    previous: logical,
                    recovered: next,
                    reason: "Title bar was outside attached displays after monitor removal".into(),
                });
            } else {
                unchanged.push(saved.label.clone());
            }
        }

        WindowRecoveryReport {
            recovered,
            unchanged,
            display_count: self.areas.len(),
        }
    }
}

pub(crate) fn place(win: &Window, frame: &WinFrame) {
    debug_assert_eq!(frame.scale, Some(1.));
    let _ = win.set_size(LogicalSize::new(frame.w as f64, frame.h as f64));
    let _ = win.set_position(LogicalPosition::new(frame.x as f64, frame.y as f64));
}

#[cfg(test)]
mod tests {
    use super::*;
    fn displays() -> Displays {
        Displays {
            areas: vec![
                (0, 24, 1440, 876),
                (1440, 24, 1920, 1056),
                (-1920, -120, 1920, 1056),
            ],
            scales: vec![2., 1., 1.],
        }
    }
    #[test]
    fn placement_recovers_older_files_and_honors_explicit_scale_in_overlapping_pixels() {
        let old: WinFrame =
            serde_json::from_str(r#"{"label":"main","x":1700,"y":100,"w":1200,"h":760}"#).unwrap();
        let screens = displays();
        let recovered = screens.restore(old.clone());
        assert_eq!(
            (recovered.x, recovered.y, recovered.w, recovered.h),
            (1700, 100, 1200, 760)
        );
        let retina = WinFrame {
            scale: Some(2.),
            ..old.clone()
        };
        let restored = screens.restore(retina);
        assert_eq!(
            (restored.x, restored.y, restored.w, restored.h),
            (850, 50, 600, 380)
        );
        let left = screens.restore(WinFrame {
            x: -1740,
            y: -80,
            ..old
        });
        assert_eq!((left.x, left.y), (-1740, -80));
    }
    #[test]
    fn disconnected_display_recovers_in_the_remaining_work_area() {
        let saved = WinFrame {
            label: "w2".into(),
            x: 1800,
            y: 100,
            w: 1920,
            h: 1024,
            fullscreen: false,
            scale: Some(1.),
        };
        let screens = Displays {
            areas: vec![(0, 24, 1440, 876)],
            scales: vec![2.],
        };
        let restored = screens.restore(saved);
        assert_eq!(
            (restored.x, restored.y, restored.w, restored.h),
            (0, 24, 1440, 876)
        );
    }

    #[test]
    fn monitor_removal_recovers_multiple_offscreen_windows_without_stacking_identically() {
        let surviving = Displays {
            areas: vec![(0, 24, 1440, 876)],
            scales: vec![2.],
        };
        let frames = vec![
            WinFrame {
                label: "main".into(),
                x: 80,
                y: 80,
                w: 1000,
                h: 700,
                fullscreen: false,
                scale: Some(1.),
            },
            WinFrame {
                label: "w2".into(),
                x: 2200,
                y: 120,
                w: 1100,
                h: 720,
                fullscreen: false,
                scale: Some(1.),
            },
            WinFrame {
                label: "w3".into(),
                x: 2400,
                y: 160,
                w: 1100,
                h: 720,
                fullscreen: false,
                scale: Some(1.),
            },
        ];
        let report = surviving.recover_after_monitor_removal(&frames);
        assert_eq!(report.unchanged, vec!["main"]);
        assert_eq!(report.recovered.len(), 2);
        let r0 = &report.recovered[0].recovered;
        let r1 = &report.recovered[1].recovered;
        assert!(r0.x >= 0 && r0.x + r0.w as i32 <= 1440);
        assert!(r1.x >= 0 && r1.x + r1.w as i32 <= 1440);
        assert_ne!((r0.x, r0.y), (r1.x, r1.y), "cascaded so neither is hidden");
    }
}
