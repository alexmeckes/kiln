//! Host resource ownership, independent of simulation/checkpoints and I/O.
//!
//! A ticket reserves capacity until its producer settles, including after the
//! last owner cancels. Only a matching live ticket may publish. Hosts must drop
//! evicted payloads and reject over-budget decoder output before admission.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_SERIAL: u64 = (1 << 53) - 1;
const MAX_ENTRIES: usize = 4096;
const MAX_OWNERS: usize = 128;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub encoded: u64,
    pub decoded: u64,
    pub concurrent: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub encoded: u64,
    pub decoded: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ticket {
    pub serial: u64,
    pub request: Request,
}
#[derive(Clone, Debug)]
enum State {
    Queued,
    Loading { serial: u64, cancelled: bool },
    Ready { encoded: u64, decoded: u64 },
    Failed(String),
}
struct Entry {
    request: Request,
    state: State,
    used: u64,
    owner_count: usize,
}
struct Owner {
    ids: BTreeSet<String>,
    priority: u8,
}
#[derive(Clone, Debug, Serialize)]
pub struct EntryStatus {
    pub id: String,
    pub phase: &'static str,
    pub owners: usize,
    pub error: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub budget: Budget,
    pub resident_encoded: u64,
    pub resident_decoded: u64,
    pub reserved_encoded: u64,
    pub reserved_decoded: u64,
    pub in_flight: usize,
    pub owners: usize,
    pub entries: Vec<EntryStatus>,
    pub started: u64,
    pub evicted: u64,
    pub discarded: u64,
}

