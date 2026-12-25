//! Thread-safe in-memory session hub state: monotonic delta event log with
//! `Condvar` long-poll wakeup, actor presence, soft entity claims, asset jobs,
//! and bounded per-scene commit history for rebase support.

use super::protocol::{
    ActorIdentity, AssetJobStatus, ClaimRequest, ClaimWarning, CollabAssetJob, CollabEvent,
    DEFAULT_CLAIM_TTL_SECS, DEFAULT_PRESENCE_TTL_MS, EntityClaim, MAX_ASSET_JOBS,
    MAX_CLAIM_TTL_SECS, MAX_CLAIMS, MAX_COMMIT_HISTORY_PER_SCENE, MAX_DESCRIPTION_CHARS,
    MAX_ENTITY_IDS_PER_CLAIM, MAX_EVENT_LOG, MAX_INTENT_CHARS, MAX_LABEL_CHARS, MAX_WAIT_MS,
    PresenceEntry, PresenceUpdateRequest, ReleaseClaimRequest, UpsertAssetJobRequest, now_ms,
    validate_asset_sha256, validate_identifier, validate_scene_relative_path, validate_text_field,
};
use crate::CliError;
use engine_cli_sim::store::AuthoringOperation;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitHistoryEntry {
    pub seq: u64,
    pub actor_id: String,
    pub before_revision: String,
    pub after_revision: String,
    pub operations: Vec<AuthoringOperation>,
}

pub struct SceneCommitRecord {
    pub path: String,
    pub actor: ActorIdentity,
    pub before_revision: String,
    pub after_revision: String,
    pub scene_revision: String,
    pub rebased: bool,
    pub summary: Option<String>,
    pub operations: Vec<AuthoringOperation>,
    pub referenced_assets: Vec<String>,
}

struct HubInner {
    seq: u64,
    events: VecDeque<(u64, CollabEvent)>,
    presence: BTreeMap<String, PresenceEntry>,
    claims: BTreeMap<String, EntityClaim>,
    asset_jobs: BTreeMap<String, CollabAssetJob>,
    commit_history: BTreeMap<String, VecDeque<CommitHistoryEntry>>,
    presence_ttl_ms: u64,
    shutdown: bool,
}

