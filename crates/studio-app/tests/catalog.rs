//! Ticket #121: the starter catalog. With no Provider Key a compile names
//! what each candidate lacks, and with one, Quality and Economy choose
//! different Endpoints at the right costs. What fal charges is asked for once
//! a day, is never waited for, and changes nothing but prices and
//! retirements. A server on this machine stands in for fal.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::TestRoot;
use common::fal::{
    BETTER_ENDPOINT as SEEDREAM, ENDPOINT, animations, fal_with, still_and_animation,
};
use common::film::Film;
use common::headless::Headless;
use common::secrecy::{KEY, set};
use common::studio::{InProcess, Studio};
use serde_json::{Value, json};
use studio_core::api::{Command, EngineEvent, Reply, Request, RunOutcome};
use studio_core::{
    CompileError, CostClass, DagNode, Date, EndpointDescriptor, EndpointId, Error, Estimate,
    ExecCtx, ExecError, Executor, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue,
    PortDecl, PortType, ProviderId, ProviderRegistry, Rational, Rejection, RejectionReason,
    Retirement, RoutingPolicy, RoutingPreset, RunAcceptance, RunNeed, Usd, Values,
};
use studio_ml::loopback::{
    Asked, Body, Exchange, Fault, Loopback, Recording, Reply as Answer, Source,
};
use tempfile::TempDir;

const VEO: &str = "fal-ai/veo3.1/lite";
const VEO_FROM_IMAGE: &str = "fal-ai/veo3.1/lite/image-to-video";
const GROK: &str = "xai/grok-imagine-video/v1.5/lite/text-to-video";
const WAN: &str = "alibaba/wan-3.0/text-to-video";
const WAN_FROM_IMAGE: &str = "alibaba/wan-3.0/image-to-video";

/// In the URL of the question for prices, and of no other request.
const PRICES: &str = "/v1/models/pricing";
/// In the URL of the question for retirements, and of no other request.
const RETIREMENTS: &str = "/changelog/feed.json";

fn provider() -> ProviderId {
    ProviderId("fal".to_owned())
}

/// The catalog, as an adapter that never asked fal has it.
fn catalog() -> Vec<EndpointDescriptor> {
    fal_with(Loopback::nobody(), None).endpoints()
}

fn usd(amount: &str) -> Usd {
    amount.parse().unwrap()
}

fn exactly(amount: &str) -> Estimate {
    Estimate::exactly(usd(amount))
}

/// Has only fal chosen from, by `preset`.
fn favour(film: &mut Film, preset: RoutingPreset) {
    film.send(Command::SetRoutingPolicy {
        project: film.project,
        policy: RoutingPolicy {
            preset,
            allowed_providers: Some(BTreeSet::from([provider()])),
            ..RoutingPolicy::default()
        },
    });
}

/// A Shot with a still, five seconds of video made from it and five made from
/// the prompt alone, all vertical at 720p.
fn one_of_each<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    let mut film = Film::new(studio, bundles, 24, (720, 1280));
    let five = || ("duration", ParamValue::Rational(Rational::whole(5)));
    let words = ParamValue::Text("A lighthouse at dusk".to_owned());
    let prompt = film.add("prompt", [("text", words)]);
    let still = film.add("text_to_image", []);
    let animation = film.add("image_to_video", [five()]);
    let video = film.add("text_to_video", [five()]);
    for node in [still, animation, video] {
        film.connect((prompt, "text"), (node, "prompt"));
    }
    film.connect((still, "image"), (animation, "first_image"));
    film.set_output(animation);
    film.set_output(video);
    film
}

fn compile(film: &mut Film) -> Result<Vec<DagNode>, Error> {
    let (project, shot) = (film.project, film.shot);
    let request = Request::new(Command::Compile {
        project,
        owner: shot.into(),
    });
    match film.studio.request(request)? {
        Reply::Compiled { dag, .. } => Ok(dag.nodes),
        other => panic!("expected Compiled, got {other:?}"),
    }
}

/// The Endpoint of each Node that has one, and what its Job would cost.
fn routed(film: &mut Film) -> BTreeMap<String, Estimate> {
    let nodes = compile(film).unwrap().into_iter();
    let routed = nodes.filter_map(|node| Some((node.endpoint?.id.0, node.cost?)));
    routed.collect()
}

