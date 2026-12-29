//! One budget for the memory that expensive CardDAV answers use, whoever asks for them.
//!
//! An answer is first built with a small byte limit in the small lane. Only when it does not fit, it is built again
//! with the large limit in the large lane, where few run at a time; there the answer is cut to the limit rather than
//! refused, and the caller reports the truncation in the protocol's own way. A member has a share of each lane, so a
//! small request of one member is answered while another member asks for as much as possible. A place in a lane is
//! held until the answer has been sent. A request that finds no place in time is refused with 503 and Retry-After.
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use axum::{
    body::{Body, Bytes},
    http::StatusCode,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::Fault;

/// The bytes that one answer may hold in each lane: once as rows as they are read, once as the text that is sent.
pub(crate) const SMALL: usize = 512 * 1024;
pub(crate) const LARGE: usize = 3 * 1024 * 1024;
// Each budgeted build holds a single connection: the request gives its connection back before it waits for a
// place, and opens one snapshot connection once it has the place. A request that only waits holds none, so a
// burst of them cannot starve the pool and stall other members. The global places are kept low so that the
// concurrent large answers stay well within the memory limit and non-budgeted requests still find a connection;
// two is the fewest that still lets a second member take a place in each lane while one member holds its share.
const SMALL_PLACES: usize = 2;
const LARGE_PLACES: usize = 2;
const SMALL_PLACES_EACH: usize = 1;
const LARGE_PLACES_EACH: usize = 1;
/// Requests of one member that wait for a place, and a smaller cap over the whole service: a waiting request holds
/// its parsed body (kept small by the property limits in dav::props) but no connection, so without this nothing
/// bounds how many wait at once.
const WAITING_EACH: usize = 4;
const WAITING_TOTAL: usize = 16;
const WAIT: Duration = Duration::from_millis(1500);
const SEND: Duration = Duration::from_secs(60);

pub(crate) const BUSY: Fault = Fault(
    StatusCode::SERVICE_UNAVAILABLE,
    "CONTACTS_BUSY",
    "Contacts is busy. Try again in a few seconds.",
);
/// An internal signal that an answer did not fit the given limit. It never reaches a client: the small lane escalates
/// to the large lane on it, and the large lane cuts the answer instead of returning it.
pub(crate) const TOO_LARGE: Fault =
    Fault(StatusCode::INSUFFICIENT_STORAGE, "ANSWER_TOO_LARGE", "This answer is too large.");
const UNAVAILABLE: Fault = crate::UNAVAILABLE;

pub(crate) type Building<'a, T> = std::pin::Pin<Box<dyn Future<Output = Result<T, Fault>> + Send + 'a>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    Small,
    Large,
}

struct Lanes {
    small: Arc<Semaphore>,
    large: Arc<Semaphore>,
}

impl Lanes {
    fn new(small: usize, large: usize) -> Self {
        Self { small: Arc::new(Semaphore::new(small)), large: Arc::new(Semaphore::new(large)) }
    }

    async fn place(&self, lane: Lane) -> Option<OwnedSemaphorePermit> {
        let lane = if lane == Lane::Small { &self.small } else { &self.large };
        lane.clone().acquire_owned().await.ok()
    }
}

struct Member {
    lanes: Lanes,
    waiting: Arc<Semaphore>,
}

/// A place in a lane.
pub(crate) struct Slot {
    _shared: OwnedSemaphorePermit,
    _own: OwnedSemaphorePermit,
    _member: Arc<Member>,
}

pub(crate) struct Capacity {
    lanes: Lanes,
    waiting: Semaphore,
    members: Mutex<HashMap<Uuid, Weak<Member>>>,
}

impl Capacity {
    pub(crate) fn new() -> Self {
        Self {
            lanes: Lanes::new(SMALL_PLACES, LARGE_PLACES),
            waiting: Semaphore::new(WAITING_TOTAL),
            members: Mutex::default(),
        }
    }

    fn member(&self, id: Uuid) -> Arc<Member> {
        let mut members = self.members.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(member) = members.get(&id).and_then(Weak::upgrade) {
            return member;
        }
        members.retain(|_, member| member.strong_count() > 0);
        let member = Arc::new(Member {
            lanes: Lanes::new(SMALL_PLACES_EACH, LARGE_PLACES_EACH),
            waiting: Arc::new(Semaphore::new(WAITING_EACH)),
        });
        members.insert(id, Arc::downgrade(&member));
        member
    }

