//! What fal charges for its Models now, and which of them it retires. Both
//! change under a release, so they are asked for at most once a day, and only
//! with the user's key.
//!
//! What fal says changes the price and the retirement of an Endpoint of
//! [`super::models`] and nothing else: it adds none, and no limit is taken
//! from it.
//!
//! - Prices: <https://fal.ai/docs/platform-apis/v1/models/pricing>. It has one
//!   "Base price per billing unit" for each Model, "with proportional
//!   adjustments for resolution/length", which the catalog has from the
//!   Model's own page. So a base price that is a tenth higher makes the
//!   Model's whole table a tenth higher.
//! - Retirements: <https://fal.ai/changelog.md#feed-fields>. The registry at
//!   <https://fal.ai/docs/platform-apis/v1/models> says that a Model is
//!   deprecated, but not until when it runs.
//!
//! Both read 2026-12-24. What was heard last is kept in a file of the user's
//! that can be deleted at any time.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use studio_core::{Date, EndpointDescriptor, EndpointId, Price, ProviderKey, Retirement, Usd};

use super::links::{blocking, write};
use super::models::{Listed, MODELS, Model};
use super::{KEY, unix_now};
use crate::http::{Call, Http, HttpError};

const PRICES: &str = "https://api.fal.ai/v1/models/pricing";
const RETIREMENTS: &str = "https://fal.ai/changelog/feed.json";

/// How long an answer is good for, in seconds.
const DAY: u64 = 24 * 60 * 60;
/// How long to leave fal alone after it didn't answer.
const AGAIN: Duration = Duration::from_secs(60 * 60);
const TIMEOUT: Duration = Duration::from_secs(20);

/// The longest answer that is taken, in bytes. The feed says about 3,000 for
/// each announcement, and has one for a whole family of Models.
const LONGEST: usize = 1 << 20;

/// How many times dearer or cheaper than in the catalog a Model may be listed
/// to be believed. A price that really changes does so by a part, or by two or
/// three times. One in cents, by the minute or by the thousand is off by 60
/// times and more. So this lies well between them.
const BELIEVED: u64 = 5;

/// What is known of all of fal's Models.
#[derive(Clone)]
pub(crate) struct Terms(Arc<Kept>);

struct Kept {
    /// Where it outlives the adapter.
    file: Option<PathBuf>,
    /// Whether to ask fal at all.
    ask: bool,
    heard: Mutex<Heard>,
    /// When fal was last asked and didn't answer.
    failed: Mutex<Option<Instant>>,
}

/// What fal last said.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Heard {
    /// Seconds since 1970.
    at: u64,
    /// By the Model's id.
    prices: BTreeMap<String, Base>,
    retirements: BTreeMap<String, Retirement>,
}

/// The last base price of a Model that was believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Base {
    amount: Usd,
    /// When fal said so.
    on: Date,
    /// The one fal has since listed, too high to be believed.
    in_doubt: Option<Usd>,
}

impl Terms {
    /// Those in `file`, as far as it has any, kept up to date if `ask`.
    pub fn new(file: Option<PathBuf>, ask: bool) -> Terms {
        let kept = Kept {
            ask,
            heard: Mutex::new(Heard::default()),
            failed: Mutex::default(),
            file,
        };
        *kept.heard() = kept.read().unwrap_or_default();
        Terms(Arc::new(kept))
    }

    /// The Endpoint of `model`, with what is known of its price and its end.
    pub(super) fn endpoint(&self, model: &Model) -> EndpointDescriptor {
        self.0.heard().apply(model)
    }

    /// Whether what is known is a day old, and fal wasn't just asked in vain.
    pub(super) fn is_due(&self) -> bool {
        let failed = self.0.failed().is_some_and(|at| at.elapsed() < AGAIN);
        self.0.ask && !failed && self.0.heard().is_old(unix_now())
    }