fn without_a_key_each_candidate_says_so(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = one_of_each(studio, bundles);
    favour(&mut film, RoutingPreset::Balanced);

    let refused = compile(&mut film);

    let Err(Error::GraphInvalid { errors, .. }) = refused else {
        panic!("expected to hear of the key, got {refused:?}");
    };
    let mut asked_for = BTreeSet::new();
    for error in &errors {
        let CompileError::NoEligibleEndpoint {
            capability,
            rejected,
            ..
        } = error
        else {
            panic!("expected NoEligibleEndpoint, got {error:?}");
        };
        asked_for.insert(capability.to_string());
        let ours = |r: &&Rejection| catalog().iter().any(|e| e.id == r.endpoint);
        let fals = rejected.iter().filter(ours);
        let fals: BTreeMap<_, _> = fals
            .map(|r| (r.endpoint.clone(), r.reason.clone()))
            .collect();
        let missing = RejectionReason::KeyMissing {
            provider: provider(),
        };
        let every = catalog().into_iter().filter(|e| e.offers(*capability));
        let every: BTreeMap<_, _> = every.map(|e| (e.id, missing.clone())).collect();
        assert_eq!(fals, every, "{capability}");
        for endpoint in every.keys() {
            assert!(error.to_string().contains(&endpoint.0), "{error}");
        }
        assert!(
            error.to_string().contains("the Provider fal has no key"),
            "{error}"
        );
    }
    assert_eq!(asked_for.len(), 3, "{errors:#?}");
}

#[test]
fn without_a_key_each_candidate_says_so_in_process() {
    let root = TestRoot::new();
    without_a_key_each_candidate_says_so(&mut InProcess::new(&root.engine), root.bundles());
}

#[test]
fn without_a_key_each_candidate_says_so_over_json_rpc() {
    let engine = Headless::start();
    without_a_key_each_candidate_says_so(&mut engine.client(), &engine.bundles());
}

fn quality_and_economy_choose_differently(studio: &mut dyn Studio, bundles: &Path) {
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let mut film = one_of_each(studio, bundles);

    favour(&mut film, RoutingPreset::Quality);
    let best = BTreeMap::from([
        (SEEDREAM.to_owned(), exactly("0.04")),
        (WAN.to_owned(), exactly("0.50")),
        (WAN_FROM_IMAGE.to_owned(), exactly("0.50")),
    ]);
    assert_eq!(routed(&mut film), best);

    favour(&mut film, RoutingPreset::Economy);
    let cheapest = BTreeMap::from([
        // 0.9216 megapixels.
        (ENDPOINT.to_owned(), exactly("0.004608")),
        (GROK.to_owned(), exactly("0.15")),
        // It makes six seconds rather than five.
        (VEO_FROM_IMAGE.to_owned(), exactly("0.18")),
    ]);
    assert_eq!(routed(&mut film), cheapest);
}

#[test]
fn quality_and_economy_choose_differently_in_process() {
    let root = TestRoot::new();
    quality_and_economy_choose_differently(&mut InProcess::new(&root.engine), root.bundles());
}

#[test]
fn quality_and_economy_choose_differently_over_json_rpc() {
    let engine = Headless::start();
    quality_and_economy_choose_differently(&mut engine.client(), &engine.bundles());
}

/// A key that fal rejected is as good as none until another is set.
#[test]
fn a_rejected_key_rules_its_endpoints_out() {
    let vendor = Loopback::replay([Recording::load("fal/key_rejected")]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(vendor.port()));
    let mut studio = InProcess::new(&root.engine);
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let mut film = one_of_each(&mut studio, root.bundles());
    favour(&mut film, RoutingPreset::Economy);
    assert_eq!(routed(&mut film).len(), 3, "nobody has checked it yet");

    film.send(Command::CheckProviderKey {
        provider: provider(),
    });

    let refused = compile(&mut film);
    let Err(Error::GraphInvalid { errors, .. }) = refused else {
        panic!("expected to hear of the key, got {refused:?}");
    };
    assert_eq!(errors.len(), 3);
    for error in errors {
        let said = error.to_string();
        assert!(said.contains("the Provider fal rejected its key"), "{said}");
    }
    film.send(set("fal", KEY));
    assert_eq!(routed(&mut film).len(), 3, "it may be another account's");
}

