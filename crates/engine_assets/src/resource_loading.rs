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
        })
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
            if request.id.len() != 64
                || !request
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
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
                    && self.owner_count(id) == 0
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
                        && self.owner_count(id) == 0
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
                })
                .used = self.clock;
        }
        self.owners.insert(
            owner.into(),
            Owner {
                ids: selected.into_keys().collect(),
                priority,
            },
        );
        self.cancel_unowned();
        Ok(())
    }
    pub fn release(&mut self, owner: &str) {
        self.owners.remove(owner);
        self.cancel_unowned();
    }
    pub fn clear(&mut self) {
        self.owners.clear();
        self.cancel_unowned();
        self.trim();
    }
    fn owner_count(&self, id: &str) -> usize {
        self.owners.values().filter(|o| o.ids.contains(id)).count()
    }
    fn cancel_unowned(&mut self) {
        for (id, entry) in &mut self.entries {
            if !self.owners.values().any(|owner| owner.ids.contains(id))
                && let State::Loading { cancelled, .. } = &mut entry.state
            {
                *cancelled = true;
            }
        }
    }
    fn evict(&mut self, id: &str) {
        if self.entries.remove(id).is_some() {
            self.eviction_count = self.eviction_count.saturating_add(1);
        }
    }
    /// Explicit scene teardown drops all unowned cache entries. In-flight
    /// reservations cannot be reclaimed until settle() acknowledges completion.
    pub fn trim(&mut self) {
        let ids: Vec<_> = self
            .entries
            .iter()
            .filter(|(id, e)| {
                self.owner_count(id) == 0 && !matches!(e.state, State::Loading { .. })
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.evict(&id);
        }
    }
    /// Reserve before starting an actual fetch/decode. Never start work when
    /// this returns None. A blocked owner must wait or fail without evicting pins.
    pub fn reserve_next(&mut self) -> Result<Option<Ticket>, String> {
        let status = self.status();
        if status.in_flight >= self.budget.concurrent {
            return Ok(None);
        }
        let mut candidates: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| matches!(e.state, State::Queued))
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
                let status = self.status();
                if status.resident_encoded + status.reserved_encoded + request.encoded
                    <= self.budget.encoded
                    && status.resident_decoded + status.reserved_decoded + request.decoded
                        <= self.budget.decoded
                {
                    break;
                }
                let victim = self
                    .entries
                    .iter()
                    .filter(|(key, e)| {
                        self.owner_count(key) == 0 && matches!(e.state, State::Ready { .. })
                    })
                    .min_by_key(|(id, e)| (e.used, (*id).clone()))
                    .map(|(id, _)| id.clone());
                if let Some(victim) = victim {
                    self.evict(&victim);
                } else {
                    break;
                }
            }
            let status = self.status();
            if status.resident_encoded + status.reserved_encoded + request.encoded
                > self.budget.encoded
                || status.resident_decoded + status.reserved_decoded + request.decoded
                    > self.budget.decoded
            {
                continue;
            }
            if self.serial == MAX_SERIAL {
                return Err("Resource ticket serial exhausted".into());
            }
            self.serial += 1;
            self.entries.get_mut(&id).unwrap().state = State::Loading {
                serial: self.serial,
                cancelled: false,
            };
            return Ok(Some(Ticket {
                serial: self.serial,
                request,
            }));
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
        let owned = self.owner_count(&ticket.request.id) > 0;
        if cancelled || !owned {
            self.discarded += 1;
            if owned {
                self.entries.get_mut(&ticket.request.id).unwrap().state = State::Queued;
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
        self.entries.get_mut(&ticket.request.id).unwrap().state = state;
        Ok(accepted)
    }
    /// Failed immutable data never retries implicitly on every frame.
    pub fn retry(&mut self, id: &str) -> Result<(), String> {
        let entry = self.entries.get_mut(id).ok_or("Unknown resource")?;
        if !matches!(entry.state, State::Failed(_)) {
            return Err("Only failed resources can retry".into());
        }
        entry.state = State::Queued;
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
            resident_encoded: 0,
            resident_decoded: 0,
            reserved_encoded: 0,
            reserved_decoded: 0,
            in_flight: 0,
            owners: self.owners.len(),
            entries: Vec::new(),
            started: self.serial,
            evicted: self.eviction_count,
            discarded: self.discarded,
        };
        for (id, e) in &self.entries {
            let (phase, error) = match &e.state {
                State::Queued => ("queued", None),
                State::Loading { cancelled, .. } => {
                    status.in_flight += 1;
                    status.reserved_encoded += e.request.encoded;
                    status.reserved_decoded += e.request.decoded;
                    (if *cancelled { "cancelling" } else { "loading" }, None)
                }
                State::Ready { encoded, decoded } => {
                    status.resident_encoded += encoded;
                    status.resident_decoded += decoded;
                    ("ready", None)
                }
                State::Failed(error) => ("failed", Some(error.clone())),
            };
            status.entries.push(EntryStatus {
                id: id.clone(),
                phase,
                owners: self.owner_count(id),
                error,
            });
        }
        status
    }
}
