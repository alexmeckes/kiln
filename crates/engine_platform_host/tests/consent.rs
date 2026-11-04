//! Consent mapping: UMP, TCF, GPP and ATT to the simulation's facets and Firebase's
//! consent types (D11), and what the driver does with them.
mod support;
use engine_platform::wire::*;
use engine_platform_host::bindings::CrashConsent;
use engine_platform_host::consent::{ConsentInputs, ConsentMode, ConsentValue, derive};
use engine_platform_host::port::{self, ConsentInfo, ConsentTrigger, ProviderEvent};
use support::*;

// ---------------------------------------------------------------- builders

fn purposes(consented: &[usize]) -> String {
    (1..=10)
        .map(|p| if consented.contains(&p) { '1' } else { '0' })
        .collect()
}
fn vendors(google: bool) -> String {
    let mut text = vec!['0'; 800];
    if google {
        text[754] = '1';
    }
    text.into_iter().collect()
}
fn gdpr(consented: &[usize], google: bool) -> ConsentInfo {
    let mut info = ev::consent_info(ConsentState::Obtained, true);
    info.tcf.gdpr_applies = Some(1);
    info.tcf.purpose_consents = Some(purposes(consented));
    info.tcf.purpose_legitimate_interests = Some(purposes(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]));
    info.tcf.vendor_consents = Some(vendors(google));
    info
}
fn policy(age: AgeTreatment) -> AdsPolicy {
    AdsPolicy {
        max_ad_content_rating: Rating::Ma,
        age_treatment: age,
    }
}
fn unspecified() -> AdsPolicy {
    policy(AgeTreatment::Unspecified)
}

/// A bit writer for GPP strings.
#[derive(Default)]
struct Bits(Vec<bool>);
impl Bits {
    fn put(&mut self, value: u64, width: usize) {
        for i in (0..width).rev() {
            self.0.push(value >> i & 1 == 1);
        }
    }
    fn fibonacci(&mut self, n: u64) {
        let mut fibs = vec![1u64, 2];
        while *fibs.last().unwrap() <= n {
            let next = fibs[fibs.len() - 1] + fibs[fibs.len() - 2];
            fibs.push(next);
        }
        let mut rest = n;
        let mut set = vec![false; fibs.len()];
        for (i, f) in fibs.iter().enumerate().rev() {
            if *f <= rest {
                set[i] = true;
                rest -= f;
            }
        }
        let top = set.iter().rposition(|b| *b).unwrap();
        self.0.extend(&set[..=top]);
        self.0.push(true);
    }
    /// Base64url without padding; the bit string is padded to whole characters, as GPP
    /// encoders do (a header can be 5 characters long).
    fn base64(&self) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut bits = self.0.clone();
        while !bits.len().is_multiple_of(6) {
            bits.push(false);
        }
        bits.chunks(6)
            .map(|c| ALPHABET[c.iter().fold(0usize, |v, b| v << 1 | usize::from(*b))] as char)
            .collect()
    }
}

/// `usnat` core segment: version, six notice fields, then the three opt-outs and padding.
fn usnat(version: u64, sale: u64, sharing: u64, targeted: u64) -> String {
    let mut bits = Bits::default();
    bits.put(version, 6);
    bits.put(0, 12);
    bits.put(sale, 2);
    bits.put(sharing, 2);
    bits.put(targeted, 2);
    bits.put(0, 60);
    bits.base64()
}
/// `usfl` core segment: version, three notices, sale and targeted-advertising opt-outs.
fn usfl(sale: u64, targeted: u64) -> String {
    let mut bits = Bits::default();
    bits.put(1, 6);
    bits.put(0, 6);
    bits.put(sale, 2);
    bits.put(targeted, 2);
    bits.put(0, 40);
    bits.base64()
}
/// A GPP string: header listing `ids`, then one payload per id.
fn gpp(sections: &[(u64, String)]) -> String {
    let mut header = Bits::default();
    header.put(3, 6);
    header.put(1, 6);
    header.put(sections.len() as u64, 12);
    let mut last = 0;
    for (id, _) in sections {
        header.put(0, 1);
        header.fibonacci(id - last);
        last = *id;
    }
    let mut text = header.base64();
    for (_, payload) in sections {
        text.push('~');
        text.push_str(payload);
    }
    text
}
fn us(sid: &str, string: Option<String>) -> ConsentInfo {
    let mut info = ev::consent_info(ConsentState::NotRequired, true);
    info.gpp.sid = Some(sid.into());
    info.gpp.string = string;
    info
}

