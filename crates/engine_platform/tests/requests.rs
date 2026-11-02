//! Requests: outcome legality for every kind (I3) and the generic table mechanics.
mod support;
use engine_platform::state::RequestState;
use engine_platform::wire::*;
use support::*;

fn failed(reason: FailReason) -> Outcome {
    Outcome::Failed { reason }
}
fn completed_with(f: impl FnOnce(&mut Outcome)) -> Outcome {
    let mut outcome = Outcome::completed();
    f(&mut outcome);
    outcome
}
fn set(outcome: &mut Outcome, field: &str) {
    let Outcome::Completed {
        restored,
        consent,
        att,
        authorization,
        changed,
        shared,
        preparation_hash,
    } = outcome
    else {
        unreachable!()
    };
    match field {
        "restored" => *restored = Some(1),
        "consent" => *consent = Some(ConsentState::Obtained),
        "att" => *att = Some(AttStatus::Denied),
        "authorization" => *authorization = Some(NotifAuth::Authorized),
        "changed" => *changed = Some(true),
        "shared" => *shared = Some(false),
        "preparation_hash" => *preparation_hash = Some("abc".into()),
        _ => unreachable!(),
    }
}
fn with(field: &str) -> Outcome {
    completed_with(|outcome| set(outcome, field))
}

/// Every kind's own legal outcomes (one per reason or shape).
fn legal(kind: RequestKind) -> Vec<Outcome> {
    use RequestKind as K;
    let mut outcomes: Vec<Outcome> = failure_reasons(kind).iter().map(|r| failed(*r)).collect();
    outcomes.extend(match kind {
        K::AdsShow => vec![
            Outcome::Closed { rewarded: true },
            Outcome::Closed { rewarded: false },
        ],
        K::PurchasesBuy => vec![
            Outcome::Purchased {
                transaction_id: "tx-1".into(),
            },
            Outcome::Pending,
            Outcome::Cancelled,
            Outcome::AlreadyOwned,
        ],
        K::PurchasesRestore => vec![with("restored"), Outcome::Cancelled],
        K::PurchasesRefreshCatalog
        | K::ConsentPrivacyOptions
        | K::ReviewRequest
        | K::SystemOpenStorePage
        | K::CloudAdopt => {
            vec![Outcome::completed()]
        }
        K::ConsentGather => vec![with("consent")],
        K::TrackingAuthorize => vec![with("att")],
        K::NotificationsAuthorize => vec![with("authorization")],
        K::RemoteConfigFetch => vec![with("changed")],
        K::ShareImage => vec![Outcome::completed(), with("shared")],
        K::PersistenceFlush => vec![Outcome::Committed {
            tick: Some(9),
            remote_revision: None,
        }],
        K::CloudUpload => vec![
            Outcome::Committed {
                tick: None,
                remote_revision: Some("r1".into()),
            },
            Outcome::Conflict,
        ],
        K::CloudDownload => vec![with("preparation_hash"), Outcome::Conflict],
    });
    outcomes
}

/// Outcomes no kind may answer with, plus outcomes of other kinds.
fn illegal(kind: RequestKind) -> Vec<Outcome> {
    use RequestKind as K;
    let mut outcomes = vec![
        Outcome::Closed { rewarded: true },
        Outcome::Purchased {
            transaction_id: "tx-1".into(),
        },
        Outcome::Pending,
        Outcome::Cancelled,
        Outcome::AlreadyOwned,
        Outcome::Conflict,
        Outcome::completed(),
        with("restored"),
        with("consent"),
        with("att"),
        with("authorization"),
        with("changed"),
        with("shared"),
        with("preparation_hash"),
        Outcome::Committed {
            tick: Some(9),
            remote_revision: None,
        },
        Outcome::Committed {
            tick: None,
            remote_revision: Some("r1".into()),
        },
        failed(FailReason::Backlog),
        failed(FailReason::Io),
        failed(FailReason::FormUnavailable),
    ];
    outcomes.retain(|candidate| !legal(kind).contains(candidate));
    // `completed` with both fields of two kinds is never legal.
    let mut double = with("restored");
    set(&mut double, "changed");
    outcomes.push(double);
    // `unsupported`, `interrupted`, `rejected`, `abandoned` and `failed{timeout}` are legal
    // for every kind, so they cannot appear here; a malformed id is illegal.
    if kind == K::PurchasesBuy {
        outcomes.push(Outcome::Purchased {
            transaction_id: "has space".into(),
        });
    }
    outcomes
}

