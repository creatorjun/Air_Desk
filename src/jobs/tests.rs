use super::*;
use DeliveryError::*;
use ReceiveError::{Nack, Retry};

const AT: u64 = 10 * DAY;

fn book(side: Side) -> Book {
    Book::restore(side, Records::new(), AT).unwrap()
}

fn request(book: &mut Book, kind: Kind) -> Job {
    let cmd = Command::Request {
        kind,
        instruction: "test task".into(),
    };
    let View::Entry(entry) = book.local(cmd, AT).unwrap() else {
        panic!("expected new request")
    };
    assert!(entry.dirty && entry.delivery_error.is_none());
    entry.job.clone()
}

fn finish(id: Uuid, success: bool, result: &str) -> Command {
    Command::Finish {
        id,
        success,
        result: result.into(),
    }
}

#[test]
fn final_decision_wins_concurrent_cancellation_but_acceptance_does_not() {
    for status in [Accepted, Succeeded, Failed, Rejected] {
        let (mut origin, mut target) = (book(Side::A), book(Side::B));
        let job = request(&mut origin, Kind::Task);
        let id = job.id;
        assert_eq!(target.receive(job, AT), Ok(true));
        origin.local(Command::Cancel { id }, AT).unwrap();
        target
            .local(
                Command::Decide {
                    id,
                    accept: status != Rejected,
                },
                AT,
            )
            .unwrap();
        if matches!(status, Succeeded | Failed) {
            target
                .local(finish(id, status == Succeeded, "report"), AT)
                .unwrap();
        }
        let cancel = origin.records()[&id].job.clone();
        let reply = target.records()[&id].job.clone();
        assert_eq!(target.receive(cancel, AT), Ok(status == Accepted));
        assert_eq!(origin.receive(reply, AT), Ok(status != Accepted));
        assert_eq!(target.records()[&id].job, origin.records()[&id].job);
        let expected = if status == Accepted {
            Cancelled
        } else {
            status
        };
        assert_eq!(origin.records()[&id].job.status, expected);
        assert_eq!(target.records()[&id].dirty, status != Accepted);
    }
}

#[test]
fn expiry_and_retention_use_creation_time_even_for_late_results() {
    let mut origin = book(Side::A);
    let mut reply = request(&mut origin, Kind::Note);
    let id = reply.id;
    let deadline = AT + DAY;
    let purge = AT + DAY * 2;
    assert!(!origin.needs_expiry(deadline - 1));
    assert!(origin.needs_expiry(deadline));
    origin.expire(deadline);
    assert_eq!(origin.records()[&id].job.status, Expired);
    assert!(origin.pending().is_empty());
    assert!(!origin.needs_expiry(purge - 1));
    reply.status = Accepted;
    assert_eq!(origin.receive(reply.clone(), deadline), Ok(false));
    assert_eq!(origin.records()[&id].job.status, Expired);
    reply.status = Succeeded;
    reply.result = Some("arrived late".into());
    assert_eq!(origin.receive(reply.clone(), purge - 1), Ok(true));
    assert_eq!(origin.records()[&id].job, reply);
    assert!(origin.needs_expiry(purge));
    origin.expire(purge);
    assert_eq!(origin.receive(reply, purge), Ok(false));
    assert!(origin.records().is_empty());
}

#[test]
fn stale_receipts_cannot_clear_a_newer_update_or_replace_a_nack() {
    let mut origin = book(Side::A);
    let id = request(&mut origin, Kind::Task).id;
    origin.local(Command::Cancel { id }, AT).unwrap();
    assert!(!origin.ack(id, Pending, Some(InvalidJob)));
    assert!(!origin.ack(id, Pending, None));
    assert!(origin.records()[&id].dirty);
    let snapshot = origin.clone();
    assert!(origin.ack(id, Cancelled, Some(IdentityConflict)));
    assert!(!origin.ack(id, Cancelled, None));
    assert_eq!(origin.records()[&id].delivery_error, Some(IdentityConflict));
    assert!(origin.pending().is_empty());
    assert!(snapshot.records()[&id].dirty);
    assert!(snapshot.records()[&id].delivery_error.is_none());
}

#[test]
fn ui_requests_require_local_approval_and_replay_never_reopens_them() {
    let (mut origin, mut target) = (book(Side::A), book(Side::B));
    for kind in [Kind::Desktop, Kind::Browser] {
        let mut job = request(&mut origin, kind);
        let id = job.id;
        assert!(origin.local(Command::Approve { id }, AT).is_err());
        assert_eq!(target.receive(job.clone(), AT), Ok(true));
        assert_eq!(target.receive(job.clone(), AT), Ok(false));
        for cmd in [
            Command::Decide { id, accept: true },
            Command::Decide { id, accept: false },
            Command::Cancel { id },
            finish(id, true, "premature"),
        ] {
            assert!(target.local(cmd, AT).is_err());
        }
        target.local(Command::Approve { id }, AT).unwrap();
        target.local(finish(id, true, "done"), AT).unwrap();
        assert_eq!(target.receive(job.clone(), AT), Ok(false));
        assert!(!target.ack(id, Accepted, None));
        assert!(target.records()[&id].dirty);
        let done = target.records()[&id].job.clone();
        assert_eq!(origin.receive(done, AT), Ok(true));
        assert_eq!(origin.records()[&id].job.status, Succeeded);
        job.instruction = "different task".into();
        assert_eq!(target.receive(job, AT), Err(Nack(IdentityConflict)));
    }
}

