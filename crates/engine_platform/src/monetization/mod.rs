//! Ads and purchases semantics.
//!
//! Admission dispatches to exactly these functions. Bodies are total and never panic; what
//! they store keeps both validators passing for any decodable message. The entitlement
//! table lives in [`entitlements`].
//!
//! Function list:
//!
//! * facts: [`apply_ads_availability`], [`apply_ads_revenue`], [`apply_purchases_catalog`],
//!   [`apply_purchases_entitlements`]
//! * request parameter checks: [`check_request`] (`ads.show`, `purchases.buy`,
//!   `purchases.restore`, `purchases.refresh_catalog`, including `InboxFull`)
//! * desired state: [`check_ad_preload`], [`check_ads_request_configuration`]
//! * reads: [`entitled`], [`product`]
pub(crate) mod entitlements;

use crate::state::{AvailabilityEntry, Ctx, MAX_INBOX, PlatformError, PlatformState};
use crate::wire::{
    AdFormat, AdsAvailability, AdsRequestConfiguration, AdsRevenue, CatalogProduct, EntState,
    PlatformRequest, PurchasesCatalog, PurchasesEntitlements, ReceiptCode,
};

/// `ads.availability`: upserted by `(format, placement)`. Undeclared placements are dropped
/// (receipt `unknown_placement`).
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
/// `purchases.entitlements`: a `complete` snapshot replaces the table and a partial one
/// upserts; a provisional entitlement newer than the snapshot's `basis_serial` survives
/// both (see [`entitlements`]).
pub fn apply_purchases_entitlements(ctx: &mut Ctx, data: PurchasesEntitlements) {
    entitlements::apply_snapshot(ctx, data);
}

/// Parameter check for the monetization request kinds, after the foundation's own shape
/// and key checks. `ads.show` needs a declared placement of the requested format;
/// `purchases.buy` a quantity within the product's `max_quantity`. Both are refused with
/// `InboxFull` below two free inbox slots, so a grant they produce always fits.
pub fn check_request(ctx: &Ctx, request: &PlatformRequest) -> Result<(), PlatformError> {
    let free = MAX_INBOX.saturating_sub(ctx.state.inbox.items.len());
    match request {
        PlatformRequest::AdsShow { format, placement } => {
            let matches = ctx
                .manifest
                .placements
                .iter()
                .any(|p| p.key == *placement && p.format == *format);
            if !matches {
                return Err(PlatformError::InvalidParameters);
            }
            if free < 2 {
                return Err(PlatformError::InboxFull);
            }
        }
        PlatformRequest::PurchasesBuy { product, quantity } => {
            let allowed = ctx
                .manifest
                .products
                .iter()
                .any(|p| p.key == *product && (1..=p.max_quantity).contains(quantity));
            if !allowed {
                return Err(PlatformError::InvalidParameters);
            }
            if free < 2 {
                return Err(PlatformError::InboxFull);
            }
        }
        _ => {}
    }
    Ok(())
}
/// Check of a desired `ads.preload` set: every format needs a declared placement, since
/// `ads.show` could never present it.
pub fn check_ad_preload(ctx: &Ctx, formats: &[AdFormat]) -> Result<(), PlatformError> {
    if formats
        .iter()
        .all(|format| ctx.manifest.placements.iter().any(|p| p.format == *format))
    {
        Ok(())
    } else {
        Err(PlatformError::UnknownKey)
    }
}
/// Check of a desired `ads.request_configuration`. Every value of the closed rating and
/// age-treatment sets is acceptable; the host applies the result in full.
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
