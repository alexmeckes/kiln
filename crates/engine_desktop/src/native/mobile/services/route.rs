//! B3: the closed routing table of version 1. Each outbound port message concerns exactly one
//! service; `begin_session` and `reconcile` are split per service. Every match is exhaustive,
//! so a new request kind, effect, refresh or `Desired` field does not compile until it is routed.
use engine_platform::wire::{Effect as WireEffect, RequestKind, Service};
use engine_platform_host::port::{BeginSession, Desired, EffectBody, RefreshWhat};
use std::collections::{BTreeMap, BTreeSet};

/// The service of a `request`; `persistence.flush` is served by MobileCore's saves.
pub(super) fn request(kind: RequestKind) -> Option<Service> {
    use RequestKind as K;
    Some(match kind {
        K::AdsShow => Service::Ads,
        K::PurchasesBuy | K::PurchasesRestore | K::PurchasesRefreshCatalog => Service::Purchases,
        K::ConsentGather | K::ConsentPrivacyOptions => Service::Consent,
        K::TrackingAuthorize => Service::Tracking,
        K::NotificationsAuthorize => Service::Notifications,
        K::RemoteConfigFetch => Service::RemoteConfig,
        K::ReviewRequest => Service::Review,
        K::ShareImage => Service::Share,
        K::PersistenceFlush => return None,
        K::SystemOpenStorePage => Service::StorePage,
        K::CloudUpload | K::CloudDownload | K::CloudAdopt => Service::Cloud,
    })
}

/// The service of an `effect`: analytics events, receipts and forwarded paid events go to
/// analytics (the forwarded `ads.paid` is `port.rs`'s `EffectBody::AdsPaid`).
pub(super) fn effect(effect: &EffectBody) -> Service {
    match effect {
        EffectBody::World(WireEffect::HapticsPlay { .. }) => Service::Haptics,
        EffectBody::World(WireEffect::AnalyticsEvent { .. }) => Service::Analytics,
        EffectBody::World(WireEffect::SystemOpenUrl { .. }) => Service::OpenUrl,
        EffectBody::World(WireEffect::PlatformReceipt { .. }) => Service::Analytics,
        EffectBody::AdsPaid(_) => Service::Analytics,
    }
}

/// The service of a `refresh`.
pub(super) fn refresh(what: RefreshWhat) -> Service {
    match what {
        RefreshWhat::Catalog | RefreshWhat::Entitlements | RefreshWhat::Unfinished => {
            Service::Purchases
        }
        RefreshWhat::ConsentInfo => Service::Consent,
        RefreshWhat::RemoteConfig => Service::RemoteConfig,
    }
}

/// The service of every `finish`.
pub(super) const FINISH: Service = Service::Purchases;

/// One `begin_session` per served service, each carrying only that service's entry.
pub(super) fn begin_session(
    session: &BeginSession,
    served: &BTreeSet<Service>,
) -> Vec<(Service, BeginSession)> {
    served
        .iter()
        .map(|service| {
            let mut one = session.clone();
            one.services = session
                .services
                .get(service)
                .map(|config| BTreeMap::from([(*service, config.clone())]))
                .unwrap_or_default();
            (*service, one)
        })
        .collect()
}

/// One `reconcile` per service that has a field, with only that service's fields and the same
/// revision, in service order.
pub(super) fn reconcile(desired: &Desired) -> Vec<(Service, Desired)> {
    let Desired {
        revision,
        notifications,
        user_properties,
        ads_preload,
        ads_request_configuration,
        consent_mode,
        crash_collection,
    } = desired;
    let mut split: BTreeMap<Service, Desired> = BTreeMap::new();
    let empty = || Desired {
        revision: *revision,
        notifications: None,
        user_properties: None,
        ads_preload: None,
        ads_request_configuration: None,
        consent_mode: None,
        crash_collection: None,
    };
    fn part(
        split: &mut BTreeMap<Service, Desired>,
        service: Service,
        empty: impl FnOnce() -> Desired,
    ) -> &mut Desired {
        split.entry(service).or_insert_with(empty)
    }
    if let Some(value) = notifications {
        part(&mut split, Service::Notifications, empty).notifications = Some(value.clone());
    }
    if let Some(value) = user_properties {
        part(&mut split, Service::Analytics, empty).user_properties = Some(value.clone());
    }
    if let Some(value) = consent_mode {
        part(&mut split, Service::Analytics, empty).consent_mode = Some(*value);
    }
    if let Some(value) = crash_collection {
        part(&mut split, Service::Crash, empty).crash_collection = Some(*value);
    }
    if let Some(value) = ads_preload {
        part(&mut split, Service::Ads, empty).ads_preload = Some(value.clone());
    }
    if let Some(value) = ads_request_configuration {
        part(&mut split, Service::Ads, empty).ads_request_configuration = Some(*value);
    }
    split.into_iter().collect()
}
