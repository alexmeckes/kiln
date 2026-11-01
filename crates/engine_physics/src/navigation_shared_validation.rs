//! Capture provenance, transient certificates and saved route verification.
use super::*;

pub(in crate::navigation) fn validate_planning(p: &Planning) -> Result<(), String> {
    if p.fields.len() > MAX_NAVIGATION_SHARED_FIELDS
        || p.members.len() > MAX_NAVIGATION_AGENTS
        || p.routes.len() > MAX_NAVIGATION_AGENTS
        || p.work.admissions > MAX_NAVIGATION_ADMISSIONS_PER_TICK
        || p.work.completions > MAX_COMPLETIONS
        || p.work.extractions > MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK
        || p.cursor.as_ref().is_some_and(|id| !canonical_id(id))
        || p.completion_cursor.as_ref().is_some_and(|s| {
            s.len() != 64
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        || [p.submissions, p.completed, p.operations, p.extractions]
            .iter()
            .any(|n| *n > engine_core::MAX_TICK)
    {
        return Err("Shared Navigation3D capacity/counter bounds invalid".into());
    }
    for (key, f) in &p.fields {
        validate_agent(&f.source.settings)?;
        if *key != f.source.key()?
            || f.handle.is_some() == f.output.is_some()
            || f.input.request() != &f.source.request
            || f.input.source_hash() != f.source.hash
        {
            return Err("Shared Navigation3D field identity invalid".into());
        }
        if f.certificate.get().is_none()
            && f.input_identity
                .lock()
                .map_err(|_| "Shared input cache poisoned")?
                .is_none()
        {
            NavigationDestinationFieldJob::validate_input(&f.input)?;
        }
    }
    for (id, m) in &p.members {
        if !canonical_id(id)
            || m.owner.entity_id != *id
            || !p.fields.contains_key(&m.field)
            || p.routes.contains_key(id)
            || m.revision > engine_core::MAX_TICK
        {
            return Err("Shared Navigation3D subscriber identity invalid".into());
        }
        validate_agent(&m.settings)?;
    }
    for (id, r) in &p.routes {
        validate_agent(&r.source.settings)?;
        if !canonical_id(id) || r.owner.entity_id != *id {
            return Err("Shared Navigation3D route owner invalid".into());
        }
    }
    Ok(())
}

pub(in crate::navigation) fn prepared_source(
    world: &EngineWorld,
    s: &Source,
) -> Result<Arc<PreparedNavigation>, String> {
    if world.entity_lifetime(&s.mesh_owner.entity_id).as_ref() != Some(&s.mesh_owner)
        || s.settings.mesh != s.mesh_owner.entity_id
    {
        return Err("Shared field mesh incarnation differs".into());
    }
    let mesh = world
        .get::<NavigationMesh>(&s.settings.mesh)
        .ok_or("Shared field mesh missing")?;
    let cached = world
        .resource::<NavigationCache>()
        .and_then(|c| c.meshes.get(&s.settings.mesh))
        .filter(|(m, _)| m == mesh);
    let base = if let Some((_, p)) = cached {
        p.clone()
    } else {
        Arc::new(PreparedNavigation::from_mesh(mesh).map_err(|e| e.to_string())?)
    };
    if base.bake().source_hash != s.base_hash {
        return Err("Shared field base geometry differs".into());
    }
    let (prepared, regions, links) = obstacles::effective(
        &base,
        s.request.profile,
        &s.obstacles,
        &s.settings.excluded_regions,
        &s.settings.excluded_links,
    )?;
    if prepared.bake().source_hash != s.hash
        || regions != s.request.excluded_regions
        || links != s.request.excluded_links
        || normalized(&s.request) != s.request
    {
        return Err("Shared field captured geometry/exclusions differ".into());
    }
    Ok(prepared)
}

pub(in crate::navigation) fn certify(
    world: &EngineWorld,
    f: &Field,
) -> Result<Arc<ValidatedNavigationDestinationField>, String> {
    if let Some(proof) = f.certificate.get() {
        return Ok(proof.clone());
    }
    let proof = Arc::new(
        prepared_source(world, &f.source)?.certify_destination_field(
            &f.input,
            f.output.as_ref().ok_or("Shared field not complete")?,
        )?,
    );
    let _ = f.certificate.set(proof.clone());
    Ok(proof)
}

pub(in crate::navigation) fn certify_input(world: &EngineWorld, f: &Field) -> Result<(), String> {
    let Some(h) = &f.handle else {
        certify(world, f)?;
        return Ok(());
    };
    let identity = world
        .job_input_identity(h)?
        .ok_or("Shared field job input missing")?;
    let mut cached = f
        .input_identity
        .lock()
        .map_err(|_| "Shared input cache poisoned")?;
    if cached.as_ref() != Some(&identity) {
        let o = world
            .job_observation(h)?
            .ok_or("Shared field job missing")?;
        if o.owner != f.source.mesh_owner
            || h.input_revision() != 0
            || o.input_revision != 0
            || world.job_input(h)?.as_ref() != Some(&f.input)
            || !f
                .input
                .matches_prepared(prepared_source(world, &f.source)?.as_ref())?
        {
            return Err("Shared field producer binding differs".into());
        }
        *cached = Some(identity);
    }
    Ok(())
}

/// Cold route provenance can outlive an evicted field. Reconstruct that field
/// read-only once per compatible source, outside fixed-tick work budgets.
pub(in crate::navigation) fn route_matches(
    world: &EngineWorld,
    id: &str,
    prepared: &PreparedNavigation,
    route: &NavigationRoute,
) -> Result<bool, String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(prepared.route(&route.request).map_err(|e| e.to_string())? == *route);
    };
    let r = p.routes.get(id).ok_or("Shared route provenance missing")?;
    if world.entity_lifetime(id).as_ref() != Some(&r.owner)
        || world
            .entity_lifetime(&r.source.mesh_owner.entity_id)
            .as_ref()
            != Some(&r.source.mesh_owner)
        || world
            .get::<NavigationAgent>(id)
            .is_none_or(|a| a.mesh != r.source.mesh_owner.entity_id)
        || r.source.hash != route.source_hash
        || r.source.request != normalized(&route.request)
    {
        return Ok(false);
    }
    if let Some(known) = r.route.get() {
        return Ok(known == route);
    }
    // A valid route alone does not certify its saved provenance. Validate the
    // original mesh, sampled exclusions and carve before caching this binding.
    prepared_source(world, &r.source)?;
    let proof = {
        let key = r.source.key()?;
        let mut memo = p
            .restored_fields
            .lock()
            .map_err(|_| "Shared restore cache poisoned")?;
        if let Some(field) = p.fields.get(&key).filter(|field| field.output.is_some()) {
            certify(world, field)?
        } else if let Some(proof) = memo.get(&key) {
            proof.clone()
        } else {
            let (input, mut progress) = prepared
                .capture_destination_field(&r.source.request)
                .map_err(|e| e.to_string())?;
            let output = loop {
                match NavigationDestinationFieldJob::step(&input, &progress)? {
                    JobStep::Continue(next) => progress = next,
                    JobStep::Complete { output, .. } => break output,
                }
            };
            let proof = Arc::new(prepared.certify_destination_field(&input, &output)?);
            // Only restore uses this map; cap it independently of historical requests.
            if memo.len() >= MAX_NAVIGATION_AGENTS {
                memo.clear();
            }
            memo.insert(key, proof.clone());
            proof
        }
    };
    let canonical = proof.route(prepared, &route.request)?;
    let matches = canonical == *route;
    if matches {
        let _ = r.route.set(canonical);
    }
    Ok(matches)
}

