//! Exact rational time, never f64 seconds (ADR-0015).
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rational {
    pub num: i64,
    pub den: u32,
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Rational {
    pub const ZERO: Rational = Rational { num: 0, den: 1 };
    pub fn new(num: i64, den: u32) -> Self {
        assert!(den != 0);
        let g = gcd(num.unsigned_abs(), den as u64).max(1);
        Rational { num: num / g as i64, den: (den as u64 / g) as u32 }
    }
    pub fn secs(s: i64) -> Self {
        Rational::new(s, 1)
    }
    pub fn add(self, o: Rational) -> Self {
        Rational::new(self.num * o.den as i64 + o.num * self.den as i64, self.den * o.den)
    }
    pub fn mul_int(self, k: i64) -> Self {
        Rational::new(self.num * k, self.den)
    }
    /// Seconds per frame at this rate (rate is frames per second).
    pub fn recip(self) -> Self {
        assert!(self.num > 0);
        Rational::new(self.den as i64, self.num as u32)
    }
    pub fn lt(self, o: Rational) -> bool {
        (self.num as i128) * (o.den as i128) < (o.num as i128) * (self.den as i128)
    }
    /// Only for interpolation weights, never stored.
    pub fn to_f64_lossy(self) -> f64 {
        self.num as f64 / self.den as f64
    }
}
impl fmt::Debug for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

/// Fixed Timeline / media frame rate, e.g. 24000/1001.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EditRate(pub Rational);

impl EditRate {
    pub fn frame_time(self, frame: i64) -> Rational {
        self.0.recip().mul_int(frame)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: Rational,
    pub duration: Rational,
}