/// Google's own inference from the TCF strings (the most it would allow): purpose 1 denied
/// denies `ad_storage` and `ad_user_data`, purpose 7 denied denies `ad_user_data`, purpose
/// 3 or 4 denied denies `ad_personalization`. Written independently of the driver.
struct Inference {
    ad_storage: bool,
    ad_user_data: bool,
    ad_personalization: bool,
}
fn google_inference(info: Option<&ConsentInfo>) -> Inference {
    let allowed = Inference {
        ad_storage: true,
        ad_user_data: true,
        ad_personalization: true,
    };
    let Some(info) = info else { return allowed };
    if info.tcf.gdpr_applies != Some(1) {
        return allowed;
    }
    let consented = |p: usize| {
        info.tcf
            .purpose_consents
            .as_deref()
            .is_some_and(|text| text.as_bytes().get(p - 1) == Some(&b'1'))
    };
    Inference {
        ad_storage: consented(1),
        ad_user_data: consented(1) && consented(7),
        ad_personalization: consented(3) && consented(4),
    }
}

use ConsentValue::{Denied as D, Granted as G};
fn mode(a: ConsentValue, s: ConsentValue, u: ConsentValue, p: ConsentValue) -> ConsentMode {
    ConsentMode {
        analytics_storage: a,
        ad_storage: s,
        ad_user_data: u,
        ad_personalization: p,
    }
}

struct Row {
    name: &'static str,
    info: Option<ConsentInfo>,
    age: AgeTreatment,
    regime: Regime,
    analytics: AllowDeny,
    personalized: Personalized,
    mode: ConsentMode,
}

