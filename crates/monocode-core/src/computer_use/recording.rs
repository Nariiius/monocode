//! Explicit, selected-window demonstrations. Native hooks retain no events
//! outside that window and only decode text after an accessibility safety check.
use super::*;
use std::sync::Weak;
#[cfg(target_os = "macos")]
mod mac;

pub(super) struct Capture {
    stopped: Arc<AtomicBool>,
}
impl Capture {
    pub fn start(
        controller: Weak<Controller>,
        epoch: u64,
        window: WindowInfo,
    ) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            mac::start(controller, epoch, window)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (controller, epoch, window);
            Err("Desktop demonstrations currently require macOS".into())
        }
    }
    pub fn active(&self) -> bool {
        !self.stopped.load(Ordering::SeqCst)
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

/// The native listener supplies only sanitized actions. Missing actions are
/// explicit manual steps; keyboard data is never attached to them.
pub(super) fn append(
    controller: &Controller,
    epoch: u64,
    window: &WindowInfo,
    action: Option<Action>,
) -> bool {
    if !controller.enabled() || controller.epoch.load(Ordering::SeqCst) != epoch {
        return false;
    }
    let Ok(mut state) = controller.state.lock() else {
        return false;
    };
    if state.owner.as_deref() != Some("local") {
        return false;
    }
    let Some((start, workflow)) = &mut state.workflow else {
        return false;
    };
    if workflow.steps.len() >= 1000 || start.elapsed() > Duration::from_secs(30 * 60) {
        return false;
    }
    let at_ms = start.elapsed().as_millis() as u64;
    let mut step = if let Some(action) = action {
        recorded_step(
            &action,
            at_ms,
            Some(Target {
                app: window.app.clone(),
                role: "window".into(),
                label: window.title.clone(),
            }),
        )
    } else {
        // Coalesce repeated keys into one redacted step, without retaining
        // their key codes, length, labels, or text.
        if workflow
            .steps
            .last()
            .is_some_and(|step| step.manual && at_ms.saturating_sub(step.at_ms) < 1000)
        {
            return true;
        }
        Step {
            at_ms,
            class: "credential".into(),
            summary: "Manual keyboard entry (secure or unverified field); contents omitted".into(),
            action: None,
            manual: true,
            target: None,
            window_bounds: None,
        }
    };
    step.window_bounds = Some([window.x, window.y, window.width, window.height]);
    workflow.steps.push(step);
    true
}

pub(super) fn translate_pointer(
    action: &mut Action,
    original: [f64; 4],
    current: &WindowInfo,
) -> Result<(), String> {
    let (x, y) = match action {
        Action::Click { x, y, .. } | Action::Pointer { x, y, .. } => (x, y),
        _ => return Ok(()),
    };
    if original.iter().any(|v| !v.is_finite())
        || original[2] <= 0.
        || original[3] <= 0.
        || !x.is_finite()
        || !y.is_finite()
    {
        return Err("Invalid recorded pointer position".into());
    }
    let (rx, ry) = (
        (*x - original[0]) / original[2],
        (*y - original[1]) / original[3],
    );
    if !(0.0..=1.0).contains(&rx) || !(0.0..=1.0).contains(&ry) {
        return Err("Recorded pointer is outside its window".into());
    }
    *x = current.x + rx * current.width;
    *y = current.y + ry * current.height;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target() -> WindowInfo {
        WindowInfo {
            id: 42,
            pid: 10,
            app: "Example".into(),
            title: "Document".into(),
            x: 100.,
            y: 100.,
            width: 400.,
            height: 200.,
        }
    }
    #[test]
    fn demonstration_steps_keep_window_identity_but_never_secret_key_data() {
        let root = tempfile::tempdir().unwrap();
        let c = Controller::new(root.path().into());
        c.grant("local").unwrap();
        c.record("demo").unwrap();
        let epoch = c.epoch.load(Ordering::SeqCst);
        assert!(append(
            &c,
            epoch,
            &target(),
            Some(Action::Click {
                pid: 10,
                x: 200.,
                y: 150.
            })
        ));
        assert!(append(&c, epoch, &target(), None));
        assert!(append(&c, epoch, &target(), None));
        let workflow = c.finish_recording().unwrap();
        assert_eq!(workflow.steps.len(), 2);
        assert_eq!(workflow.steps[0].target.as_ref().unwrap().app, "Example");
        assert_eq!(
            workflow.steps[0].window_bounds,
            Some([100., 100., 400., 200.])
        );
        assert!(
            workflow.steps[1].manual
                && workflow.steps[1].action.is_none()
                && workflow.steps[1].target.is_none()
        );
        assert!(c.replay("local", &workflow).is_err());
        assert!(!append(
            &c,
            epoch,
            &target(),
            Some(Action::Wait { milliseconds: 0 })
        ));
    }
    #[test]
    fn stop_and_owner_transfer_invalidate_demonstration_and_preserve_timeline() {
        let root = tempfile::tempdir().unwrap();
        let c = Controller::new(root.path().into());
        c.grant("local").unwrap();
        c.record("demo").unwrap();
        let epoch = c.epoch.load(Ordering::SeqCst);
        assert!(append(
            &c,
            epoch,
            &target(),
            Some(Action::Wait { milliseconds: 0 })
        ));
        c.stop();
        assert!(!c.recording());
        assert_eq!(c.last_recording().unwrap().steps.len(), 1);
        assert!(!append(&c, epoch, &target(), None));
        c.grant("local").unwrap();
        c.record("again").unwrap();
        let epoch = c.epoch.load(Ordering::SeqCst);
        c.grant("agent").unwrap();
        assert!(!append(&c, epoch, &target(), None));
        assert!(!c.recording());
    }
    #[test]
    fn bounded_recording_and_relative_pointer_replay() {
        let root = tempfile::tempdir().unwrap();
        let c = Controller::new(root.path().into());
        c.grant("local").unwrap();
        c.record("demo").unwrap();
        let epoch = c.epoch.load(Ordering::SeqCst);
        for _ in 0..1000 {
            assert!(append(
                &c,
                epoch,
                &target(),
                Some(Action::Wait { milliseconds: 0 })
            ));
        }
        assert!(!append(
            &c,
            epoch,
            &target(),
            Some(Action::Wait { milliseconds: 0 })
        ));
        let mut action = Action::Click {
            pid: 10,
            x: 200.,
            y: 150.,
        };
        let mut window = target();
        window.x = 500.;
        window.y = 600.;
        window.width = 800.;
        window.height = 400.;
        translate_pointer(&mut action, [100., 100., 400., 200.], &window).unwrap();
        assert!(matches!(
            action,
            Action::Click {
                x: 700.,
                y: 700.,
                ..
            }
        ));
        let mut invalid = Action::Click {
            pid: 10,
            x: -1.,
            y: 150.,
        };
        assert!(translate_pointer(&mut invalid, [100., 100., 400., 200.], &window).is_err());
    }
}