    /// Asks fal, unless another engine of this user has within a day, and says
    /// whether that changed any Endpoint.
    pub(super) async fn refresh(&self, http: &Http, key: ProviderKey) -> bool {
        let before = self.0.heard().clone();
        let kept = self.0.clone();
        let mut heard = blocking(move || kept.read())
            .await
            .flatten()
            .filter(|theirs| theirs.at >= before.at)
            .unwrap_or_else(|| before.clone());
        let now = unix_now();
        if heard.is_old(now) {
            let prices = prices(http, key).await;
            let retirements = retirements(http).await;
            for Unheard(reason) in [prices.as_ref().err(), retirements.as_ref().err()]
                .into_iter()
                .flatten()
            {
                tracing::warn!(%reason, "fal didn't say what its Models cost, or until when they run");
            }
            let answered = prices.is_ok() && retirements.is_ok();
            // What one of them says is of use without the other.
            for listed in prices.into_iter().flatten() {
                heard.take_price(&listed, today(now));
            }
            if let Ok(entries) = retirements {
                heard.retirements = of_ours(entries);
            }
            if answered {
                heard.at = now;
            }
            *self.0.failed() = (!answered).then(Instant::now);
            if let Some(file) = self.0.file.clone() {
                let heard = heard.clone();
                // Unwritten, it is asked for once more after a restart.
                blocking(move || write(&file, &heard).is_ok()).await;
            }
        }
        let changed = MODELS.iter().any(|m| heard.apply(m) != before.apply(m));
        *self.0.heard() = heard;
        changed
    }
}

impl Kept {
    /// What the file has, if it can be read.
    fn read(&self) -> Option<Heard> {
        let json = std::fs::read(self.file.as_ref()?).ok()?;
        serde_json::from_slice(&json).ok()
    }