#[test]
fn tcf_purpose_mapping_table() {
    use AllowDeny::{Allowed, Denied};
    use Personalized::{Allowed as PA, Denied as PD, Unknown as PU};
    let all = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
    let rows = vec![
        Row {
            name: "before the first consent.info",
            info: None,
            age: AgeTreatment::Unspecified,
            regime: Regime::Unknown,
            analytics: Denied,
            personalized: PU,
            mode: ConsentMode::DENIED,
        },
        Row {
            name: "unknown after an update",
            info: Some(ev::consent_info(ConsentState::Unknown, false)),
            age: AgeTreatment::Unspecified,
            regime: Regime::Unknown,
            analytics: Denied,
            personalized: PU,
            mode: ConsentMode::DENIED,
        },
        Row {
            name: "gdpr, nothing consented",
            info: Some(gdpr(&[], false)),
            age: AgeTreatment::Unspecified,
            regime: Regime::Gdpr,
            analytics: Denied,
            personalized: PD,
            mode: ConsentMode::DENIED,
        },
        Row {
            name: "gdpr, analytics purposes only",
            info: Some(gdpr(&[1, 8, 9, 10], true)),
            age: AgeTreatment::Unspecified,
            regime: Regime::Gdpr,
            analytics: Allowed,
            personalized: PD,
            mode: mode(G, G, D, D),
        },
        Row {
            name: "gdpr, one analytics purpose missing",
            info: Some(gdpr(&[1, 3, 4, 7, 8, 9], true)),
            age: AgeTreatment::Unspecified,
            regime: Regime::Gdpr,
            analytics: Denied,
            personalized: PA,
            mode: mode(D, G, G, G),
        },
        Row {
            name: "gdpr, everything consented",
            info: Some(gdpr(&all, true)),
            age: AgeTreatment::Unspecified,
            regime: Regime::Gdpr,
            analytics: Allowed,
            personalized: PA,
            mode: mode(G, G, G, G),
        },
        Row {
            name: "gdpr, no google vendor consent",
            info: Some(gdpr(&all, false)),
            age: AgeTreatment::Unspecified,
            regime: Regime::Gdpr,
            analytics: Allowed,
            personalized: PD,
            mode: mode(G, D, D, D),
        },
        Row {
            name: "gdpr, purpose 7 missing",
            info: Some(gdpr(&[1, 3, 4, 8, 9, 10], true)),
            age: AgeTreatment::Unspecified,
            regime: Regime::Gdpr,
            analytics: Allowed,
            personalized: PA,
            mode: mode(G, G, D, G),
        },
        Row {
            name: "gdpr, purpose 3 missing",
            info: Some(gdpr(&[1, 4, 7, 8, 9, 10], true)),
            age: AgeTreatment::Unspecified,
            regime: Regime::Gdpr,
            analytics: Allowed,
            personalized: PD,
            mode: mode(G, G, G, D),
        },
        Row {
            name: "gdpr, purpose 1 missing",
            info: Some(gdpr(&[3, 4, 7, 8, 9, 10], true)),
            age: AgeTreatment::Unspecified,
            regime: Regime::Gdpr,
            analytics: Denied,
            personalized: PD,
            mode: ConsentMode::DENIED,
        },
        Row {
            name: "gdpr, child",
            info: Some(gdpr(&all, true)),
            age: AgeTreatment::Child,
            regime: Regime::Gdpr,
            analytics: Allowed,
            personalized: PD,
            mode: mode(G, D, D, D),
        },
        Row {
            name: "gdpr, teen",
            info: Some(gdpr(&all, true)),
            age: AgeTreatment::Teen,
            regime: Regime::Gdpr,
            analytics: Allowed,
            personalized: PD,
            mode: mode(G, G, D, D),
        },
        Row {
            name: "us state, no opt-outs",
            info: Some(us("7", Some(gpp(&[(7, usnat(1, 2, 2, 2))])))),
            age: AgeTreatment::Unspecified,
            regime: Regime::UsState,
            analytics: Allowed,
            personalized: PA,
            mode: mode(G, G, G, G),
        },
        Row {
            name: "us state, sale opt-out",
            info: Some(us("7", Some(gpp(&[(7, usnat(1, 1, 2, 2))])))),
            age: AgeTreatment::Unspecified,
            regime: Regime::UsState,
            analytics: Allowed,
            personalized: PD,
            mode: mode(G, G, D, D),
        },
        Row {
            name: "us state, targeted-advertising opt-out",
            info: Some(us("7", Some(gpp(&[(7, usnat(1, 2, 2, 1))])))),
            age: AgeTreatment::Unspecified,
            regime: Regime::UsState,
            analytics: Allowed,
            personalized: PD,
            mode: mode(G, G, G, D),
        },
        Row {
            name: "us state, child",
            info: Some(us("7", Some(gpp(&[(7, usnat(1, 2, 2, 2))])))),
            age: AgeTreatment::Child,
            regime: Regime::UsState,
            analytics: Allowed,
            personalized: PD,
            mode: mode(G, D, D, D),
        },
        Row {
            name: "none (consent not required)",
            info: Some(ev::consent_info(ConsentState::NotRequired, true)),
            age: AgeTreatment::Unspecified,
            regime: Regime::None,
            analytics: Allowed,
            personalized: PA,
            mode: mode(G, G, G, G),
        },
        Row {
            name: "none, teen",
            info: Some(ev::consent_info(ConsentState::NotRequired, true)),
            age: AgeTreatment::Teen,
            regime: Regime::None,
            analytics: Allowed,
            personalized: PD,
            mode: mode(G, G, D, D),
        },
    ];
    let inputs = ConsentInputs::default();
    for row in &rows {
        let (status, got) = derive(
            row.info.as_ref(),
            AttStatus::Authorized,
            &policy(row.age),
            &inputs,
        );
        assert_eq!(status.regime, row.regime, "{}", row.name);
        assert_eq!(status.analytics, row.analytics, "{}", row.name);
        assert_eq!(status.personalized_ads, row.personalized, "{}", row.name);
        assert_eq!(got, row.mode, "{}", row.name);
        assert_eq!(status.att, AttStatus::Authorized, "{}", row.name);
        assert_eq!(status.ads_policy.age_treatment, row.age, "{}", row.name);
        // Never more permissive than Google's own inference from the TCF strings.
        let google = google_inference(row.info.as_ref());
        assert!(
            !got.ad_storage.granted() || google.ad_storage,
            "{}: ad_storage",
            row.name
        );
        assert!(
            !got.ad_user_data.granted() || google.ad_user_data,
            "{}: ad_user_data",
            row.name
        );
        assert!(
            !got.ad_personalization.granted() || google.ad_personalization,
            "{}: ad_personalization",
            row.name
        );
        assert_eq!(
            got.ad_personalization.granted(),
            status.personalized_ads == PA,
            "{}",
            row.name
        );
        assert_eq!(
            got.analytics_storage.granted(),
            status.analytics == Allowed,
            "{}",
            row.name
        );
    }
    // The bindings inputs: a narrower analytics purpose list, and crash consent.
    let narrow = ConsentInputs {
        analytics_purposes: vec![1],
        crash_consent: CrashConsent::Consent,
    };
    let info = gdpr(&[1], false);
    let (status, mode) = derive(
        Some(&info),
        AttStatus::NotDetermined,
        &unspecified(),
        &narrow,
    );
    assert_eq!((status.analytics, status.crash), (Allowed, Allowed));
    assert_eq!(mode.analytics_storage, G);
    let (status, _) = derive(
        Some(&gdpr(&[], false)),
        AttStatus::NotDetermined,
        &unspecified(),
        &narrow,
    );
    assert_eq!((status.analytics, status.crash), (Denied, Denied));
    let legit = ConsentInputs::default();
    let (status, _) = derive(None, AttStatus::NotDetermined, &unspecified(), &legit);
    assert_eq!(
        (status.analytics, status.crash),
        (Denied, Allowed),
        "legitimate interest keeps crash on"
    );
    // Legitimate-interest bits never grant a facet.
    let mut li = gdpr(&[], true);
    li.tcf.purpose_legitimate_interests = Some(purposes(&all));
    li.tcf.vendor_legitimate_interests = Some(vendors(true));
    assert_eq!(
        derive(Some(&li), AttStatus::Unsupported, &unspecified(), &legit).1,
        ConsentMode::DENIED
    );
    // UMP's own fields pass through.
    let mut info = ev::consent_info(ConsentState::Required, true);
    info.privacy_options_required = true;
    let (status, _) = derive(Some(&info), AttStatus::Denied, &unspecified(), &legit);
    assert!(status.can_request_ads && status.privacy_options_required);
    assert_eq!(status.consent, ConsentState::Required);
    assert_eq!(status.att, AttStatus::Denied);
    // Purpose strings shorter than the index, or a missing vendor string, deny.
    let mut short = gdpr(&all, true);
    short.tcf.purpose_consents = Some("1".into());
    short.tcf.vendor_consents = Some("1".repeat(754));
    let (_, mode) = derive(Some(&short), AttStatus::Unsupported, &unspecified(), &legit);
    assert_eq!(mode, mode_of(D, D, D, D));
}
fn mode_of(a: ConsentValue, s: ConsentValue, u: ConsentValue, p: ConsentValue) -> ConsentMode {
    mode(a, s, u, p)
}