/// fal's answer about these prices, in the form its documentation has, and
/// these retirements, in the form the feed really had on 2026-12-24. Both are
/// for whatever the catalog holds, and the first only for a key.
fn terms(prices: &[(&str, f64, &str)], retiring: &[(&str, &str, &str)]) -> Recording {
    let ids: Vec<_> = catalog()
        .into_iter()
        .map(|endpoint| endpoint.id.0)
        .collect();
    let ids = ids.join(",");
    let price = |&(id, amount, unit): &(&str, f64, &str)| json!({ "endpoint_id": id, "unit_price": amount, "unit": unit, "currency": "USD" });
    let prices: Vec<Value> = prices.iter().map(price).collect();
    let item = |&(id, on, instead): &(&str, &str, &str)| {
        json!({
            "id": format!("retiring:{id}:{on}"),
            "title": "Action required",
            "_fal": {
                "kind": "deprecated",
                "retires_on": on,
                "retires_at": format!("{on}T08:00:00.000Z"),
                "sunset": false,
                "endpoints": [
                    { "id": "somebody/elses/model", "title": "Another", "move_to": "a/b" },
                    { "id": id, "title": "Ours", "move_to": instead },
                ],
            },
        })
    };
    let items: Vec<Value> = retiring.iter().map(item).collect();
    let exchange = |url: String, key: Option<&str>, body: Value| Exchange {
        request: Asked {
            method: "GET".to_owned(),
            url,
            key_header: key.map(str::to_owned),
            headers: BTreeMap::new(),
            body: None,
        },
        response: Answer {
            status: 200,
            headers: BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]),
            body: Some(Body::Json(body)),
        },
    };
    Recording {
        source: Source::Documentation {
            pages: vec![
                "https://fal.ai/docs/platform-apis/v1/models/pricing".to_owned(),
                "https://fal.ai/changelog.md".to_owned(),
            ],
            read_on: "2026-12-24".to_owned(),
        },
        exchanges: vec![
            exchange(
                format!("https://api.fal.ai/v1/models/pricing?endpoint_id={ids}"),
                Some("authorization"),
                json!({ "prices": prices, "next_cursor": null, "has_more": false }),
            ),
            exchange(
                format!("https://fal.ai{RETIREMENTS}?type=models&change=deprecated&endpoint={ids}"),
                None,
                json!({ "version": "https://jsonfeed.org/version/1.1", "items": items }),
            ),
        ],
    }
}

/// An engine that asks `port` for prices, on the folders of `root` if there
/// was one before it.
fn asking(root: Option<TestRoot>, port: u16) -> TestRoot {
    let configure = |config: &mut studio_app::AppConfig| {
        config.providers.loopback_port = Some(port);
        config.providers.fal_terms_file = Some(config.cache_dir.join("fal-terms.json"));
        config.providers.refresh_prices = true;
    };
    match root {
        Some(root) => root.restart_with(configure),
        None => TestRoot::with_config(configure),
    }
}

/// A Shot like [`one_of_each`] that goes by the cost.
fn economical<'a>(studio: &'a mut InProcess, bundles: &TempDir) -> Film<'a> {
    studio.request(Request::new(set("fal", KEY))).unwrap();
    studio.watch_engine();
    let mut film = one_of_each(studio, bundles.path());
    favour(&mut film, RoutingPreset::Economy);
    film
}

/// Each engine gets a project of its own.
fn bundles() -> TempDir {
    tempfile::tempdir().unwrap()
}

/// How often `vendor` was asked, for prices and for retirements.
fn asked(vendor: &Loopback) -> (usize, usize) {
    let requests = vendor.requests();
    let of = |part: &str| {
        requests
            .iter()
            .filter(|r| r.url.path().contains(part))
            .count()
    };
    (of(PRICES), of(RETIREMENTS))
}

