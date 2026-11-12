//! PS-10: simulation-side adversarial cases (`docs/audits/ps-10-exactly-once.md`).
mod support;
use engine_platform::state::RequestState;
use engine_platform::wire::*;
use support::*;

/// I3: a request reaches exactly one terminal outcome. A second `request.result` for a record
/// that is already done is an `orphan` receipt and leaves the first outcome in place.
#[test]
fn second_result_for_a_done_request_is_an_orphan() {
    let mut engine = engine(fixture_manifest());
    open_session(&mut engine);
    step(&mut engine, vec![], &["ask_ad"]);
    let first = Outcome::Failed {
        reason: FailReason::Timeout,
    };
    send(
        &mut engine,
        SESSION,
        &HostMessage::RequestResult {
            request: 1,
            outcome: first.clone(),
        },
    );
    send(
        &mut engine,
        SESSION,
        &HostMessage::RequestResult {
            request: 1,
            outcome: Outcome::Abandoned,
        },
    );
    assert_eq!(last_receipt(&engine).unwrap().code, ReceiptCode::Orphan);
    assert_eq!(
        record(&engine, 1).unwrap().state,
        RequestState::Done { outcome: first }
    );
}