    fn heard(&self) -> MutexGuard<'_, Heard> {
        // It is only ever replaced whole.
        self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn failed(&self) -> MutexGuard<'_, Option<Instant>> {
        self.failed.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Heard {
    /// A clock that was set back makes it old too.
    fn is_old(&self, now: u64) -> bool {
        now.checked_sub(self.at).is_none_or(|age| age >= DAY)
    }

    /// Takes over the price that fal lists for one Model, if it is one of ours
    /// and in the unit the catalog knows.
    fn take_price(&mut self, listed: &ListedPrice, today: Date) {
        let Some(model) = MODELS.iter().find(|m| m.id() == listed.endpoint_id) else {
            return;
        };
        let base = &model.listed;
        let ignored = |why: &str| {
            let ListedPrice {
                endpoint_id: model,
                unit_price: price,
                unit,
                currency,
            } = listed;
            tracing::warn!(%model, price, ?unit, ?currency, "ignored fal's price: {why}");
        };
        if listed.currency != "USD" || singular(&listed.unit) != singular(base.unit) {
            return ignored("it is in another unit or currency");
        }
        if !can_scale((model.endpoint)().price.as_ref()) {
            return ignored("the known one has a part that fal doesn't list");
        }
        let Some(amount) = nanos(listed.unit_price).map(Usd::from_nanos) else {
            return ignored("it is no amount");
        };
        if is_believed(base, amount) {
            let believed = Base {
                amount,
                on: today,
                in_doubt: None,
            };
            self.prices.insert(model.id(), believed);
            return;
        }
        ignored("it is too far from the known one");
        if amount > base.amount {
            // Too low a price does no harm by being left out, but the Model
            // may really have become this dear.
            let known = self.prices.entry(model.id()).or_insert_with(|| Base {
                amount: base.amount,
                on: (model.endpoint)()
                    .price
                    .map_or(today, |price| price.checked),
                in_doubt: None,
            });
            known.in_doubt = Some(amount);
        }
    }

    /// The Endpoint of `model`, with what this says of it.
    fn apply(&self, model: &Model) -> EndpointDescriptor {
        let mut endpoint = (model.endpoint)();
        let catalog = &model.listed;
        // A newer release has looked for itself. The file may say anything.
        let of_price = self.prices.get(&endpoint.id.0).filter(|heard| {
            let is_newer = endpoint
                .price
                .as_ref()
                .is_some_and(|p| heard.on >= p.checked);
            is_newer && can_scale(endpoint.price.as_ref()) && is_believed(catalog, heard.amount)
        });
        if let (Some(heard), Some(price)) = (of_price, &mut endpoint.price) {
            let scaled = |amount: Usd, by: Usd| {
                let product = u128::from(amount.as_nanos()) * u128::from(by.as_nanos());
                let scaled = product.div_ceil(u128::from(catalog.amount.as_nanos()));
                Usd::from_nanos(u64::try_from(scaled).unwrap_or(u64::MAX))
            };
            for at in &mut price.by_resolution {
                at.amount = scaled(at.amount, heard.amount);
            }
            price.in_doubt = heard.in_doubt.map(|listed| scaled(price.amount, listed));
            price.amount = scaled(price.amount, heard.amount);
            price.checked = heard.on;
            let typical = scaled(Usd::from_f32(endpoint.est_cost_usd), heard.amount);
            endpoint.est_cost_usd = typical.as_f32();
        }
        if let Some(retirement) = self.retirements.get(&endpoint.id.0) {
            endpoint.retirement = Some(retirement.clone());
        }
        endpoint
    }
}

/// Whether the base price fal lists says what all of `price` has become. What a
/// Job costs whose length is left to the Model needn't follow it, and must not
/// stay behind beside amounts that do.
fn can_scale(price: Option<&Price>) -> bool {
    price.is_some_and(|price| price.any_length.is_none())
}

/// Whether `amount` can be what fal charges by now for what it `listed`.
fn is_believed(listed: &Listed, amount: Usd) -> bool {
    let (was, is) = (listed.amount.as_nanos(), amount.as_nanos());
    is.saturating_mul(BELIEVED) >= was && is <= was.saturating_mul(BELIEVED)
}

/// `usd` in billionths, if it is an amount.
fn nanos(usd: f64) -> Option<u64> {
    let nanos = (usd * 1e9).round();
    (0.0..1e18).contains(&nanos).then_some(nanos as u64)
}

/// fal writes "seconds" on one page and "second" on another.
fn singular(unit: &str) -> &str {
    unit.strip_suffix('s').unwrap_or(unit)
}

fn today(now: u64) -> Date {
    Date::of(std::time::UNIX_EPOCH + Duration::from_secs(now))
}

/// The ids of all of fal's Models here, as both questions take them.
fn ids() -> String {
    let ids: Vec<String> = MODELS.iter().map(Model::id).collect();
    ids.join(",")
}

#[derive(Deserialize)]
struct Prices {
    prices: Vec<ListedPrice>,
}

#[derive(Deserialize)]
struct ListedPrice {
    endpoint_id: String,
    unit_price: f64,
    unit: String,
    currency: String,
}

/// Every price fal lists. "Accepts 1-50 endpoint IDs".
async fn prices(http: &Http, key: ProviderKey) -> Result<Vec<ListedPrice>, Unheard> {
    let url = format!("{PRICES}?endpoint_id={}", ids());
    let call = Call::get(&url)?
        .key(KEY, key)
        .timeout(TIMEOUT)
        .limit(LONGEST);
    let answer: Prices = serde_json::from_slice(&http.send(&call).await?.body)?;
    Ok(answer.prices)
}

#[derive(Deserialize)]
struct Feed {
    items: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    #[serde(rename = "_fal")]
    entry: Entry,
}

#[derive(Deserialize)]
struct Entry {
    retires_on: Option<String>,
    #[serde(default)]
    endpoints: Vec<Retiring>,
}

#[derive(Deserialize)]
struct Retiring {
    id: String,
    move_to: Option<String>,
}

/// Every retirement fal has announced for a Model here, the newest first. The
/// feed is public, so it isn't given the key.
async fn retirements(http: &Http) -> Result<Vec<Entry>, Unheard> {
    let ids = ids();
    let url = format!("{RETIREMENTS}?type=models&change=deprecated&endpoint={ids}");
    let call = Call::get(&url)?.timeout(TIMEOUT).limit(LONGEST);
    let feed: Feed = serde_json::from_slice(&http.send(&call).await?.body)?;
    Ok(feed.items.into_iter().map(|item| item.entry).collect())
}

/// The newest word on each Model here. An announcement names others too.
fn of_ours(entries: Vec<Entry>) -> BTreeMap<String, Retirement> {
    let mut retirements = BTreeMap::new();
    for entry in entries {
        let on: Option<Date> = entry.retires_on.and_then(|on| on.parse().ok());
        let Some(on) = on else { continue };
        for retiring in entry.endpoints {
            if MODELS.iter().any(|m| m.id() == retiring.id) {
                let replacement = retiring.move_to.filter(|id| is_id(id)).map(EndpointId);
                let retirement = Retirement { on, replacement };
                retirements.entry(retiring.id).or_insert(retirement);
            }
        }
    }
    retirements
}

/// Whether `text` can be the id of a Model, for it is shown to the user.
fn is_id(text: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
    (1..=200).contains(&text.len()) && text.chars().all(fits)
}

/// fal gave no answer, or none that says anything.
struct Unheard(String);

impl From<HttpError> for Unheard {
    fn from(error: HttpError) -> Unheard {
        Unheard(error.to_string())
    }
}

impl From<serde_json::Error> for Unheard {
    fn from(error: serde_json::Error) -> Unheard {
        Unheard(format!("its answer can't be read: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::models::Takes;
    use super::*;

    /// Grok, whose base price is a cent, as `prices` has it.
    fn grok(amount: Usd, on: Date) -> EndpointDescriptor {
        let model = MODELS.iter().find(|m| m.listed.unit == "units").unwrap();
        let base = Base {
            amount,
            on,
            in_doubt: None,
        };
        let heard = Heard {
            prices: BTreeMap::from([(model.id(), base)]),
            ..Heard::default()
        };
        heard.apply(model)
    }

    #[test]
    fn a_base_price_scales_the_whole_table_and_rounds_up() {
        let on = Date::new(2027, 1, 2).unwrap();

        let endpoint = grok(Usd::from_nanos(10_000_001), on);

        let price = endpoint.price.unwrap();
        assert_eq!(price.checked, on);
        assert_eq!(price.amount, Usd::from_nanos(30_000_003));
        let table: Vec<_> = price.by_resolution.iter().map(|at| at.amount).collect();
        let scaled = [20_000_002, 140_000_014].map(Usd::from_nanos);
        assert_eq!(table, scaled);
    }

    /// The file is the user's to change, and a release that has looked at the
    /// price later knows better.
    #[test]
    fn a_file_with_an_old_or_impossible_price_changes_nothing() {
        let model = MODELS.iter().find(|m| m.listed.unit == "units").unwrap();
        let catalog = (model.endpoint)();
        let later = Date::new(2027, 1, 2).unwrap();
        let earlier = Date::new(2026, 12, 1).unwrap();

        assert_eq!(grok(Usd::ZERO, later), catalog);
        assert_eq!(grok(Usd::from_cents(100), later), catalog);
        assert_eq!(grok(Usd::from_cents(2), earlier), catalog);
        assert_ne!(grok(Usd::from_cents(2), later), catalog);
    }

    /// No Model of fal's here has such a price yet.
    #[test]
    fn a_price_for_any_length_is_not_left_beside_a_new_amount() {
        fn left_open() -> EndpointDescriptor {
            let mut endpoint = (MODELS[0].endpoint)();
            endpoint.price.as_mut().unwrap().any_length = Some(Usd::from_cents(6));
            endpoint
        }
        let mut model = Model {
            endpoint: left_open,
            listed: Listed {
                amount: MODELS[0].listed.amount,
                unit: MODELS[0].listed.unit,
            },
            takes: Takes::Words,
            ..MODELS[0]
        };
        let twice = Base {
            amount: Usd::from_nanos(MODELS[0].listed.amount.as_nanos() * 2),
            on: Date::new(2027, 1, 2).unwrap(),
            in_doubt: None,
        };
        let heard = Heard {
            prices: BTreeMap::from([(model.id(), twice)]),
            ..Heard::default()
        };

        assert_eq!(heard.apply(&model), left_open());
        model.endpoint = MODELS[0].endpoint;
        assert_ne!(heard.apply(&model), (MODELS[0].endpoint)());
    }

    #[test]
    fn an_amount_is_taken_only_if_it_is_one() {
        assert_eq!(nanos(0.005), Some(5_000_000));
        for amount in [-0.01, f64::NAN, f64::INFINITY, 1e30] {
            assert_eq!(nanos(amount), None, "{amount}");
        }
    }
}