/// Waits until `vendor` was asked this often, and a little more to see that it
/// isn't asked again.
fn asked_in_the_end(vendor: &Loopback, times: (usize, usize)) {
    for _ in 0..500 {
        if asked(vendor) == times {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(asked(vendor), times);
}

/// Waits to hear that fal has other prices.
fn news(film: &mut Film) {
    let EngineEvent::ProviderUpdated { status } = film.studio.next_engine_event() else {
        panic!("expected ProviderUpdated");
    };
    assert_eq!(status.provider, provider());
}

fn made_a_day_older(file: &Path) {
    let mut kept: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    kept["at"] = json!(kept["at"].as_u64().unwrap() - 24 * 60 * 60);
    std::fs::write(file, kept.to_string()).unwrap();
}

#[test]
fn prices_and_retirements_are_asked_for_once_a_day_and_outlive_the_engine() {
    // Twice what the page says for Grok, and a tenth more for Z-Image.
    let prices = [(GROK, 0.02, "units"), (ENDPOINT, 0.0055, "megapixels")];
    let retiring = [(VEO, "2030-01-01", WAN)];
    let vendor = Loopback::replay([terms(&prices, &retiring)]);
    let root = asking(None, vendor.port());
    let mut studio = InProcess::new(&root.engine);
    let mut film = economical(&mut studio, &bundles());

    let first = routed(&mut film);
    assert_eq!(first[GROK], exactly("0.15"), "nothing waits for the answer");
    news(&mut film);

    // Six seconds of Veo cost 18 cents now that five of Grok cost 30.
    let nodes = routed(&mut film);
    assert_eq!(nodes[ENDPOINT], exactly("0.0050688"));
    assert_eq!(nodes[VEO], exactly("0.18"));
    let endpoints = |root: &TestRoot| -> Vec<EndpointDescriptor> {
        let all = root.engine.services().providers.endpoints();
        all.iter()
            .filter(|e| e.provider == provider())
            .cloned()
            .collect()
    };
    let now = endpoints(&root);
    let veo = now.iter().find(|e| e.id.0 == VEO).unwrap();
    let retirement = Retirement {
        on: Date::new(2030, 1, 1).unwrap(),
        replacement: Some(EndpointId(WAN.to_owned())),
    };
    assert_eq!(veo.retirement, Some(retirement));
    let mut otherwise = now.clone();
    for (new, old) in otherwise.iter_mut().zip(catalog()) {
        new.price = old.price;
        new.est_cost_usd = old.est_cost_usd;
        new.retirement = old.retirement;
    }
    assert_eq!(otherwise, catalog(), "nothing else has changed");
    asked_in_the_end(&vendor, (1, 1));
    for request in vendor.requests() {
        let to_api = request.url.host_str() == Some("api.fal.ai");
        assert_eq!(request.key_header().is_some(), to_api, "{request:?}");
    }

    let file = root.cache_dir().join("fal-terms.json");
    assert!(!std::fs::read_to_string(&file).unwrap().contains(KEY));
    let root = asking(Some(root), vendor.port());
    assert_eq!(endpoints(&root), now, "they are known at once");
    let mut studio = InProcess::new(&root.engine);
    assert_eq!(
        routed(&mut economical(&mut studio, &bundles()))[VEO],
        exactly("0.18")
    );
    asked_in_the_end(&vendor, (1, 1));

    made_a_day_older(&file);
    let root = asking(Some(root), vendor.port());
    let mut studio = InProcess::new(&root.engine);
    routed(&mut economical(&mut studio, &bundles()));
    asked_in_the_end(&vendor, (2, 2));
}

/// Neither an answer that says nothing nor none at all takes anything back,
/// and fal is left alone for a while.
#[test]
fn a_failed_refresh_leaves_what_was_last_known_and_then_the_catalog() {
    let vendor = Loopback::replay([terms(&[(GROK, 0.02, "units")], &[])]);
    // Neither is an answer to ask for again at once.
    vendor.script(PRICES, [Fault::status(401, [])]);
    let page = Body::Text("<html>Down for maintenance</html>".to_owned());
    vendor.script(
        RETIREMENTS,
        [Fault::Answer(Answer {
            status: 200,
            headers: BTreeMap::new(),
            body: Some(page),
        })],
    );
    let root = asking(None, vendor.port());
    let mut studio = InProcess::new(&root.engine);
    let mut film = economical(&mut studio, &bundles());

    for _ in 0..3 {
        assert_eq!(routed(&mut film)[GROK], exactly("0.15"), "the catalog's");
    }
    asked_in_the_end(&vendor, (1, 1));
    assert_eq!(routed(&mut film)[GROK], exactly("0.15"));
    asked_in_the_end(&vendor, (1, 1));

    let root = asking(Some(root), vendor.port());
    let mut studio = InProcess::new(&root.engine);
    let mut film = economical(&mut studio, &bundles());
    routed(&mut film);
    news(&mut film);
    asked_in_the_end(&vendor, (2, 2));

    made_a_day_older(&root.cache_dir().join("fal-terms.json"));
    let root = asking(Some(root), Loopback::nobody());
    let mut studio = InProcess::new(&root.engine);
    let mut film = economical(&mut studio, &bundles());
    for _ in 0..3 {
        assert_eq!(
            routed(&mut film)[VEO],
            exactly("0.18"),
            "Grok's last known is dearer"
        );
    }
}

/// What fal takes its time over isn't waited for, neither by compile nor by a
/// Run nor by the end of the engine.
#[test]
fn nothing_waits_for_a_slow_answer() {
    let mut all = still_and_animation();
    all.push(terms(&[(ENDPOINT, 0.01, "megapixels")], &[]));
    let vendor = Loopback::replay(all);
    vendor.script(PRICES, [Fault::Delay(Duration::from_secs(20))]);
    let root = asking(None, vendor.port());
    let mut studio = InProcess::new(&root.engine);
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let mut film = still_and_video(&mut studio, root.bundles());

    let known = routed(&mut film);
    assert_eq!(film.run(), RunOutcome::Succeeded);

    assert_eq!(routed(&mut film), known, "fal hasn't answered yet");
    assert_eq!(asked(&vendor), (1, 0));
    root.engine.shutdown();
    assert_eq!(asked(&vendor), (1, 0), "and is not asked for the rest");
}

#[test]
fn nobody_is_asked_without_a_key_or_to_stay_on_this_machine() {
    let vendor = Loopback::replay([terms(&[], &[])]);
    let root = asking(None, vendor.port());
    let mut studio = InProcess::new(&root.engine);
    let mut film = one_of_each(&mut studio, root.bundles());
    let policy = |reach| RoutingPolicy {
        reach,
        ..RoutingPolicy::default()
    };
    let project = film.project;

    compile(&mut film).unwrap();
    film.send(set("fal", KEY));
    for reach in [studio_core::Reach::LocalOnly, studio_core::Reach::Offline] {
        let policy = policy(reach);
        film.send(Command::SetRoutingPolicy { project, policy });
        let _ = compile(&mut film);
    }

    asked_in_the_end(&vendor, (0, 0));
}

/// A thousand times the price, nothing at all, another unit, another currency
/// and a Model nobody knows are all not taken over. But a Model that may have
/// become so dear can no longer be used without agreeing to an open cost.
#[test]
fn a_price_that_cannot_be_right_is_not_believed_and_a_rise_is_not_hidden() {
    let prices = [
        (GROK, 10.0, "units"),
        (ENDPOINT, 0.0, "megapixels"),
        (VEO_FROM_IMAGE, 0.06, "videos"),
        ("somebody/elses/model", 0.01, "seconds"),
    ];
    let vendor = Loopback::replay([terms(&prices, &[(WAN, "soon", "a b")])]);
    let root = asking(None, vendor.port());
    let mut studio = InProcess::new(&root.engine);
    let mut film = economical(&mut studio, &bundles());
    routed(&mut film);
    news(&mut film);

    let nodes = routed(&mut film);

    let mut in_doubt = exactly("0.15");
    in_doubt.minimum = true;
    let expected = BTreeMap::from([
        (ENDPOINT.to_owned(), exactly("0.004608")),
        (GROK.to_owned(), in_doubt),
        (VEO_FROM_IMAGE.to_owned(), exactly("0.18")),
    ]);
    assert_eq!(nodes, expected);
    let fals = root.engine.services().providers.endpoints();
    let fals = fals.iter().filter(|e| e.provider == provider()).count();
    assert_eq!(fals, catalog().len());
    let refused = film.start(None);
    let Err(Error::AcceptanceRequired { needs, .. }) = refused else {
        panic!("expected to be asked, got {refused:?}");
    };
    let doubt = |need: &&RunNeed| matches!(need, RunNeed::PriceInDoubt { .. });
    let doubt = needs.iter().find(doubt).expect("the price in doubt");
    let RunNeed::PriceInDoubt { known, listed, .. } = doubt else {
        unreachable!();
    };
    assert_eq!((*known, *listed), (usd("0.15"), usd("150")));
    let warnings = compile(&mut film).unwrap().into_iter();
    let warnings: Vec<_> = warnings.flat_map(|node| node.warnings).collect();
    let said: Vec<_> = warnings.iter().map(ToString::to_string).collect();
    let why = "fal lists a far higher price than this app knows: \
               the Job would cost $150.00, not $0.15";
    assert!(said.iter().any(|said| said == why), "{said:?}");
}

/// A still of a lighthouse and four seconds of video made from it, as fal's
/// recordings have them.
fn still_and_video<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    let side = common::fal::SIDE;
    let mut film = Film::new(studio, bundles, 24, (side, side));
    let words = ParamValue::Text(common::fal::PROMPT.to_owned());
    let prompt = film.add("prompt", [("text", words)]);
    let still = film.add("text_to_image", []);
    let four = ParamValue::Rational(Rational::whole(4));
    let video = film.add("image_to_video", [("duration", four)]);
    film.connect((prompt, "text"), (still, "prompt"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((still, "image"), (video, "first_image"));
    film.set_output(video);
    film.pin(still, ENDPOINT);
    film.pin(video, VEO_FROM_IMAGE);
    film
}

/// Hands on the image it is given once an Endpoint costs something else than
/// in the catalog. So whatever comes after it was compiled at the old price.
struct HoldForTheNews {
    providers: Arc<ProviderRegistry>,
}

impl Executor for HoldForTheNews {
    fn execute(&self, _: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let known = catalog();
        let is_news = |now: &EndpointDescriptor| {
            let old = known.iter().find(|old| old.id == now.id);
            old.is_some_and(|old| old.price != now.price)
        };
        let begun = Instant::now();
        while !self.providers.endpoints().iter().any(is_news) {
            assert!(begun.elapsed() < Duration::from_secs(60), "no new price");
            std::thread::sleep(Duration::from_millis(5));
        }
        let image = inputs["image"].clone();
        Ok(Values::from([("image".to_owned(), image)]))
    }
}

/// An engine that has that as the Node type `hold`, takes `port` for fal, and
/// asks it for prices if it is to `refresh` them.
fn holding(port: u16, refresh: bool) -> TestRoot {
    TestRoot::with_services(|services| {
        let mut config = common::config(services.cache_dir.clone());
        config.providers.loopback_port = Some(port);
        config.providers.refresh_prices = refresh;
        *services = studio_app::build_services(&config).unwrap();
        let mut node_types = studio_app::nodes::node_types();
        let hold = NodeTypeDescriptor {
            ordered_params: Vec::new(),
            ranges: BTreeMap::new(),
            id: NodeTypeId::new("hold"),
            version: NodeVersion::Native(1),
            inputs: vec![PortDecl::new("image", PortType::Image)],
            outputs: vec![PortDecl::new("image", PortType::Image)],
            params: BTreeMap::new(),
            added_params: BTreeSet::new(),
            reads_set: false,
            cost: CostClass::Cheap,
            capability: None,
        };
        let providers = services.providers.clone();
        let executor = Arc::new(HoldForTheNews { providers });
        node_types.register(hold, executor).unwrap();
        services.node_types = Arc::new(node_types);
    })
}

/// A Shot that animates an imported picture for four seconds at 720p, which is
/// 12 cents in the catalog. The Run asks above a dollar, and `cap` is the most
/// one Job may cost.
fn a_held_picture<'a>(studio: &'a mut InProcess, bundles: &Path, cap: Option<&str>) -> Film<'a> {
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let mut film = Film::new(studio, bundles, 24, (1280, 720));
    let policy = RoutingPolicy {
        per_job_cap: cap.map(usd),
        confirm_threshold: usd("1.00"),
        ..RoutingPolicy::default()
    };
    let project = film.project;
    film.send(Command::SetRoutingPolicy { project, policy });
    let asset = film.import(&common::fal::picture());
    let source = film.add("asset_source", [("asset", ParamValue::Asset(asset))]);
    let hold = film.add("hold", []);
    let words = ParamValue::Text(common::fal::PROMPT.to_owned());
    let prompt = film.add("prompt", [("text", words)]);
    let four = ParamValue::Rational(Rational::whole(4));
    let video = film.add("image_to_video", [("duration", four)]);
    film.connect((source, "media"), (hold, "image"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((hold, "image"), (video, "first_image"));
    film.pin(video, VEO_FROM_IMAGE);
    film.set_output(video);
    film
}

/// Starts [`a_held_picture`] with what `accept` makes of the cost and the
/// needs its user is shown. While the Run is held, fal says that a second
/// costs twice as much, 24 cents in all. `check` sees how the Run ended.
fn agreed_before_a_rise(
    cap: Option<&str>,
    accept: impl FnOnce(Usd, Vec<RunNeed>) -> RunAcceptance,
    check: impl FnOnce(RunOutcome, &mut Film<'_>, &Loopback),
) {
    let shown = {
        let root = holding(common::NOBODY, false);
        let mut studio = InProcess::new(&root.engine);
        let refused = a_held_picture(&mut studio, root.bundles(), cap).start(None);
        let Err(Error::AcceptanceRequired { new_cost, needs }) = refused else {
            panic!("expected to be asked, got {refused:?}");
        };
        assert!(
            matches!(needs[..], [RunNeed::MediaConsent { .. }]),
            "{needs:?}"
        );
        assert_eq!(new_cost, exactly("0.12"));
        accept(new_cost.usd, needs)
    };
    let mut all = animations();
    all.push(terms(&[(VEO_FROM_IMAGE, 0.10, "seconds")], &[]));
    let vendor = Loopback::replay(all);
    let root = holding(vendor.port(), true);
    let mut studio = InProcess::new(&root.engine);
    let mut film = a_held_picture(&mut studio, root.bundles(), cap);

    film.start(Some(shown)).unwrap();
    let (outcome, _) = film.finish();

    check(outcome, &mut film, &vendor);
}

/// That the Run ended before its Job was sent, saying `why`.
fn stopped(outcome: &RunOutcome, film: &mut Film<'_>, vendor: &Loopback, why: &str) {
    assert!(matches!(outcome, RunOutcome::Failed { .. }), "{outcome:?}");
    let said = format!("{outcome:?}");
    assert!(said.contains(why), "{said}");
    assert_eq!(film.jobs(), []);
    assert_eq!(asked(vendor), (1, 1));
    assert_eq!(vendor.requests().len(), 2, "nothing else was sent");
}

/// The amount agreed to takes the place of the threshold, though it is lower.
#[test]
fn a_price_that_rises_above_what_was_agreed_to_stops_the_job_below_the_threshold_too() {
    let as_shown = |cost, items| RunAcceptance {
        max_cost_usd: Some(cost),
        items,
    };
    agreed_before_a_rise(None, as_shown, |outcome, film, vendor| {
        let why = "it would cost $0.24, above $0.12. Run it again to agree to that";
        stopped(&outcome, film, vendor, why);
    });
}

#[test]
fn without_an_agreed_amount_the_threshold_alone_counts_after_a_rise() {
    let without_an_amount = |_, items| RunAcceptance {
        max_cost_usd: None,
        items,
    };
    agreed_before_a_rise(None, without_an_amount, |outcome, film, _| {
        assert_eq!(outcome, RunOutcome::Succeeded);
        let [job] = &film.jobs()[..] else {
            panic!("expected one Job");
        };
        assert_eq!(job.est_cost, exactly("0.24"), "at the new price");
    });
}

/// The cap holds whatever was agreed to, for a pin too: nobody was warned that
/// the pin would go past it.
#[test]
fn a_price_that_rises_above_the_job_cap_stops_the_job() {
    let to_all = |_, items| RunAcceptance {
        max_cost_usd: Some(usd("1.00")),
        items,
    };
    agreed_before_a_rise(Some("0.20"), to_all, |outcome, film, vendor| {
        let why = "its Job would cost $0.24, above the cap of $0.20";
        stopped(&outcome, film, vendor, why);
    });
}
