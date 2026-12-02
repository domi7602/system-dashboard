use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct History {
    samples: VecDeque<(Instant, [Option<f32>; 6], bool)>,
}

#[derive(Clone, Copy)]
pub struct HistoryPoint {
    pub fraction: f32,
    pub value: Option<f32>,
    pub break_before: bool,
}

impl History {
    pub fn push(&mut self, time: Instant, values: [Option<f32>; 6], break_before: bool) {
        if self
            .samples
            .back()
            .is_some_and(|(last, _, _)| time <= *last)
        {
            return;
        }
        self.samples.push_back((time, values, break_before));
        while self
            .samples
            .front()
            .is_some_and(|(old, _, _)| time.duration_since(*old) > Duration::from_secs(15 * 60))
        {
            self.samples.pop_front();
        }
    }

    pub fn series(&self, metric: usize, minutes: u64) -> Vec<HistoryPoint> {
        let Some((end, _, _)) = self.samples.back() else {
            return Vec::new();
        };
        let window = Duration::from_secs(minutes * 60);
        self.samples
            .iter()
            .filter_map(|(time, values, break_before)| {
                let age = end.duration_since(*time);
                (age <= window).then(|| HistoryPoint {
                    fraction: ((window - age).as_secs_f64() / window.as_secs_f64()) as f32,
                    value: values[metric],
                    break_before: *break_before,
                })
            })
            .collect()
    }
}

pub fn accept_history_sample(
    resumed_at: &mut Option<Instant>,
    measured_at: Instant,
) -> Option<bool> {
    if resumed_at.is_some_and(|cutoff| measured_at <= cutoff) {
        return None;
    }
    Some(resumed_at.take().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_uses_elapsed_time_and_keeps_real_zero() {
        let t = Instant::now();
        let mut h = History::default();
        h.push(t, [Some(1.0); 6], false);
        h.push(t + Duration::from_secs(2), [Some(0.0); 6], false);
        h.push(t + Duration::from_secs(61), [None; 6], true);
        let s = h.series(2, 1);
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].fraction, s[0].value), (1.0 / 60.0, Some(0.0)));
        assert_eq!((s[1].fraction, s[1].value), (1.0, None));
        assert!(s[1].break_before);
    }

    #[test]
    fn history_retains_boundary_and_drops_expired_sample() {
        let t = Instant::now();
        let mut h = History::default();
        h.push(t, [Some(1.0); 6], false);
        h.push(t + Duration::from_secs(900), [Some(2.0); 6], false);
        assert_eq!(h.series(0, 15)[0].fraction, 0.0);
        h.push(t + Duration::from_secs(901), [Some(3.0); 6], false);
        assert_eq!(h.series(0, 15).len(), 2);
        assert_eq!(h.samples.len(), 2);
    }

    #[test]
    fn history_drops_stale_sample_after_resume() {
        let time = Instant::now();
        let mut resumed_at = Some(time);
        assert_eq!(accept_history_sample(&mut resumed_at, time), None);
        assert_eq!(resumed_at, Some(time));
        assert_eq!(
            accept_history_sample(&mut resumed_at, time + Duration::from_secs(1)),
            Some(true)
        );
        assert_eq!(
            accept_history_sample(&mut resumed_at, time + Duration::from_secs(2)),
            Some(false)
        );
    }
}