    pub(crate) async fn enter(&self, id: Uuid, lane: Lane, wait: Duration) -> Result<Slot, Fault> {
        // Bound waiters over the whole service, then per member, before anything else: a waiting request holds no
        // connection, so the pool no longer limits how many wait at once.
        let _waiting_all = self.waiting.try_acquire().map_err(|_| BUSY)?;
        let member = self.member(id);
        let _waiting = member.waiting.clone().try_acquire_owned().map_err(|_| BUSY)?;
        // The member's own place comes first, so that somebody who waits for it takes none of the shared ones.
        let places = tokio::time::timeout(wait, async {
            let own = member.lanes.place(lane).await?;
            Some((own, self.lanes.place(lane).await?))
        });
        let (own, shared) = places.await.map_err(|_| BUSY)?.ok_or(UNAVAILABLE)?;
        Ok(Slot { _shared: shared, _own: own, _member: member })
    }

    /// Build an answer within the limit that build is given: the small one first, then the large one. The large lane
    /// cuts the answer to its limit, so build returns TOO_LARGE only from the small lane.
    pub(crate) async fn measured<'a, T>(
        &self, id: Uuid, build: impl Fn(usize) -> Building<'a, T>,
    ) -> Result<(T, Slot), Fault> {
        // Both lanes share one wait budget: a request that escalates from the small lane to the large one still
        // gives up with 503 before the Gateway ends the exchange, instead of waiting the full time in each lane.
        let deadline = tokio::time::Instant::now() + WAIT;
        let slot = self.enter(id, Lane::Small, WAIT).await?;
        match build(SMALL).await {
            Err(fault) if fault.1 == TOO_LARGE.1 => drop(slot),
            other => return other.map(|answer| (answer, slot)),
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let slot = self.enter(id, Lane::Large, left).await?;
        build(LARGE).await.map(|answer| (answer, slot))
    }
}

/// The bytes that the rows of one answer may still use. When it runs out, the small lane escalates with TOO_LARGE and
/// the large lane cuts the answer; the lane is chosen from the limit the room was opened with.
pub(crate) struct Room {
    left: usize,
    cut: bool,
}

impl Room {
    pub(crate) fn new(limit: usize) -> Self {
        Self { left: limit, cut: limit >= LARGE }
    }

    /// Reserve bytes before the memory is held. Err means the budget is spent and the answer must stop here.
    pub(crate) fn take(&mut self, bytes: usize) -> Result<(), ()> {
        match self.left.checked_sub(bytes) {
            Some(left) => {
                self.left = left;
                Ok(())
            }
            None => Err(()),
        }
    }

    /// Called once the answer had to stop short. In the small lane it escalates (TOO_LARGE) so the answer is built
    /// again in the large lane; in the large lane it keeps the cut answer.
    pub(crate) fn escalate(&self) -> Result<(), Fault> {
        if self.cut { Ok(()) } else { Err(TOO_LARGE) }
    }

    pub(crate) fn cuts(&self) -> bool {
        self.cut
    }
}

struct Unsent {
    data: Vec<u8>,
    sent: usize,
    _slot: Slot,
}

/// Send an answer and keep its place until it has been sent. A receiver that takes longer than a minute gets an
/// incomplete transfer, and the memory is free again.
pub(crate) fn send(data: Vec<u8>, slot: Slot) -> Body {
    let unsent = Arc::new(Mutex::new(Some(Unsent { data, sent: 0, _slot: slot })));
    let expired = Arc::downgrade(&unsent);
    tokio::spawn(async move {
        tokio::time::sleep(SEND).await;
        if let Some(unsent) = expired.upgrade() {
            unsent.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        }
    });
    Body::from_stream(futures_util::stream::unfold(Some(unsent), |state| async move {
        let unsent = state?;
        let (chunk, last) = {
            let mut held = unsent.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(rest) = held.as_mut() else {
                return Some((Err(io::Error::from(io::ErrorKind::TimedOut)), None));
            };
            let end = rest.data.len().min(rest.sent + 32 * 1024);
            let chunk = Bytes::copy_from_slice(&rest.data[rest.sent..end]);
            rest.sent = end;
            (chunk, end == rest.data.len())
        };
        Some((Ok(chunk), (!last).then_some(unsent)))
    }))
}