#[test]
fn invalid_finish_cannot_leak_into_another_request_in_the_same_batch() {
    let (mut origin, mut target) = (book(Side::A), book(Side::B));
    let job = request(&mut origin, Kind::Note);
    let id = job.id;
    target.receive(job, AT).unwrap();
    target
        .local(Command::Decide { id, accept: true }, AT)
        .unwrap();
    assert!(target.ack(id, Accepted, None));
    let mut staged = target.clone();
    for invalid in ["  ", "a\0b", &"한".repeat(1366)] {
        assert!(staged.local(finish(id, true, invalid), AT).is_err());
    }
    let unrelated = request(&mut staged, Kind::Task);
    assert_eq!(staged.pending(), [unrelated]);
    let accepted = &staged.records()[&id];
    assert_eq!(accepted.job.status, Accepted);
    assert!(accepted.job.result.is_none());
    assert!(Arc::ptr_eq(accepted, &target.records()[&id]));
    staged
        .local(finish(id, false, &"x".repeat(4096)), AT)
        .unwrap();
    assert_eq!(staged.records()[&id].job.status, Failed);
    assert_eq!(target.records()[&id].job.status, Accepted);
}

#[test]
fn invalid_remote_updates_are_distinct_from_replays() {
    let (mut origin, mut target) = (book(Side::A), book(Side::B));
    let mut job = request(&mut origin, Kind::Task);
    let id = job.id;
    assert_eq!(target.receive(job.clone(), AT + DAY), Ok(false));
    job.status = Accepted;
    assert_eq!(
        target.receive(job.clone(), AT),
        Err(Nack(InvalidTransition))
    );
    assert_eq!(
        book(Side::A).receive(job.clone(), AT),
        Err(Nack(UnknownJob))
    );
    assert_eq!(origin.receive(job.clone(), AT), Ok(true));
    job.status = Rejected;
    assert_eq!(
        origin.receive(job.clone(), AT),
        Err(Nack(InvalidTransition))
    );
    job.status = Succeeded;
    assert_eq!(origin.receive(job.clone(), AT), Err(Nack(InvalidJob)));
    job.status = Cancelled;
    assert_eq!(target.receive(job.clone(), AT), Ok(true));
    job.status = Pending;
    assert_eq!(target.receive(job, AT), Ok(false));
    assert!(target.local(Command::Approve { id }, AT).is_err());
    assert_eq!(target.records()[&id].job.status, Cancelled);
}

#[test]
fn timestamp_skew_has_a_five_minute_limit_and_never_overflows() {
    let mut target = book(Side::B);
    let mut job = request(&mut book(Side::A), Kind::Note);
    job.created = AT + 301;
    assert_eq!(target.receive(job.clone(), AT), Err(Nack(InvalidJob)));
    job.created = AT + 300;
    assert_eq!(target.receive(job, AT), Ok(true));
    assert!(!target.needs_expiry(AT));
    let mut extreme = request(&mut book(Side::A), Kind::Task);
    extreme.created = u64::MAX;
    assert_eq!(target.receive(extreme, u64::MAX - 1), Ok(true));
    target.expire(u64::MAX);
    assert_eq!(target.records().len(), 1);
}

#[test]
fn capacity_is_per_direction_and_releases_only_after_retention() {
    let (mut first, mut second) = (book(Side::A), book(Side::B));
    for _ in 0..MAX_PER_SIDE {
        request(&mut first, Kind::Note);
        let job = request(&mut second, Kind::Note);
        assert_eq!(first.receive(job, AT), Ok(true));
    }
    let full = first.records().clone();
    assert!(Book::restore(Side::A, full.clone(), AT).is_ok());
    let duplicate = second.pending().pop().unwrap();
    assert_eq!(first.receive(duplicate, AT), Ok(false));
    let mut other = book(Side::B);
    let extra = request(&mut other, Kind::Note);
    assert_eq!(first.receive(extra.clone(), AT), Err(Retry));
    // Total size remains valid while one direction exceeds its own limit.
    let mut overloaded = full;
    overloaded.remove(&first.pending().pop().unwrap().id);
    overloaded.extend(other.records().clone());
    assert_eq!(overloaded.len(), MAX_PER_SIDE * 2);
    assert!(Book::restore(Side::A, overloaded, AT).is_err());
    first.expire(AT + DAY);
    let cmd = Command::Request {
        kind: Kind::Task,
        instruction: "queue full".into(),
    };
    assert!(first.local(cmd, AT + DAY).is_err());
    first.expire(AT + 2 * DAY);
    assert!(first.records().is_empty());
    let mut fresh = extra;
    fresh.created = AT + 2 * DAY;
    assert_eq!(first.receive(fresh, AT + 2 * DAY), Ok(true));
}
