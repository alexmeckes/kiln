//! The entitlement table: provisional entitlements from grants and the merge of host
//! snapshots by `basis_serial`.
//!
//! A purchase grant of a non-consumable, auto-renewable or non-renewing product writes a
//! *provisional* `active` entitlement carrying the grant's `granted_serial` (the
//! `admission_serial` it was admitted at). A snapshot's `basis_serial` is the world's
//! `admission_serial` when the driver issued the store query, so a snapshot older than a
//! grant (`basis_serial < granted_serial`) cannot have seen it and must not erase it. A
//! `complete` snapshot replaces the table but keeps such items; a partial one upserts.
//! `EntitlementChanged` goes to the inbox on an effective change only.
use crate::ledger::push_inbox;
use crate::manifest::ProductKind;
use crate::state::{Ctx, Entitlement, InboxItem, MAX_ENTITLEMENTS, MAX_INBOX};
use crate::wire::{EntState, PurchasesEntitlements, ReceiptCode, Transaction};
use std::collections::BTreeMap;

fn entitled(state: EntState) -> bool {
    matches!(state, EntState::Active | EntState::Grace)
}

/// Whether a product moving from `old` to `new` (`None` is absent) is an effective change:
/// `entitled` flips, or an entitled state becomes another entitled one (`grace` and
/// `active`). Moves between states that all deny access are not.
fn effective(old: Option<EntState>, new: Option<EntState>) -> bool {
    let (was, is) = (old.is_some_and(entitled), new.is_some_and(entitled));
    was != is || (was && old != new)
}

/// A purchase grant: the provisional `active` entitlement of a non-consumable or
/// subscription product. Consumables have none.
pub(crate) fn grant(
    ctx: &mut Ctx,
    product: &str,
    kind: ProductKind,
    transaction: &Transaction,
    serial: u64,
) {
    if kind == ProductKind::Consumable {
        return;
    }
    let items = &mut ctx.state.entitlements.items;
    let was = items.get(product).map(|item| item.state);
    if was.is_none() && items.len() >= MAX_ENTITLEMENTS {
        return;
    }
    let mut item = match items.get(product) {
        Some(item) if item.state == EntState::Active => item.clone(),
        _ => Entitlement {
            state: EntState::Active,
            provisional_serial: None,
            as_of_utc_ms: transaction.purchased_utc_ms,
            original_transaction_id: transaction.original_id.clone(),
            expires_utc_ms: None,
            ownership: transaction.ownership,
        },
    };
    item.provisional_serial = Some(serial);
    items.insert(product.to_owned(), item);
    if effective(was, Some(EntState::Active)) {
        push_inbox(
            ctx.state,
            InboxItem::EntitlementChanged {
                product: product.to_owned(),
                state: EntState::Active,
            },
        );
    }
}

/// `purchases.entitlements`: merge a snapshot by `basis_serial`. Items naming an
/// undeclared product are dropped with `unknown_product`. Changes reach the inbox while it
/// has room; the table is the truth either way (`entitled`).
pub(crate) fn apply_snapshot(ctx: &mut Ctx, data: PurchasesEntitlements) {
    let basis = data.basis_serial;
    let newer_than_query = |item: &Entitlement| item.provisional_serial.is_some_and(|g| g > basis);
    let before = ctx.state.entitlements.items.clone();
    let mut next: BTreeMap<String, Entitlement> = if data.complete {
        before
            .iter()
            .filter(|(_, item)| newer_than_query(item))
            .map(|(key, item)| (key.clone(), item.clone()))
            .collect()
    } else {
        before.clone()
    };
    for item in data.items {
        if !ctx.manifest.products.iter().any(|p| p.key == item.product) {
            ctx.push_receipt(
                "purchases.entitlements",
                ReceiptCode::UnknownProduct,
                &item.product,
            );
            continue;
        }
        if next.get(&item.product).is_some_and(newer_than_query) {
            continue;
        }
        if !next.contains_key(&item.product) && next.len() >= MAX_ENTITLEMENTS {
            continue;
        }
        next.insert(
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
    let mut changes = Vec::new();
    for key in before.keys().chain(next.keys()) {
        let old = before.get(key).map(|item| item.state);
        let new = next.get(key).map(|item| item.state);
        if effective(old, new) && !changes.iter().any(|(seen, _)| seen == key) {
            // A removal from a complete snapshot reads as `expired`.
            changes.push((key.clone(), new.unwrap_or(EntState::Expired)));
        }
    }
    changes.sort();
    ctx.state.entitlements.items = next;
    for (product, state) in changes {
        if ctx.state.inbox.items.len() >= MAX_INBOX {
            break;
        }
        push_inbox(ctx.state, InboxItem::EntitlementChanged { product, state });
    }
}