#[test]
fn gpp_us_sections() {
    let inputs = ConsentInputs::default();
    let run =
        |info: &ConsentInfo| derive(Some(info), AttStatus::Unsupported, &unspecified(), &inputs);
    let every_opt_out = |info: &ConsentInfo, what: &str| {
        let (status, mode) = run(info);
        assert_eq!(status.regime, Regime::UsState, "{what}");
        assert_eq!(status.personalized_ads, Personalized::Denied, "{what}");
        assert_eq!(mode.ad_user_data, D, "{what}");
        assert_eq!(mode.ad_storage, G, "{what}");
        assert_eq!(mode.analytics_storage, G, "{what}");
    };
    // usnat versions 1 and 2.
    for version in [1, 2] {
        let clear = us("7", Some(gpp(&[(7, usnat(version, 2, 2, 2))])));
        let (status, mode) = run(&clear);
        assert_eq!(
            (status.regime, mode.ad_user_data),
            (Regime::UsState, G),
            "usnat v{version}"
        );
        for (sale, sharing, targeted) in [(1, 2, 2), (2, 1, 2), (2, 2, 1)] {
            let info = us(
                "7",
                Some(gpp(&[(7, usnat(version, sale, sharing, targeted))])),
            );
            let (status, mode) = run(&info);
            assert_eq!(
                status.personalized_ads,
                Personalized::Denied,
                "usnat v{version} {sale}{sharing}{targeted}"
            );
            // Only a sale or sharing opt-out denies ad_user_data.
            assert_eq!(
                mode.ad_user_data == D,
                sale == 1 || sharing == 1,
                "usnat v{version}"
            );
        }
    }
    // usfl (Florida): sale and targeted advertising.
    let (status, mode) = run(&us("13", Some(gpp(&[(13, usfl(2, 2))]))));
    assert_eq!(
        (status.personalized_ads, mode.ad_user_data),
        (Personalized::Allowed, G)
    );
    let (status, mode) = run(&us("13", Some(gpp(&[(13, usfl(2, 1))]))));
    assert_eq!(
        (status.personalized_ads, mode.ad_user_data),
        (Personalized::Denied, G)
    );
    let (status, mode) = run(&us("13", Some(gpp(&[(13, usfl(1, 2))]))));
    assert_eq!(
        (status.personalized_ads, mode.ad_user_data),
        (Personalized::Denied, D)
    );
    // Both listed: opt-outs accumulate; the listing order in the header does not matter.
    every_opt_out(
        &us(
            "7_13",
            Some(gpp(&[(7, usnat(1, 2, 2, 2)), (13, usfl(1, 2))])),
        ),
        "usnat clear, usfl opted out",
    );
    // Any other listed section of the table counts as every opt-out, decoded or not.
    every_opt_out(
        &us("8", Some(gpp(&[(8, usnat(1, 2, 2, 2))]))),
        "usca is not decoded",
    );
    every_opt_out(&us("6", None), "uspv1");
    every_opt_out(&us("27", None), "last section of the table");
    // A listed section that fails to decode counts as every opt-out too.
    every_opt_out(&us("7", None), "no GPP string");
    every_opt_out(&us("7", Some("not a gpp string".into())), "garbage string");
    every_opt_out(&us("7", Some(gpp(&[(7, "!!!".into())]))), "garbage payload");
    every_opt_out(
        &us("7", Some(gpp(&[(7, usnat(3, 2, 2, 2))]))),
        "unknown usnat version",
    );
    every_opt_out(&us("7", Some(gpp(&[(7, String::new())]))), "empty payload");
    every_opt_out(
        &us("7", Some(gpp(&[(13, usfl(2, 2))]))),
        "the header does not list section 7",
    );
    every_opt_out(
        &us("13", Some(gpp(&[(13, usnat(2, 2, 2, 2))]))),
        "usfl version 2 does not exist",
    );
    // The IAB example header `DBABM` lists only section 2 (tcfeuv2), 30 bits long: strings
    // that are not a whole number of bytes decode.
    let (status, _) = run(&us(
        "2",
        Some("DBABM~CPXxRfAPXxRfAAfKABENB-CgAAAAAAAAAAYgAAAAAAAA".into()),
    ));
    assert_eq!(status.regime, Regime::None);
    // A section id outside the table never makes the regime us_state.
    for sid in ["2", "5", "28", "2_28", "0", ""] {
        let (status, mode) = run(&us(sid, Some(gpp(&[(7, usnat(1, 1, 1, 1))]))));
        assert_eq!(status.regime, Regime::None, "sid {sid:?}");
        assert_eq!(mode.ad_user_data, G, "sid {sid:?}");
    }
    // Section 7 among others outside the table still decides.
    every_opt_out(
        &us("2_7", Some(gpp(&[(2, "x".into()), (7, usnat(1, 1, 2, 2))]))),
        "2_7",
    );
    // GDPR wins over a US listing.
    let mut both = us("7", Some(gpp(&[(7, usnat(1, 2, 2, 2))])));
    both.tcf.gdpr_applies = Some(1);
    assert_eq!(run(&both).0.regime, Regime::Gdpr);
}

