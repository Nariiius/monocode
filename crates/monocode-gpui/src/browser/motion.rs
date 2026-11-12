//! Retargetable disclosure motion using the same spring as Monocode panes.
use crate::pane_motion::PaneSlide;
use std::time::Instant;
#[derive(Default)]
pub(super) struct Disclosure {
    target: bool,
    settled: f32,
    slide: Option<PaneSlide>,
}
impl Disclosure {
    pub fn sample(&mut self, open: bool, now: Instant, reduced: bool) -> (f32, bool) {
        if reduced {
            self.target = open;
            self.settled = f32::from(open);
            self.slide = None;
            return (self.settled, false);
        }
        if self.target != open {
            self.target = open;
            self.slide = Some(self.slide.as_ref().map_or_else(
                || PaneSlide::new(self.settled, f32::from(open), 280.),
                |slide| slide.retarget(f32::from(open), now),
            ));
        }
        if let Some(slide) = &self.slide {
            let (value, done) = slide.at(now);
            if done {
                self.settled = f32::from(self.target);
                self.slide = None;
                (self.settled, false)
            } else {
                (value.clamp(0., 1.), true)
            }
        } else {
            (self.settled, false)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn disclosures_keep_closing_frames_and_reverse_without_jumping() {
        let mut motion = Disclosure::default();
        let now = Instant::now();
        assert_eq!(motion.sample(true, now, false), (0., true));
        let (mid, _) = motion.sample(true, now + Duration::from_millis(40), false);
        assert!(mid > 0. && mid < 1.);
        assert_eq!(
            motion
                .sample(false, now + Duration::from_millis(40), false)
                .0,
            mid
        );
        let (closing, _) = motion.sample(false, now + Duration::from_millis(70), false);
        assert!(closing > 0. && closing < mid);
        assert_eq!(
            motion.sample(false, now + Duration::from_secs(2), false),
            (0., false)
        );
        assert_eq!(
            motion.sample(true, now + Duration::from_secs(3), true),
            (1., false)
        );
        assert_eq!(
            motion.sample(false, now + Duration::from_secs(3), true),
            (0., false)
        );
    }
}