pub struct ResourceLedger {
    budget: Budget,
    entries: BTreeMap<String, Entry>,
    owners: BTreeMap<String, Owner>,
    serial: u64,
    clock: u64,
    eviction_count: u64,
    discarded: u64,
    resident_encoded: u64,
    resident_decoded: u64,
    reserved_encoded: u64,
    reserved_decoded: u64,
    in_flight: usize,
}
impl ResourceLedger {
    pub fn new(budget: Budget) -> Result<Self, String> {
        if budget.encoded == 0
            || budget.encoded > 512 * 1024 * 1024
            || budget.decoded > 1024 * 1024 * 1024
            || !(1..=8).contains(&budget.concurrent)
        {
            return Err("Invalid resource budget".into());
        }
        Ok(Self {
            budget,
            entries: BTreeMap::new(),
            owners: BTreeMap::new(),
            serial: 0,
            clock: 0,
            eviction_count: 0,
            discarded: 0,
            resident_encoded: 0,
            resident_decoded: 0,
            reserved_encoded: 0,
            reserved_decoded: 0,
            in_flight: 0,
        })
    }
    #[inline]
    fn account_leave(&mut self, request: &Request, state: &State) {
        match state {
            State::Loading { .. } => {
                self.in_flight -= 1;
                self.reserved_encoded -= request.encoded;
                self.reserved_decoded -= request.decoded;
            }
            State::Ready { encoded, decoded } => {
                self.resident_encoded -= *encoded;
                self.resident_decoded -= *decoded;
            }
            State::Queued | State::Failed(_) => {}
        }
    }
    fn set_entry_state(&mut self, id: &str, new_state: State) {
        let Some(entry) = self.entries.get_mut(id) else {
            return;
        };
        let old_state = std::mem::replace(&mut entry.state, new_state);
        let req_encoded = entry.request.encoded;
        let req_decoded = entry.request.decoded;
        let new_snapshot = match &entry.state {
            State::Loading { .. } => Some((true, req_encoded, req_decoded)),
            State::Ready { encoded, decoded } => Some((false, *encoded, *decoded)),
            State::Queued | State::Failed(_) => None,
        };
        match old_state {
            State::Loading { .. } => {
                self.in_flight -= 1;
                self.reserved_encoded -= req_encoded;
                self.reserved_decoded -= req_decoded;
            }
            State::Ready { encoded, decoded } => {
                self.resident_encoded -= encoded;
                self.resident_decoded -= decoded;
            }
            State::Queued | State::Failed(_) => {}
        }
        if let Some((is_loading, encoded, decoded)) = new_snapshot {
            if is_loading {
                self.in_flight += 1;
                self.reserved_encoded += encoded;
                self.reserved_decoded += decoded;
            } else {
                self.resident_encoded += encoded;
                self.resident_decoded += decoded;
            }
        }
    }
    /// O(1) running count of currently in-flight reservations.
    #[inline]
    pub fn in_flight(&self) -> usize {
        self.in_flight
    }
    /// O(1) running byte totals: `(resident_encoded, resident_decoded, reserved_encoded, reserved_decoded)`.
    #[inline]
    pub fn byte_totals(&self) -> (u64, u64, u64, u64) {
        (
            self.resident_encoded,
            self.resident_decoded,
            self.reserved_encoded,
            self.reserved_decoded,
        )
    }
    /// Replace one complete owner read set atomically. Lower priority wins.
    /// Speculative sets can exceed the budget and report partial readiness.
    pub fn own(&mut self, owner: &str, requests: Vec<Request>, priority: u8) -> Result<(), String> {
        if owner.is_empty()
            || owner.len() > 128
            || requests.len() > MAX_ENTRIES
            || (!self.owners.contains_key(owner) && self.owners.len() >= MAX_OWNERS)
        {
            return Err("Resource owner capacity or identity is invalid".into());
        }
        let mut selected = BTreeMap::new();
        for request in requests {
            if !crate::is_lowercase_sha256(&request.id)
                || request.encoded == 0
                || request.encoded > self.budget.encoded
                || request.decoded > self.budget.decoded
            {
                return Err("Invalid resource identity or reservation exceeds budget".into());
            }
            if let Some(prior) = self.entries.get(&request.id)
                && prior.request != request
            {
                return Err("Immutable resource reservation changed".into());
            }
            if let Some(prior) = selected.insert(request.id.clone(), request.clone())
                && prior != request
            {
                return Err("Conflicting resource descriptors".into());
            }
        }
        let added = selected
            .keys()
            .filter(|id| !self.entries.contains_key(*id))
            .count();
        let available = MAX_ENTRIES - self.entries.len();
        let reclaimable = self
            .entries
            .iter()
            .filter(|(id, e)| {
                !selected.contains_key(*id)
                    && e.owner_count == 0
                    && !matches!(e.state, State::Loading { .. })
            })
            .count();
        if added > available + reclaimable {
            return Err("Resource entry capacity exceeded".into());
        }
        self.clock = self
            .clock
            .checked_add(1)
            .ok_or("Resource clock exhausted")?;
        while self.entries.len() + added > MAX_ENTRIES {
            let id = self
                .entries
                .iter()
                .filter(|(id, e)| {
                    !selected.contains_key(*id)
                        && e.owner_count == 0
                        && !matches!(e.state, State::Loading { .. })
                })
                .min_by_key(|(id, e)| (e.used, (*id).clone()))
                .map(|(id, _)| id.clone())
                .unwrap();
            self.evict(&id);
        }
        for (id, request) in &selected {
            self.entries
                .entry(id.clone())
                .or_insert_with(|| Entry {
                    request: request.clone(),
                    state: State::Queued,
                    used: self.clock,
                    owner_count: 0,
                })
                .used = self.clock;
        }
        let new_ids: BTreeSet<String> = selected.into_keys().collect();
        for id in &new_ids {
            if let Some(entry) = self.entries.get_mut(id) {
                entry.owner_count += 1;
            }
        }
        if let Some(previous) = self.owners.insert(
            owner.into(),
            Owner {
                ids: new_ids,
                priority,
            },
        ) {
            for id in &previous.ids {
                if let Some(entry) = self.entries.get_mut(id) {
                    entry.owner_count -= 1;
                }
            }
        }
        self.cancel_unowned();
        Ok(())
    }
    pub fn release(&mut self, owner: &str) {
        if let Some(previous) = self.owners.remove(owner) {
            for id in &previous.ids {
                if let Some(entry) = self.entries.get_mut(id) {
                    entry.owner_count -= 1;
                }
            }
        }
        self.cancel_unowned();
    }
    pub fn clear(&mut self) {
        self.owners.clear();
        for entry in self.entries.values_mut() {
            entry.owner_count = 0;
        }
        self.cancel_unowned();
        self.trim();
    }
    fn cancel_unowned(&mut self) {
        for entry in self.entries.values_mut() {
            if entry.owner_count == 0
                && let State::Loading { cancelled, .. } = &mut entry.state
            {
                *cancelled = true;
            }
        }
    }
    fn evict(&mut self, id: &str) {
        if let Some(removed) = self.entries.remove(id) {
            self.account_leave(&removed.request, &removed.state);
            self.eviction_count = self.eviction_count.saturating_add(1);
        }
    }
    /// Explicit scene teardown drops all unowned cache entries. In-flight
    /// reservations cannot be reclaimed until settle() acknowledges completion.
    pub fn trim(&mut self) {
        let ids: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.owner_count == 0 && !matches!(e.state, State::Loading { .. }))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.evict(&id);
        }
    }
    /// Reserve before starting an actual fetch/decode. Never start work when
    /// this returns None. A blocked owner must wait or fail without evicting pins.
    pub fn reserve_next(&mut self) -> Result<Option<Ticket>, String> {
        if self.in_flight >= self.budget.concurrent {
            return Ok(None);
        }
        let mut candidates: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.owner_count > 0 && matches!(e.state, State::Queued))
            .filter_map(|(id, _)| {
                self.owners
                    .values()
                    .filter(|o| o.ids.contains(id))
                    .map(|o| o.priority)
                    .min()
                    .map(|priority| (priority, id.clone()))
            })
            .collect();
        candidates.sort();
        for (_, id) in candidates {
            let request = self.entries[&id].request.clone();
            loop {
                if self.resident_encoded + self.reserved_encoded + request.encoded
                    <= self.budget.encoded
                    && self.resident_decoded + self.reserved_decoded + request.decoded
                        <= self.budget.decoded
                {
                    break;
                }
                let victim = self
                    .entries
                    .iter()
                    .filter(|(_, e)| e.owner_count == 0 && matches!(e.state, State::Ready { .. }))
                    .min_by_key(|(id, e)| (e.used, (*id).clone()))
                    .map(|(id, _)| id.clone());
                if let Some(victim) = victim {
                    self.evict(&victim);
                } else {
                    break;
                }
            }
            if self.resident_encoded + self.reserved_encoded + request.encoded > self.budget.encoded
                || self.resident_decoded + self.reserved_decoded + request.decoded
                    > self.budget.decoded
            {
                continue;
            }
            if self.serial == MAX_SERIAL {
                return Err("Resource ticket serial exhausted".into());
            }
            self.serial += 1;
            let serial = self.serial;
            self.set_entry_state(
                &id,
                State::Loading {
                    serial,
                    cancelled: false,
                },
            );
            return Ok(Some(Ticket { serial, request }));
        }
        Ok(None)
    }
    pub fn cancelled(&self, ticket: &Ticket) -> bool {
        !matches!(self.entries.get(&ticket.request.id).map(|e|&e.state),Some(State::Loading{serial,cancelled:false}) if *serial==ticket.serial)
    }
    /// `Ok((encoded,decoded))` is the payload that will remain retained by the
    /// host. False means drop it: cancelled, obsolete, failed or over budget.
    pub fn settle(
        &mut self,
        ticket: &Ticket,
        result: Result<(u64, u64), String>,
    ) -> Result<bool, String> {
        let Some(entry) = self.entries.get(&ticket.request.id) else {
            return Ok(false);
        };
        let State::Loading { serial, cancelled } = entry.state else {
            return Ok(false);
        };
        if serial != ticket.serial || entry.request != ticket.request {
            return Ok(false);
        }
        let owned = entry.owner_count > 0;
        if cancelled || !owned {
            self.discarded += 1;
            if owned {
                self.set_entry_state(&ticket.request.id, State::Queued);
            } else {
                self.evict(&ticket.request.id);
            }
            return Ok(false);
        }
        let state = match result {
            Ok((encoded, decoded))
                if encoded <= ticket.request.encoded && decoded <= ticket.request.decoded =>
            {
                State::Ready { encoded, decoded }
            }
            Ok(_) => State::Failed("Resource result exceeds its reservation".into()),
            Err(message) => State::Failed(message.chars().take(600).collect()),
        };
        let accepted = matches!(state, State::Ready { .. });
        self.set_entry_state(&ticket.request.id, state);
        Ok(accepted)
    }
    /// Failed immutable data never retries implicitly on every frame.
    pub fn retry(&mut self, id: &str) -> Result<(), String> {
        let entry = self.entries.get(id).ok_or("Unknown resource")?;
        if !matches!(entry.state, State::Failed(_)) {
            return Err("Only failed resources can retry".into());
        }
        self.set_entry_state(id, State::Queued);
        Ok(())
    }
    pub fn ready(&self, owner: &str) -> bool {
        self.owners.get(owner).is_some_and(|o| {
            o.ids
                .iter()
                .all(|id| matches!(self.entries[id].state, State::Ready { .. }))
        })
    }
    pub fn ids(&self, owner: &str) -> BTreeSet<String> {
        self.owners
            .get(owner)
            .map(|o| o.ids.clone())
            .unwrap_or_default()
    }
    pub fn retained(&self) -> BTreeSet<String> {
        self.entries
            .iter()
            .filter(|(_, e)| matches!(e.state, State::Ready { .. }))
            .map(|(id, _)| id.clone())
            .collect()
    }
    pub fn status(&self) -> Status {
        let mut status = Status {
            budget: self.budget,
            resident_encoded: self.resident_encoded,
            resident_decoded: self.resident_decoded,
            reserved_encoded: self.reserved_encoded,
            reserved_decoded: self.reserved_decoded,
            in_flight: self.in_flight,
            owners: self.owners.len(),
            entries: Vec::with_capacity(self.entries.len()),
            started: self.serial,
            evicted: self.eviction_count,
            discarded: self.discarded,
        };
        #[cfg(debug_assertions)]
        let (mut chk_re, mut chk_rd, mut chk_se, mut chk_sd, mut chk_if) =
            (0u64, 0u64, 0u64, 0u64, 0usize);
        for (id, e) in &self.entries {
            let (phase, error) = match &e.state {
                State::Queued => ("queued", None),
                State::Loading { cancelled, .. } => {
                    #[cfg(debug_assertions)]
                    {
                        chk_if += 1;
                        chk_se += e.request.encoded;
                        chk_sd += e.request.decoded;
                    }
                    (if *cancelled { "cancelling" } else { "loading" }, None)
                }
                State::Ready { encoded, decoded } => {
                    #[cfg(debug_assertions)]
                    {
                        chk_re += *encoded;
                        chk_rd += *decoded;
                    }
                    ("ready", None)
                }
                State::Failed(error) => ("failed", Some(error.clone())),
            };
            status.entries.push(EntryStatus {
                id: id.clone(),
                phase,
                owners: e.owner_count,
                error,
            });
        }
        #[cfg(debug_assertions)]
        {
            debug_assert_eq!(chk_re, self.resident_encoded);
            debug_assert_eq!(chk_rd, self.resident_decoded);
            debug_assert_eq!(chk_se, self.reserved_encoded);
            debug_assert_eq!(chk_sd, self.reserved_decoded);
            debug_assert_eq!(chk_if, self.in_flight);
        }
        status
    }
}