pub(in crate::navigation) fn validate(world: &EngineWorld) -> Result<(), String> {
    let Some(p) = world.resource::<Planning>() else {
        return Ok(());
    };
    for f in p.fields.values() {
        certify_input(world, f)?;
    }
    for (id, m) in &p.members {
        let state = world
            .get::<NavigationAgentState>(id)
            .ok_or("Shared subscriber state missing")?;
        let f = &p.fields[&m.field];
        if world.entity_lifetime(id).as_ref() != Some(&m.owner)
            || state.status != NavigationStatus::Pending
            || state.request.revision != m.revision
            || state.settings.as_ref() != Some(&m.settings)
            || state
                .sample
                .as_ref()
                .is_none_or(|s| s.start != m.request.start)
            || world.get::<CharacterController>(id) != Some(&m.controller)
            || normalized(&m.request) != f.source.request
            || m.settings.mesh != f.source.mesh_owner.entity_id
            || Some(m.request.goal) != m.settings.destination
            || m.request.profile != profile(world, id, &m.settings)?
            || m.request.traversal != runtime::capabilities(&m.settings, &m.controller)
            || m.request.max_projection_distance != m.settings.projection_distance
            || m.request.max_visited != engine_features::MAX_NAVIGATION_VISITED
        {
            return Err("Shared Navigation3D subscriber binding differs".into());
        }
        let base = world
            .resource::<NavigationCache>()
            .and_then(|c| c.meshes.get(&m.settings.mesh))
            .map(|(_, p)| p.clone())
            .map(Ok)
            .unwrap_or_else(|| {
                PreparedNavigation::from_mesh(
                    world
                        .get::<NavigationMesh>(&m.settings.mesh)
                        .ok_or("Mesh missing")?,
                )
                .map(Arc::new)
                .map_err(|e| e.to_string())
            })?;
        let (prepared, regions, links) = obstacles::effective(
            &base,
            m.request.profile,
            &state.obstacles,
            &m.settings.excluded_regions,
            &m.settings.excluded_links,
        )?;
        if prepared.bake().source_hash != f.source.hash
            || regions != m.request.excluded_regions
            || links != m.request.excluded_links
        {
            return Err("Shared subscriber sampled geometry differs from field".into());
        }
    }
    // Validate every saved binding, including entries absent from the world's
    // agent query. Otherwise a forged orphan could survive cold restoration.
    for (id, binding) in &p.routes {
        if world.entity_lifetime(id).as_ref() != Some(&binding.owner)
            || world.get::<NavigationAgent>(id).is_none()
            || world
                .get::<NavigationAgentState>(id)
                .is_none_or(|state| state.route.is_none())
        {
            return Err("Shared route binding has no live follower route".into());
        }
    }
    for id in world.query::<NavigationAgentState>() {
        let s = world.get::<NavigationAgentState>(&id).unwrap();
        if s.status == NavigationStatus::Pending
            && matches!(s.reason.as_str(), "planning" | "completion_budget")
            && !p.members.contains_key(&id)
        {
            return Err("Shared pending subscriber missing".into());
        }
        if s.route.is_some() != p.routes.contains_key(&id) {
            return Err("Shared route binding missing or orphaned".into());
        }
        if let Some(route) = &s.route {
            let binding = &p.routes[&id];
            if let Some(known) = binding.route.get() {
                if known != route
                    || world.entity_lifetime(&id).as_ref() != Some(&binding.owner)
                    || world
                        .entity_lifetime(&binding.source.mesh_owner.entity_id)
                        .as_ref()
                        != Some(&binding.source.mesh_owner)
                {
                    return Err("Shared route certificate owner differs".into());
                }
            } else {
                let prepared = prepared_source(world, &binding.source)?;
                if !route_matches(world, &id, &prepared, route)? {
                    return Err("Shared route differs from destination field".into());
                }
            }
        }
    }
    p.restored_fields
        .lock()
        .map_err(|_| "Shared restore cache poisoned")?
        .clear();
    Ok(())
}