#[cfg(test)]
mod tests {
    use super::*;

    fn block<T>(run: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap().block_on(run)
    }

    #[test]
    fn one_member_cannot_take_every_place() {
        block(async {
            let capacity = Capacity::new();
            let (busy, other) = (Uuid::new_v4(), Uuid::new_v4());
            let mut held = Vec::new();
            for _ in 0..SMALL_PLACES_EACH {
                held.push(capacity.enter(busy, Lane::Small, WAIT).await.ok().unwrap());
            }
            held.push(capacity.enter(busy, Lane::Large, WAIT).await.ok().unwrap());
            for lane in [Lane::Small, Lane::Large] {
                assert_eq!(capacity.enter(busy, lane, WAIT).await.err().unwrap().1, BUSY.1);
                assert!(capacity.enter(other, lane, WAIT).await.is_ok());
            }
            held.clear();
            assert!(capacity.enter(busy, Lane::Large, WAIT).await.is_ok());
        });
    }

    #[test]
    fn an_answer_too_large_for_the_small_lane_is_built_again_in_the_large_lane() {
        block(async {
            let capacity = Capacity::new();
            // An answer of about 1 MiB: it does not fit the small lane (512 KiB) and fits the large lane (4 MiB).
            let build = |limit| -> Building<usize> {
                Box::pin(async move {
                    let mut room = Room::new(limit);
                    let mut held = 0;
                    while held < 1024 * 1024 {
                        if room.take(64 * 1024).is_err() {
                            room.escalate()?;
                            break;
                        }
                        held += 64 * 1024;
                    }
                    Ok(limit)
                })
            };
            let (limit, _slot) = capacity.measured(Uuid::new_v4(), build).await.ok().unwrap();
            assert_eq!(limit, LARGE);
        });
    }

    #[test]
    fn rows_are_bounded_before_they_are_held() {
        let mut small = Room::new(SMALL);
        assert!(small.take(SMALL + 1).is_err());
        assert_eq!(small.escalate().err().unwrap().1, TOO_LARGE.1);
        let mut large = Room::new(LARGE);
        assert!(large.take(LARGE + 1).is_err());
        assert!(large.cuts() && large.escalate().is_ok());
    }

    #[test]
    fn an_answer_that_nobody_reads_gives_its_place_back() {
        block(async {
            let capacity = Capacity::new();
            let member = Uuid::new_v4();
            let slot = capacity.enter(member, Lane::Large, WAIT).await.ok().unwrap();
            let unread = send(vec![0; 1024 * 1024], slot);
            assert!(capacity.enter(member, Lane::Large, WAIT).await.is_err());
            tokio::time::sleep(SEND).await;
            assert!(capacity.enter(member, Lane::Large, WAIT).await.is_ok());
            assert!(axum::body::to_bytes(unread, usize::MAX).await.is_err());
        });
    }

    #[test]
    fn waiting_requests_are_bounded_across_the_service() {
        block(async {
            let capacity = Arc::new(Capacity::new());
            // Fill the shared small lane so every further request has to wait for a place.
            let mut held = Vec::new();
            for _ in 0..SMALL_PLACES {
                held.push(capacity.enter(Uuid::new_v4(), Lane::Small, WAIT).await.ok().unwrap());
            }
            // Distinct members fill the service-wide waiting budget; each parks on the full lane holding a permit.
            let mut waiters = Vec::new();
            for _ in 0..WAITING_TOTAL {
                let capacity = capacity.clone();
                waiters.push(tokio::spawn(async move { capacity.enter(Uuid::new_v4(), Lane::Small, WAIT).await }));
            }
            for _ in 0..WAITING_TOTAL + 2 {
                tokio::task::yield_now().await;
            }
            // A further request from a fresh member is refused at once, not queued.
            assert_eq!(capacity.enter(Uuid::new_v4(), Lane::Small, WAIT).await.err().unwrap().1, BUSY.1);
            tokio::time::advance(WAIT + Duration::from_millis(1)).await;
            for waiter in waiters {
                assert_eq!(waiter.await.unwrap().err().unwrap().1, BUSY.1);
            }
        });
    }
}