// ------------------------------------------------------------ driver plumbing

fn gdpr_info(granted: bool) -> ProviderEvent {
    let all = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
    ProviderEvent::ConsentInfo(Box::new(if granted {
        gdpr(&all, true)
    } else {
        gdpr(&[], false)
    }))
}

#[test]
fn user_properties_reapplied_after_consent_regrant() {
    let mut rig = Rig::new(Platform::Ios);
    rig.start_with(gdpr(&[], false));
    // The first reconcile carries the denied consent types.
    let first = &rig.script.reconciles()[0];
    assert_eq!(first.consent_mode, Some(ConsentMode::DENIED));
    rig.step(&["props"]).unwrap();
    let with_props = |rig: &Rig| {
        rig.script
            .reconciles()
            .iter()
            .filter(|d| d.user_properties.as_ref().is_some_and(|p| !p.is_empty()))
            .count()
    };
    assert_eq!(with_props(&rig), 1, "set once while the types are denied");
    rig.ticks(3);
    assert_eq!(with_props(&rig), 1, "no reconcile without a change");
    // Granting analytics_storage again: the properties Analytics wiped are sent again,
    // with the consent types (so ad_personalization too).
    rig.script.queue(gdpr_info(true));
    rig.ticks(2);
    let last = rig.script.reconciles().pop().unwrap();
    assert_eq!(last.consent_mode, Some(mode_of(G, G, G, G)));
    assert_eq!(last.user_properties.as_ref().unwrap()["tier"], "free");
    assert_eq!(with_props(&rig), 2);
    // Withdrawn: the types are sent; the properties are not (nothing to restore yet).
    rig.script.queue(gdpr_info(false));
    rig.ticks(2);
    let last = rig.script.reconciles().pop().unwrap();
    assert_eq!(last.consent_mode, Some(ConsentMode::DENIED));
    assert!(last.user_properties.is_none());
    // Granted again: restored again.
    rig.script.queue(gdpr_info(true));
    rig.ticks(2);
    let last = rig.script.reconciles().pop().unwrap();
    assert_eq!(last.user_properties.as_ref().unwrap()["tier"], "free");
    assert_eq!(with_props(&rig), 3);
    // The simulation saw the status each time.
    let regimes: Vec<_> = rig
        .carried
        .iter()
        .filter_map(|m| match &m.message {
            HostMessage::ConsentStatus(s) => Some(s.analytics),
            _ => None,
        })
        .collect();
    assert_eq!(
        regimes,
        [
            AllowDeny::Denied,
            AllowDeny::Allowed,
            AllowDeny::Denied,
            AllowDeny::Allowed
        ]
    );
}

