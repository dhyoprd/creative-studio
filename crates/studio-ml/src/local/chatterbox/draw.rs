//! Which token comes next, drawn as the publisher's code draws it for each of
//! the Models:
//! <https://github.com/resemble-ai/chatterbox/blob/cc812d31d4a9b05452a1b906b086f5417a4cbd4a/src/chatterbox/models/t3/t3.py>.

use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::RngCore;

use super::START;

/// The publisher's settings, which both Models share.
const TEMPERATURE: f32 = 0.8;
/// How much less likely a token gets by having been said.
const AGAIN: f32 = 1.2;
/// How many of the likeliest tokens may come at all, by Turbo.
const LIKELIEST: usize = 1000;
/// Of those, the ones that it takes to be this sure.
const SURE: f64 = 0.95;
/// How much Multilingual leans from what comes without a text to what comes
/// with it, and beyond.
const GUIDANCE: f32 = 0.5;
/// How likely a token has to be by it, as a share of the likeliest.
const LEAST: f64 = 0.05;

/// The token at `at` of the way through all that Turbo may say next, as
/// `scores` says how likely each is. It counts `said` against those that were.
pub(super) fn turbo(mut scores: Vec<f32>, said: &[i64], at: f64) -> i64 {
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
    // Only now, and whatever that does to the order. At first there is only the
    // token that speech starts from.
    count_against(if said.is_empty() { &[START] } else { said }, &mut scores);
    drawn(&self::odds(&scores), at)
}

/// The same for Multilingual, by the scores for what comes `with` the text and
/// `without` it.
pub(super) fn multilingual(with: &[f32], without: &[f32], said: &[i64], at: f64) -> i64 {
    let both = with.iter().zip(without);
    let mut scores: Vec<f32> = both
        .map(|(with, without)| with + GUIDANCE * (with - without))
        .collect();
    count_against(&[&[START], said].concat(), &mut scores);
    for score in &mut scores {
        *score /= TEMPERATURE;
    }
    // The likeliest has odds of 1.
    let mut odds = odds(&scores);
    for odds in &mut odds {
        if *odds < LEAST {
            *odds = 0.0;
        }
    }
    drawn(&odds, at)
}

/// Makes the tokens that were `said` less likely, each once.
fn count_against(said: &[i64], scores: &mut [f32]) {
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
}

/// The token at `at` of the way through all, each as wide as its odds.
fn drawn(odds: &[f64], at: f64) -> i64 {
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
        let drawn = |at| turbo(scores.clone(), &[], at);
        // 0.97 of it is sure, so those of 0.01 never come.
        assert_eq!([drawn(0.0), drawn(0.51), drawn(0.52)], [0, 0, 1]);
        assert_eq!([drawn(0.82), drawn(0.83), drawn(0.999_999)], [1, 2, 2]);
    }

    #[test]
    fn what_was_said_is_less_likely_to_come_again() {
        let scores = scores([0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(turbo(scores.clone(), &[], 0.499), 0);
        // ln(0.5) × 1.2 is ln(0.435), so the other has 0.535 of it. That it was
        // said twice changes nothing more.
        assert_eq!(turbo(scores.clone(), &[0, 0], 0.46), 0);
        assert_eq!(turbo(scores.clone(), &[0, 0], 0.47), 1);
        assert_eq!(turbo(scores, &[6561], 0.499), 0, "one that isn't there");
    }

    #[test]
    fn what_a_text_makes_likelier_is_told_from_what_comes_anyway() {
        // A score of 0 isn't changed by having been said.
        let (with, without) = ([0.0, 0.0, -9.0], [0.0, 4.0, -9.0]);
        // The second loses 2, so its odds are exp(-2 / 0.8) = 0.0821.
        let drawn = |said: &[i64], at| multilingual(&with, &without, said, at);
        assert_eq!([drawn(&[], 0.923), drawn(&[], 0.925)], [0, 1]);
        // And then another fifth of that: 0.0498, which is too little to come.
        assert_eq!(drawn(&[1], 0.999), 0);
    }
}
