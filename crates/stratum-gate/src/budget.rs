//! The gate-wide budget for buffered pod request bodies.
//!
//! A pod request body is read whole into memory before it goes upstream.
//! Before reading one, the gate reserves its `Content-Length` from this
//! budget, and the reservation is returned when the upstream exchange ends
//! (or when the request is given up before that). Without the budget, 256
//! connections could each hold one body of up to `max_pod_body_bytes`.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The default budget: 512 MiB.
pub const DEFAULT_BODY_BUDGET_BYTES: u64 = 512 * 1024 * 1024;

/// Bytes reserved out of a fixed total.
#[derive(Debug)]
pub(crate) struct BodyBudget {
    total: u64,
    used: Mutex<u64>,
}

impl BodyBudget {
    /// A budget of `total` bytes, none reserved.
    pub(crate) fn new(total: u64) -> Arc<Self> {
        Arc::new(Self {
            total,
            used: Mutex::new(0),
        })
    }

    /// The whole budget.
    pub(crate) fn total(&self) -> u64 {
        self.total
    }

    fn lock(&self) -> MutexGuard<'_, u64> {
        // The guarded value is one integer, written whole; a poisoned lock
        // still holds a consistent count.
        self.used.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reserves `bytes` if they fit now beside what is already reserved. A
    /// reservation of zero bytes always fits.
    pub(crate) fn try_reserve(self: &Arc<Self>, bytes: u64) -> Option<BodyReservation> {
        let mut used = self.lock();
        let after = used.checked_add(bytes).filter(|&n| n <= self.total)?;
        *used = after;
        Some(BodyReservation {
            budget: Arc::clone(self),
            bytes,
        })
    }

    /// Bytes reserved now.
    #[cfg(test)]
    pub(crate) fn used(&self) -> u64 {
        *self.lock()
    }
}

/// Bytes held out of a [`BodyBudget`]; dropping it returns them.
#[derive(Debug)]
pub(crate) struct BodyReservation {
    budget: Arc<BodyBudget>,
    bytes: u64,
}

impl Drop for BodyReservation {
    fn drop(&mut self) {
        let mut used = self.budget.lock();
        *used = used.saturating_sub(self.bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_up_to_the_total_and_returns_on_drop() {
        let budget = BodyBudget::new(100);
        let a = budget.try_reserve(60).expect("fits");
        assert!(budget.try_reserve(41).is_none(), "over the total");
        let b = budget.try_reserve(40).expect("fits exactly");
        assert_eq!(budget.used(), 100, "all reserved");
        assert!(budget.try_reserve(1).is_none(), "full");
        let zero = budget.try_reserve(0).expect("zero always fits");
        drop(a);
        assert_eq!(budget.used(), 40, "returned");
        drop((b, zero));
        assert_eq!(budget.used(), 0, "all returned");
    }

    #[test]
    fn a_huge_reservation_does_not_overflow() {
        let budget = BodyBudget::new(u64::MAX);
        let _a = budget.try_reserve(u64::MAX).expect("fits");
        assert!(budget.try_reserve(1).is_none(), "no wrap-around");
    }
}
