//! STUB, handed to PS-3: ads and purchases semantics.
//!
//! PS-2a dispatches to exactly these functions. PS-3 replaces the bodies and may add files
//! under `monetization/`, but must keep every signature. Stub bodies are total and never
//! panic; what a stub stores keeps both validators passing for any decodable message.
//!
//! Function list:
//!
//! * facts: [`apply_ads_availability`], [`apply_ads_revenue`], [`apply_purchases_catalog`],
//!   [`apply_purchases_entitlements`]
//! * request parameter checks: [`check_request`] (`ads.show`, `purchases.buy`,
//!   `purchases.restore`, `purchases.refresh_catalog`, including `InboxFull`)
//! * desired state: [`check_ad_preload`], [`check_ads_request_configuration`]
//! * reads: [`entitled`], [`product`]
use crate::state::{AvailabilityEntry, Ctx, Entitlement, PlatformError, PlatformState};
use crate::wire::{
    AdFormat, AdsAvailability, AdsRequestConfiguration, AdsRevenue, CatalogProduct, EntState,
    PlatformRequest, PurchasesCatalog, PurchasesEntitlements, ReceiptCode,
};

/// `ads.availability`: upserted by `(format, placement)`. The stub drops undeclared
/// placements (receipt `unknown_placement`).
pub fn apply_ads_availability(ctx: &mut Ctx, data: AdsAvailability) {
    if !ctx
        .manifest
        .placements
        .iter()
        .any(|p| p.key == data.placement)
    {
        ctx.push_receipt(
            "ads.availability",
            ReceiptCode::UnknownPlacement,
            &data.placement,
        );
        return;
    }
    let entries = &mut ctx.state.facts.ads_availability;
    let entry = AvailabilityEntry {
        format: data.format,
        placement: data.placement,
        ready: data.ready,
    };
    match entries.binary_search_by(|e| {
        (e.format, e.placement.as_str()).cmp(&(entry.format, entry.placement.as_str()))
    }) {
        Ok(at) => entries[at] = entry,
        Err(at) => entries.insert(at, entry),
    }
}
/// `ads.revenue`: stored as the latest fact. Grants never depend on it.
pub fn apply_ads_revenue(ctx: &mut Ctx, data: AdsRevenue) {
    ctx.state.facts.ads_revenue = Some(data);
}
/// `purchases.catalog`: stored as the latest fact.
pub fn apply_purchases_catalog(ctx: &mut Ctx, data: PurchasesCatalog) {
    ctx.state.facts.catalog = Some(data);
}
/// `purchases.entitlements`: the stub replaces the table for a complete snapshot and
/// upserts for a partial one (to the 64-item bound). PS-3 merges by `basis_serial`.
pub fn apply_purchases_entitlements(ctx: &mut Ctx, data: PurchasesEntitlements) {
    let items = &mut ctx.state.entitlements.items;
    if data.complete {
        items.clear();
    }
    for item in data.items {
        if items.len() >= crate::state::MAX_ENTITLEMENTS && !items.contains_key(&item.product) {
            continue;
        }
        items.insert(
            item.product,
            Entitlement {
                state: item.state,
                provisional_serial: None,
                as_of_utc_ms: data.as_of_utc_ms,
                original_transaction_id: item.original_transaction_id,
                expires_utc_ms: item.expires_utc_ms,
                ownership: item.ownership,
            },
        );
    }
}

/// Parameter check for the monetization request kinds, after the foundation's own shape
/// and key checks. PS-3 adds format and quantity checks and `InboxFull`. The stub accepts.
pub fn check_request(_ctx: &Ctx, _request: &PlatformRequest) -> Result<(), PlatformError> {
    Ok(())
}
/// Check of a desired `ads.preload` set. The stub accepts.
pub fn check_ad_preload(_ctx: &Ctx, _formats: &[AdFormat]) -> Result<(), PlatformError> {
    Ok(())
}
/// Check of a desired `ads.request_configuration`. The stub accepts.
pub fn check_ads_request_configuration(
    _ctx: &Ctx,
    _configuration: &AdsRequestConfiguration,
) -> Result<(), PlatformError> {
    Ok(())
}

/// Whether the product's entitlement is `active` or `grace`.
pub fn entitled(state: &PlatformState, product: &str) -> bool {
    state
        .entitlements
        .items
        .get(product)
        .is_some_and(|item| matches!(item.state, EntState::Active | EntState::Grace))
}
/// The catalog entry of a product from the latest `purchases.catalog` fact.
pub fn product<'a>(state: &'a PlatformState, key: &str) -> Option<&'a CatalogProduct> {
    state
        .facts
        .catalog
        .as_ref()?
        .products
        .iter()
        .find(|product| product.product == key)
}
