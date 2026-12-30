use crate::NEVER;

const TIME_BITS: u32 = 42;
const TIME: i64 = (1 << TIME_BITS) - 1;
const LONGEST_DELAY: i64 = (1 << (i64::BITS - 1 - TIME_BITS)) - 1;

#[derive(Clone, Copy)]
pub struct End(i64);

impl End {
    pub fn new(time: i64) -> End {
        End(time)
    }

    pub fn later(self, time: i64) -> Option<End> {
        let held = self.held();
        let range = held..=held.saturating_add(LONGEST_DELAY);
        let fits = range.contains(&time) && time <= TIME;
        fits.then(|| End::delayed(time, time - held))
    }

    fn delayed(time: i64, delay: i64) -> End {
        let mark = i64::from(delay > 0) << (i64::BITS - 1);
        End(mark | delay << TIME_BITS | time)
    }

    fn is_delayed(self) -> bool {
        self.0 < 0 && self.0 != NEVER
    }

    pub fn time(self) -> i64 {
        if self.is_delayed() {
            self.0 & TIME
        } else {
            self.0
        }
    }

    pub fn held(self) -> i64 {
        let delay = self.0 >> TIME_BITS & LONGEST_DELAY;
        self.time() - delay * i64::from(self.is_delayed())
    }
}