#[test]
fn crash_denied_sets_delete_unsent() {
    let crash = |rig: &Rig| -> Vec<port::CrashCollection> {
        rig.script
            .reconciles()
            .iter()
            .filter_map(|d| d.crash_collection)
            .collect()
    };
    // crash.consent = consent: the first reconcile at attach already deletes.
    let mut cfg = config(Platform::Ios);
    cfg.bindings.crash.consent = CrashConsent::Consent;
    let mut rig = Rig::with(cfg, None, engine(false));
    rig.start_with(gdpr(&[], false));
    assert_eq!(
        crash(&rig),
        [port::CrashCollection {
            enabled: false,
            delete_unsent: true
        }]
    );
    rig.script.queue(gdpr_info(true));
    rig.ticks(2);
    rig.script.queue(gdpr_info(false));
    rig.ticks(2);
    assert_eq!(
        crash(&rig),
        [
            port::CrashCollection {
                enabled: false,
                delete_unsent: true
            },
            port::CrashCollection {
                enabled: true,
                delete_unsent: false
            },
            port::CrashCollection {
                enabled: false,
                delete_unsent: true
            },
        ]
    );
    // crash.consent = legitimate_interest (the default): collection stays on.
    let mut rig = Rig::new(Platform::Ios);
    rig.start_with(gdpr(&[], false));
    rig.script.queue(gdpr_info(true));
    rig.script.queue(gdpr_info(false));
    rig.ticks(3);
    assert_eq!(
        crash(&rig),
        [port::CrashCollection {
            enabled: true,
            delete_unsent: false
        }]
    );
}

#[test]
fn consent_status_follows_tracking_and_policy() {
    // `tracking.status` and a desired ads policy re-derive the facets.
    let mut rig = Rig::attached(Platform::Ios);
    let statuses = |rig: &Rig| -> Vec<ConsentStatus> {
        rig.carried
            .iter()
            .filter_map(|m| match &m.message {
                HostMessage::ConsentStatus(s) => Some(*s),
                _ => None,
            })
            .collect()
    };
    assert_eq!(statuses(&rig).len(), 1);
    assert_eq!(statuses(&rig)[0].att, AttStatus::NotDetermined);
    rig.script
        .queue(ProviderEvent::TrackingStatus(port::TrackingStatus {
            att: AttStatus::Authorized,
        }));
    rig.ticks(2);
    assert_eq!(statuses(&rig).last().unwrap().att, AttStatus::Authorized);
    let mut info = ev::consent_info(ConsentState::Obtained, true);
    info.trigger = ConsentTrigger::PrivacyOptions;
    rig.script.queue(ProviderEvent::ConsentInfo(Box::new(info)));
    rig.ticks(2);
    assert!(
        rig.carried
            .iter()
            .filter(|m| m.message.kind() == HostKind::ConsentStatus)
            .count()
            >= 2
    );
}