#[test]
fn outcome_legality_per_kind() {
    for kind in RequestKind::ALL {
        for outcome in legal(*kind) {
            assert!(
                outcome_legal(*kind, &outcome),
                "{kind:?} should allow {outcome:?}"
            );
        }
        for reason in UnsupportedReason::ALL {
            assert!(outcome_legal(*kind, &Outcome::unsupported(*reason)));
        }
        for reason in RejectReason::ALL {
            assert!(outcome_legal(*kind, &Outcome::Rejected { reason: *reason }));
        }
        for outcome in [
            Outcome::Interrupted,
            Outcome::Abandoned,
            failed(FailReason::Timeout),
        ] {
            assert!(
                outcome_legal(*kind, &outcome),
                "{kind:?} should allow {outcome:?}"
            );
        }
        for outcome in illegal(*kind) {
            assert!(
                !outcome_legal(*kind, &outcome),
                "{kind:?} must refuse {outcome:?}"
            );
        }
        // Every failure reason outside the kind's set is illegal.
        for reason in FailReason::ALL {
            let allowed = *reason == FailReason::Timeout || failure_reasons(*kind).contains(reason);
            assert_eq!(
                outcome_legal(*kind, &failed(*reason)),
                allowed,
                "{kind:?} {reason:?}"
            );
        }
    }
}

#[test]
fn illegal_result_is_a_receipt_and_leaves_the_request_pending() {
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    step(&mut engine, vec![], &["ask_ad"]);
    send(
        &mut engine,
        SESSION,
        &HostMessage::RequestResult {
            request: 1,
            outcome: Outcome::Cancelled,
        },
    );
    assert_eq!(
        last_receipt(&engine).unwrap().code,
        ReceiptCode::IllegalOutcome
    );
    assert!(record(&engine, 1).unwrap().pending());
    send(
        &mut engine,
        SESSION,
        &HostMessage::RequestResult {
            request: 99,
            outcome: Outcome::Abandoned,
        },
    );
    assert_eq!(last_receipt(&engine).unwrap().code, ReceiptCode::Orphan);
}

#[test]
fn concurrency_table_bound_take_and_abandon() {
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    step(&mut engine, vec![], &["ask_ad"]);
    step(&mut engine, vec![], &["ask_ad"]);
    assert_eq!(driver_log(&engine), vec!["request Concurrency".to_string()]);
    // A purchase and a restore share one group.
    step(&mut engine, vec![], &["ask_buy"]);
    step(&mut engine, vec![], &["ask_restore"]);
    assert_eq!(driver_log(&engine).last().unwrap(), "request Concurrency");

    // Abandon is local and terminal; the record stays until taken, and taking removes it.
    step(&mut engine, vec![], &["abandon"]);
    assert_eq!(outcome(&engine, 2), Some(&Outcome::Abandoned));
    step(&mut engine, vec![], &["take"]);
    assert!(record(&engine, 2).is_none());
    assert!(driver_log(&engine).last().unwrap().contains("abandoned"));

    // Finished records stay until taken, so 32 untaken results fill the table.
    let mut engine = self::engine(fixture_manifest());
    open_session(&mut engine);
    for n in 1..=32u64 {
        step(&mut engine, vec![], &["ask_ad"]);
        send(
            &mut engine,
            SESSION,
            &HostMessage::RequestResult {
                request: n,
                outcome: Outcome::Closed { rewarded: false },
            },
        );
    }
    assert_eq!(platform(&engine).requests.records.len(), 32);
    step(&mut engine, vec![], &["ask_ad"]);
    assert_eq!(driver_log(&engine).last().unwrap(), "request TableFull");
    step(&mut engine, vec![], &["take"]);
    assert_eq!(platform(&engine).requests.records.len(), 31);
    step(&mut engine, vec![], &["ask_ad"]);
    assert_eq!(platform(&engine).requests.serial, 33);
    assert!(
        platform(&engine)
            .requests
            .records
            .values()
            .all(|r| matches!(r.state, RequestState::Done { .. }) || r.id == 33)
    );
}

#[test]
fn expired_owner_drops_the_record_and_a_late_result_is_an_orphan() {
    use engine_platform::state::PlatformOwners;
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    step(&mut engine, vec![], &["ask_ad_owned"]);
    let owners = |engine: &engine_core::Engine| {
        engine
            .world()
            .resource::<PlatformOwners>()
            .unwrap()
            .owners
            .len()
    };
    assert!(record(&engine, 1).unwrap().owned);
    assert_eq!(owners(&engine), 1);
    step(&mut engine, vec![], &["despawn_owner"]);
    // The platform boundary of the next step sees the owner gone.
    step(&mut engine, vec![], &[]);
    assert!(
        record(&engine, 1).is_none(),
        "the owner expired, so the record was dropped"
    );
    assert_eq!(owners(&engine), 0);
    send(
        &mut engine,
        SESSION,
        &HostMessage::RequestResult {
            request: 1,
            outcome: Outcome::Closed { rewarded: true },
        },
    );
    assert_eq!(last_receipt(&engine).unwrap().code, ReceiptCode::Orphan);
}