impl HubInner {
    fn new(presence_ttl_ms: u64) -> Self {
        Self {
            seq: 0,
            events: VecDeque::with_capacity(MAX_EVENT_LOG.min(64)),
            presence: BTreeMap::new(),
            claims: BTreeMap::new(),
            asset_jobs: BTreeMap::new(),
            commit_history: BTreeMap::new(),
            presence_ttl_ms,
            shutdown: false,
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    fn push_event(&mut self, event: CollabEvent) {
        let seq = event.seq();
        if self.events.len() >= MAX_EVENT_LOG {
            self.events.pop_front();
        }
        self.events.push_back((seq, event));
    }

    fn prune_expired(&mut self, current_ms: u64) -> bool {
        let mut changed = false;

        let expired_claims: Vec<EntityClaim> = self
            .claims
            .values()
            .filter(|claim| claim.expires_at_ms <= current_ms)
            .cloned()
            .collect();
        for claim in expired_claims {
            self.claims.remove(&claim.claim_id);
            let seq = self.next_seq();
            self.push_event(CollabEvent::ClaimReleased {
                seq,
                claim_id: claim.claim_id,
                actor_id: claim.actor.actor_id,
                scene_path: claim.scene_path,
            });
            changed = true;
        }

        let ttl_ms = self.presence_ttl_ms;
        let expired_actors: Vec<String> = self
            .presence
            .iter()
            .filter(|(_, entry)| current_ms.saturating_sub(entry.last_seen_ms) >= ttl_ms)
            .map(|(actor_id, _)| actor_id.clone())
            .collect();
        for actor_id in expired_actors {
            self.presence.remove(&actor_id);
            let seq = self.next_seq();
            self.push_event(CollabEvent::ActorLeft { seq, actor_id });
            changed = true;
        }

        changed
    }

    fn collect_events_since(&self, since: u64) -> (u64, Vec<CollabEvent>, bool) {
        // A cursor ahead of the head belongs to an earlier hub run (seq restarts at 0),
        // so its holder has to resync just like one that fell behind the log.
        let truncated = since > self.seq
            || self
                .events
                .front()
                .is_some_and(|(oldest_seq, _)| since < oldest_seq.saturating_sub(1));
        let events = self
            .events
            .iter()
            .filter(|(event_seq, _)| *event_seq > since)
            .map(|(_, event)| event.clone())
            .collect();
        (self.seq, events, truncated)
    }

    fn claim_warnings_for(
        &self,
        scene_path: &str,
        actor_id: &str,
        entity_ids: &[String],
    ) -> Vec<ClaimWarning> {
        let target_set: BTreeSet<&str> = entity_ids.iter().map(String::as_str).collect();
        let mut warnings = Vec::new();
        for claim in self.claims.values() {
            if claim.scene_path != scene_path || claim.actor.actor_id == actor_id {
                continue;
            }
            let overlapping: Vec<String> = if target_set.is_empty() {
                // Scene-wide mutation (e.g. scene.replace): warn about every foreign claim.
                claim.entity_ids.clone()
            } else {
                claim
                    .entity_ids
                    .iter()
                    .filter(|id| target_set.contains(id.as_str()))
                    .cloned()
                    .collect()
            };
            if !overlapping.is_empty() || (target_set.is_empty() && claim.area_label.is_some()) {
                warnings.push(ClaimWarning {
                    claim_id: claim.claim_id.clone(),
                    holder_actor_id: claim.actor.actor_id.clone(),
                    holder_display_name: claim.actor.display_name.clone(),
                    overlapping_entity_ids: overlapping,
                    area_label: claim.area_label.clone(),
                    intent: claim.intent.clone(),
                    expires_at_ms: claim.expires_at_ms,
                });
            }
        }
        warnings
    }
}

#[derive(Clone)]
pub struct CollabHubState {
    shared: Arc<(Mutex<HubInner>, Condvar)>,
}

impl Default for CollabHubState {
    fn default() -> Self {
        Self::new()
    }
}

impl CollabHubState {
    pub fn new() -> Self {
        Self::with_presence_ttl_ms(DEFAULT_PRESENCE_TTL_MS)
    }

    pub fn with_presence_ttl_ms(presence_ttl_ms: u64) -> Self {
        Self {
            shared: Arc::new((
                Mutex::new(HubInner::new(presence_ttl_ms.max(1))),
                Condvar::new(),
            )),
        }
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, HubInner> {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn current_seq(&self) -> u64 {
        self.lock_inner().seq
    }

    /// Wake all parked long-poll waiters immediately for clean server shutdown.
    pub fn signal_shutdown(&self) {
        let mut inner = self.lock_inner();
        inner.shutdown = true;
        self.shared.1.notify_all();
    }

    pub fn prune_expired(&self, current_ms: u64) {
        let mut inner = self.lock_inner();
        if inner.prune_expired(current_ms) {
            self.shared.1.notify_all();
        }
    }

    pub fn upsert_presence(
        &self,
        request: PresenceUpdateRequest,
        current_ms: u64,
    ) -> Result<(u64, Option<PresenceEntry>), CliError> {
        request.actor.validate()?;
        let active_scene = request
            .active_scene
            .as_deref()
            .map(validate_scene_relative_path)
            .transpose()?;
        if let Some(intent) = &request.intent {
            validate_text_field("intent", intent, MAX_INTENT_CHARS)?;
        }

        let mut inner = self.lock_inner();
        inner.prune_expired(current_ms);

        if request.leaving {
            let existed = inner.presence.remove(&request.actor.actor_id).is_some();
            let seq = if existed {
                let seq = inner.next_seq();
                inner.push_event(CollabEvent::ActorLeft {
                    seq,
                    actor_id: request.actor.actor_id,
                });
                seq
            } else {
                inner.seq
            };
            self.shared.1.notify_all();
            return Ok((seq, None));
        }

        let is_new = !inner.presence.contains_key(&request.actor.actor_id);
        if is_new {
            let join_seq = inner.next_seq();
            inner.push_event(CollabEvent::ActorJoined {
                seq: join_seq,
                actor: request.actor.clone(),
            });
        }
        let entry = PresenceEntry {
            actor: request.actor,
            active_scene,
            intent: request.intent,
            last_seen_ms: current_ms,
        };
        inner
            .presence
            .insert(entry.actor.actor_id.clone(), entry.clone());
        let seq = inner.next_seq();
        inner.push_event(CollabEvent::PresenceUpdated {
            seq,
            presence: entry.clone(),
        });
        self.shared.1.notify_all();
        Ok((seq, Some(entry)))
    }

    pub fn upsert_claim(
        &self,
        request: ClaimRequest,
        current_ms: u64,
    ) -> Result<(u64, EntityClaim, Vec<ClaimWarning>), CliError> {
        request.actor.validate()?;
        let scene_path = validate_scene_relative_path(&request.scene_path)?;
        validate_text_field("intent", &request.intent, MAX_INTENT_CHARS)?;
        if let Some(area_label) = &request.area_label {
            validate_text_field("area_label", area_label, MAX_LABEL_CHARS)?;
        }
        if request.entity_ids.len() > MAX_ENTITY_IDS_PER_CLAIM {
            return Err(CliError::new(
                "claim_limit",
                "Claim exceeds maximum entity count",
                json!({ "maximum": MAX_ENTITY_IDS_PER_CLAIM }),
            ));
        }
        if request.entity_ids.is_empty() && request.area_label.is_none() {
            return Err(CliError::new(
                "invalid_claim",
                "Claim requires at least one entity_id or an area_label",
                json!({}),
            ));
        }
        let mut unique_entities = BTreeSet::new();
        for entity_id in &request.entity_ids {
            validate_identifier("entity_id", entity_id, 64)?;
            unique_entities.insert(entity_id.clone());
        }
        let entity_ids: Vec<String> = unique_entities.into_iter().collect();

        let ttl_secs = request.ttl_secs.unwrap_or(DEFAULT_CLAIM_TTL_SECS);
        if ttl_secs == 0 || ttl_secs > MAX_CLAIM_TTL_SECS {
            return Err(CliError::new(
                "invalid_claim_ttl",
                "Claim TTL must be between 1 and 600 seconds",
                json!({ "ttl_secs": ttl_secs, "maximum": MAX_CLAIM_TTL_SECS }),
            ));
        }

        let claim_id = match request.claim_id {
            Some(id) => {
                validate_identifier("claim_id", &id, 64)?;
                id
            }
            None => Uuid::new_v4().to_string(),
        };

        let mut inner = self.lock_inner();
        inner.prune_expired(current_ms);

        if let Some(existing) = inner.claims.get(&claim_id) {
            if existing.actor.actor_id != request.actor.actor_id {
                return Err(CliError::new(
                    "claim_forbidden",
                    "Cannot modify a claim owned by another actor",
                    json!({ "claim_id": claim_id }),
                ));
            }
        } else if inner.claims.len() >= MAX_CLAIMS {
            return Err(CliError::new(
                "claim_limit",
                "Maximum number of active claims reached",
                json!({ "maximum": MAX_CLAIMS }),
            ));
        }

        let warnings = inner.claim_warnings_for(&scene_path, &request.actor.actor_id, &entity_ids);
        let claim = EntityClaim {
            claim_id: claim_id.clone(),
            actor: request.actor,
            scene_path,
            entity_ids,
            area_label: request.area_label,
            intent: request.intent,
            expires_at_ms: current_ms.saturating_add(ttl_secs.saturating_mul(1000)),
        };
        inner.claims.insert(claim_id, claim.clone());
        let seq = inner.next_seq();
        inner.push_event(CollabEvent::ClaimUpdated {
            seq,
            claim: claim.clone(),
        });
        self.shared.1.notify_all();
        Ok((seq, claim, warnings))
    }

    pub fn release_claim(
        &self,
        request: ReleaseClaimRequest,
        current_ms: u64,
    ) -> Result<(u64, Vec<String>), CliError> {
        validate_identifier("actor_id", &request.actor_id, 64)?;
        let filter_scene = request
            .scene_path
            .as_deref()
            .map(validate_scene_relative_path)
            .transpose()?;

        let mut inner = self.lock_inner();
        inner.prune_expired(current_ms);

        let mut released = Vec::new();
        if let Some(claim_id) = request.claim_id {
            validate_identifier("claim_id", &claim_id, 64)?;
            let existing = inner.claims.get(&claim_id).ok_or_else(|| {
                CliError::new(
                    "not_found",
                    "Claim does not exist or has already expired",
                    json!({ "claim_id": claim_id }),
                )
            })?;
            if existing.actor.actor_id != request.actor_id {
                return Err(CliError::new(
                    "claim_forbidden",
                    "Cannot release a claim owned by another actor",
                    json!({ "claim_id": claim_id }),
                ));
            }
            let claim = inner.claims.remove(&claim_id).expect("checked claim");
            let seq = inner.next_seq();
            inner.push_event(CollabEvent::ClaimReleased {
                seq,
                claim_id: claim.claim_id.clone(),
                actor_id: claim.actor.actor_id,
                scene_path: claim.scene_path,
            });
            released.push(claim.claim_id);
        } else {
            let to_remove: Vec<EntityClaim> = inner
                .claims
                .values()
                .filter(|claim| {
                    claim.actor.actor_id == request.actor_id
                        && filter_scene
                            .as_deref()
                            .is_none_or(|scene| claim.scene_path == scene)
                })
                .cloned()
                .collect();
            for claim in to_remove {
                inner.claims.remove(&claim.claim_id);
                let seq = inner.next_seq();
                inner.push_event(CollabEvent::ClaimReleased {
                    seq,
                    claim_id: claim.claim_id.clone(),
                    actor_id: claim.actor.actor_id,
                    scene_path: claim.scene_path,
                });
                released.push(claim.claim_id);
            }
        }
        let seq = inner.seq;
        if !released.is_empty() {
            self.shared.1.notify_all();
        }
        Ok((seq, released))
    }

    /// Return advisory warnings when another actor holds an active claim on
    /// overlapping entities in `scene_path`. Passing an empty `entity_ids` slice
    /// checks against all foreign claims in `scene_path` (e.g. for `scene.replace`).
    pub fn check_claim_warnings(
        &self,
        scene_path: &str,
        actor_id: &str,
        entity_ids: &[String],
    ) -> Vec<ClaimWarning> {
        let mut inner = self.lock_inner();
        if inner.prune_expired(now_ms()) {
            self.shared.1.notify_all();
        }
        inner.claim_warnings_for(scene_path, actor_id, entity_ids)
    }

    pub fn commit_history_for_scene(&self, scene_path: &str) -> Vec<CommitHistoryEntry> {
        let inner = self.lock_inner();
        inner
            .commit_history
            .get(scene_path)
            .map(|entries| entries.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn record_scene_commit(&self, record: SceneCommitRecord) -> u64 {
        let mut inner = self.lock_inner();
        let seq = inner.next_seq();
        let history = inner.commit_history.entry(record.path.clone()).or_default();
        if history.len() >= MAX_COMMIT_HISTORY_PER_SCENE {
            history.pop_front();
        }
        history.push_back(CommitHistoryEntry {
            seq,
            actor_id: record.actor.actor_id.clone(),
            before_revision: record.before_revision.clone(),
            after_revision: record.after_revision.clone(),
            operations: record.operations.clone(),
        });
        inner.push_event(CollabEvent::SceneCommitted {
            seq,
            path: record.path,
            actor: record.actor,
            before_revision: record.before_revision,
            after_revision: record.after_revision,
            scene_revision: record.scene_revision,
            rebased: record.rebased,
            summary: record.summary,
            operations: record.operations,
            referenced_assets: record.referenced_assets,
        });
        self.shared.1.notify_all();
        seq
    }

    pub fn record_asset_upload(&self, sha256: String, bytes: u64, actor: ActorIdentity) -> u64 {
        let mut inner = self.lock_inner();
        let seq = inner.next_seq();
        inner.push_event(CollabEvent::AssetUploaded {
            seq,
            sha256,
            bytes,
            actor,
        });
        self.shared.1.notify_all();
        seq
    }

    pub fn upsert_asset_job(
        &self,
        request: UpsertAssetJobRequest,
        current_ms: u64,
    ) -> Result<(u64, CollabAssetJob), CliError> {
        validate_identifier("actor_id", &request.actor_id, 64)?;
        let scene_path = validate_scene_relative_path(&request.scene_path)?;
        validate_identifier("entity_id", &request.entity_id, 64)?;
        validate_text_field("component", &request.component, MAX_LABEL_CHARS)?;
        validate_text_field("pointer", &request.pointer, MAX_LABEL_CHARS)?;
        validate_text_field("asset_kind", &request.asset_kind, 64)?;
        validate_text_field("label", &request.label, MAX_LABEL_CHARS)?;
        validate_text_field(
            "placeholder_description",
            &request.placeholder_description,
            MAX_DESCRIPTION_CHARS,
        )?;
        if let Some(sha) = &request.asset_sha256 {
            validate_asset_sha256(sha)?;
        }
        if let Some(err) = &request.error {
            validate_text_field("error", err, MAX_DESCRIPTION_CHARS)?;
        }
        let job_id = match request.job_id {
            Some(id) => {
                validate_identifier("job_id", &id, 64)?;
                id
            }
            None => Uuid::new_v4().to_string(),
        };

        let mut inner = self.lock_inner();
        let created_ms = if let Some(existing) = inner.asset_jobs.get(&job_id) {
            existing.created_ms
        } else {
            if inner.asset_jobs.len() >= MAX_ASSET_JOBS {
                let oldest_finished = inner
                    .asset_jobs
                    .values()
                    .filter(|job| {
                        matches!(job.status, AssetJobStatus::Applied | AssetJobStatus::Failed)
                    })
                    .min_by_key(|job| job.updated_ms)
                    .map(|job| job.job_id.clone());
                if let Some(evict_id) = oldest_finished {
                    inner.asset_jobs.remove(&evict_id);
                } else {
                    return Err(CliError::new(
                        "asset_job_limit",
                        "Maximum number of active asset jobs reached",
                        json!({ "maximum": MAX_ASSET_JOBS }),
                    ));
                }
            }
            current_ms
        };

        let job = CollabAssetJob {
            job_id: job_id.clone(),
            actor_id: request.actor_id,
            scene_path,
            entity_id: request.entity_id,
            component: request.component,
            pointer: request.pointer,
            asset_kind: request.asset_kind,
            label: request.label,
            placeholder_description: request.placeholder_description,
            status: request.status,
            asset_sha256: request.asset_sha256,
            error: request.error,
            created_ms,
            updated_ms: current_ms,
        };
        inner.asset_jobs.insert(job_id, job.clone());
        let seq = inner.next_seq();
        inner.push_event(CollabEvent::AssetJobUpdated {
            seq,
            job: job.clone(),
        });
        self.shared.1.notify_all();
        Ok((seq, job))
    }

    pub fn list_asset_jobs(&self) -> (u64, Vec<CollabAssetJob>) {
        let inner = self.lock_inner();
        (inner.seq, inner.asset_jobs.values().cloned().collect())
    }

    pub fn snapshot_status_parts(
        &self,
        current_ms: u64,
    ) -> (
        u64,
        Vec<PresenceEntry>,
        Vec<EntityClaim>,
        Vec<CollabAssetJob>,
    ) {
        let mut inner = self.lock_inner();
        if inner.prune_expired(current_ms) {
            self.shared.1.notify_all();
        }
        (
            inner.seq,
            inner.presence.values().cloned().collect(),
            inner.claims.values().cloned().collect(),
            inner.asset_jobs.values().cloned().collect(),
        )
    }

    /// Block until at least one event with `seq > since` arrives, `wait_ms` elapses,
    /// or the hub shuts down. Returns `(head_seq, events, truncated)`. A `since` ahead of
    /// the head returns at once as truncated.
    pub fn wait_for_events(&self, since: u64, wait_ms: u64) -> (u64, Vec<CollabEvent>, bool) {
        let clamped_ms = wait_ms.min(MAX_WAIT_MS);
        let mut guard = self.lock_inner();
        if guard.prune_expired(now_ms()) {
            self.shared.1.notify_all();
        }
        if guard.seq != since || clamped_ms == 0 || guard.shutdown {
            return guard.collect_events_since(since);
        }
        let deadline = Instant::now() + Duration::from_millis(clamped_ms);
        while guard.seq == since && !guard.shutdown {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next_guard, wait_result) = self
                .shared
                .1
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next_guard;
            if wait_result.timed_out() {
                break;
            }
        }
        guard.collect_events_since(since)
    }
}
