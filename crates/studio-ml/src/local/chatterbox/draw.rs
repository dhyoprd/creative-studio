//! Which token comes next, drawn as the publisher's code draws it:
//! <https://github.com/resemble-ai/chatterbox/blob/cc812d31d4a9b05452a1b906b086f5417a4cbd4a/src/chatterbox/models/t3/t3.py>.

use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::RngCore;

/// The publisher's settings for Turbo.
const TEMPERATURE: f32 = 0.8;
/// How many of the likeliest tokens may come at all.
const LIKELIEST: usize = 1000;
/// Of those, the ones that it takes to be this sure.
const SURE: f64 = 0.95;
/// How much less likely a token gets by having been said.
const AGAIN: f32 = 1.2;

/// The token at `at` of the way through all that may come next, as `scores`
/// says how likely each is. It counts `said` against those that were.
pub(super) fn next(mut scores: Vec<f32>, said: &[i64], at: f64) -> i64 {
    for score in &mut scores {
        *score /= TEMPERATURE;
    }
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(a.cmp(&b)));
    for token in order.split_off(LIKELIEST.min(order.len())) {
        scores[token] = f32::NEG_INFINITY;
    }
    let likely: Vec<f32> = order.iter().map(|&token| scores[token]).collect();
    let odds = odds(&likely);
    let all: f64 = odds.iter().sum();
    let mut before = 0.0;
    for (&token, odds) in order.iter().zip(&odds) {
        // The one that makes it sure stays.
        if before / all >= SURE {
            scores[token] = f32::NEG_INFINITY;
        }
        before += odds;
    }
    // Only now, and whatever that does to the order.
    let mut said = said.to_vec();
    said.sort_unstable();
    said.dedup();
    for token in said {
        if let Some(score) = scores.get_mut(token as usize) {
            *score = match *score < 0.0 {
                true => *score * AGAIN,
                false => *score / AGAIN,
            };
        }
    }
    let odds = self::odds(&scores);
    let at = at * odds.iter().sum::<f64>();
    let mut sum = 0.0;
    let drawn = odds.iter().position(|odds| {
        sum += odds;
        sum > at
    });
    // Rounding can leave the end out of reach.
    let last = || odds.iter().rposition(|&odds| odds > 0.0);
    drawn.or_else(last).unwrap_or_default() as i64
}

/// How likely each is beside the others, not in shares of 1.
fn odds(scores: &[f32]) -> Vec<f64> {
    let most = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let odds = scores.iter().map(|&score| f64::from(score - most).exp());
    odds.collect()
}

/// A number from 0 to 1, without 1 itself.
pub(super) fn uniform(chance: &mut ChaCha20Rng) -> f64 {
    (chance.next_u64() >> 11) as f64 / (1_u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The scores of ten tokens that are this likely.
    fn scores(odds: [f32; 10]) -> Vec<f32> {
        odds.map(|odds| odds.ln() * TEMPERATURE).into()
    }

    #[test]
    fn it_draws_by_how_likely_each_is_and_leaves_out_what_is_not() {
        let scores = scores([0.5, 0.3, 0.17, 0.01, 0.01, 0.01, 0.0, 0.0, 0.0, 0.0]);
        let drawn = |at| next(scores.clone(), &[], at);
        // 0.97 of it is sure, so those of 0.01 never come.
        assert_eq!([drawn(0.0), drawn(0.51), drawn(0.52)], [0, 0, 1]);
        assert_eq!([drawn(0.82), drawn(0.83), drawn(0.999_999)], [1, 2, 2]);
    }

    #[test]
    fn what_was_said_is_less_likely_to_come_again() {
        let scores = scores([0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(next(scores.clone(), &[], 0.499), 0);
        // ln(0.5) × 1.2 is ln(0.435), so the other has 0.535 of it. That it was
        // said twice changes nothing more.
        assert_eq!(next(scores.clone(), &[0, 0], 0.46), 0);
        assert_eq!(next(scores.clone(), &[0, 0], 0.47), 1);
        assert_eq!(next(scores, &[6561], 0.499), 0, "one that isn't there");
    }
}
