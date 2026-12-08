//! The lock on one application key, on which administration goes before
//! signing.
//!
//! A signature is made under its key's lock, so that the key's state and
//! window are checked at the moment it is made and a disable that has
//! answered is never followed by a signature. A plain mutex makes an
//! administrator one more waiter among the signers: with the application
//! socket at its connection limit, a disable of the flooded key waited for
//! every signature queued before it, not only for the one being made, and
//! a mutex promises no order at all.
//!
//! [`KeyLock`] gives the order the signer needs. A signer takes the lock
//! only while no administrator holds it or waits for it; one that gets the
//! lock and finds an administrator waiting gives it straight back. So an
//! administrator waits for at most the one signature in progress, however
//! many signing requests are waiting, and those requests are served after
//! it, under the state it left.
//!
//! Administration is the controller's and is rare. A stream of it without
//! end would keep signers waiting; that is the order wanted (a key being
//! disabled must stop signing first), and the administration socket bounds
//! its connections like the other.

use std::ops::{Deref, DerefMut};
use std::sync::{Condvar, Mutex, MutexGuard};

/// A mutex on `T` that an administrator takes ahead of every signer that
/// has not already begun.
#[derive(Debug)]
pub(crate) struct KeyLock<T> {
    value: Mutex<T>,
    /// How many administrators hold the lock or wait for it.
    administrators: Mutex<usize>,
    /// Signalled when that count returns to zero.
    clear: Condvar,
}

impl<T> KeyLock<T> {
    /// A lock on `value`, held by nobody.
    pub(crate) fn new(value: T) -> Self {
        Self {
            value: Mutex::new(value),
            administrators: Mutex::new(0),
            clear: Condvar::new(),
        }
    }

    /// Takes the lock for administration: ahead of every signer except one
    /// whose signature is in progress.
    ///
    /// # Panics
    ///
    /// Panics if the lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub(crate) fn lock(&self) -> AdminGuard<'_, T> {
        *self.count() += 1;
        // From here no signer keeps the lock: one that takes it finds the
        // count above zero and gives it back.
        let value = self.value.lock().expect("key lock poisoned");
        AdminGuard {
            lock: self,
            value: Some(value),
        }
    }

    /// Takes the lock to make a signature: only once no administrator
    /// holds it or waits for it.
    ///
    /// # Panics
    ///
    /// Panics if the lock is poisoned, which only an earlier panic while
    /// holding it can cause.
    pub(crate) fn lock_to_sign(&self) -> MutexGuard<'_, T> {
        loop {
            {
                let mut administrators = self.count();
                while *administrators > 0 {
                    administrators = self.clear.wait(administrators).expect("key lock poisoned");
                }
            }
            let value = self.value.lock().expect("key lock poisoned");
            // An administrator may have arrived while this signer waited
            // for the lock. The count is read with the lock held, so an
            // administrator that arrives after this reading waits for this
            // one signature and no other.
            if *self.count() == 0 {
                return value;
            }
            drop(value);
        }
    }

    fn count(&self) -> MutexGuard<'_, usize> {
        self.administrators.lock().expect("key lock poisoned")
    }
}

/// The lock, held for administration. Signers wait until it is dropped.
#[derive(Debug)]
pub(crate) struct AdminGuard<'a, T> {
    lock: &'a KeyLock<T>,
    /// `None` only while the guard is being dropped.
    value: Option<MutexGuard<'a, T>>,
}

impl<T> Deref for AdminGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value
            .as_deref()
            .expect("the guard holds the lock until it is dropped")
    }
}

impl<T> DerefMut for AdminGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.value
            .as_deref_mut()
            .expect("the guard holds the lock until it is dropped")
    }
}

impl<T> Drop for AdminGuard<'_, T> {
    fn drop(&mut self) {
        // The key first, so a signer woken below finds it free.
        self.value = None;
        // A poisoned count is still a count: recovering it here lets the
        // signers reach the key's own lock, where the panic that poisoned
        // it is reported. A destructor must not panic.
        let mut administrators = self
            .lock
            .administrators
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *administrators = administrators.saturating_sub(1);
        if *administrators == 0 {
            self.lock.clear.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use super::KeyLock;

    /// What the lock guards in these tests: whether the key may sign.
    #[derive(Debug)]
    struct Key {
        enabled: bool,
    }

    /// E3b.2a: a disable of a key that signing requests are queued on
    /// waits for the signature in progress and for none of those queued.
    ///
    /// The order asserted cannot fail by timing: while an administrator
    /// holds or waits, no signer returns from `lock_to_sign`. The two
    /// pauses only let the signers, and then the administrator, come to
    /// rest waiting on the lock in that order, which is what makes the
    /// test fail on a plain mutex: there the administrator, last to
    /// arrive, is woken after the signers. Without the second pause it is
    /// still spinning when the lock is released and wins by accident.
    #[test]
    fn e3b_2a_an_administrator_is_served_before_signers_already_waiting() {
        const SIGNERS: usize = 16;
        let lock = Arc::new(KeyLock::new(Key { enabled: true }));
        // Who got the lock, in order, and what each signer saw.
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let signed_while_enabled = Arc::new(AtomicUsize::new(0));

        // A signature in progress.
        let in_progress = lock.lock_to_sign();

        let signers: Vec<_> = (0..SIGNERS)
            .map(|_| {
                let (lock, order, signed) = (
                    Arc::clone(&lock),
                    Arc::clone(&order),
                    Arc::clone(&signed_while_enabled),
                );
                thread::spawn(move || {
                    let key = lock.lock_to_sign();
                    if key.enabled {
                        signed.fetch_add(1, Ordering::SeqCst);
                    }
                    order.lock().expect("order").push("signer");
                })
            })
            .collect();
        // The signers queue on the lock before the administrator arrives.
        thread::sleep(Duration::from_millis(200));

        let administrator = {
            let (lock, order) = (Arc::clone(&lock), Arc::clone(&order));
            thread::spawn(move || {
                let mut key = lock.lock();
                key.enabled = false;
                order.lock().expect("order").push("administrator");
            })
        };
        // The administrator has announced itself: from now no signer can
        // keep the lock.
        while *lock.count() == 0 {
            thread::yield_now();
        }
        // And it, too, comes to rest waiting, behind the signers.
        thread::sleep(Duration::from_millis(200));
        assert!(
            order.lock().expect("order").is_empty(),
            "nobody passes the signature in progress"
        );
        drop(in_progress);

        administrator.join().expect("administrator");
        for signer in signers {
            signer.join().expect("signer");
        }
        let order = order.lock().expect("order");
        assert_eq!(order.len(), SIGNERS + 1, "everyone was served: {order:?}");
        assert_eq!(
            order[0], "administrator",
            "the administrator went ahead of {SIGNERS} signers that were waiting first: {order:?}"
        );
        assert_eq!(
            signed_while_enabled.load(Ordering::SeqCst),
            0,
            "no request that waited behind the signature in progress signed after the disable"
        );
    }

    #[test]
    fn signers_take_turns_when_no_administrator_waits() {
        let lock = Arc::new(KeyLock::new(0_u32));
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let lock = Arc::clone(&lock);
                thread::spawn(move || {
                    for _ in 0..500 {
                        *lock.lock_to_sign() += 1;
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().expect("worker");
        }
        let held = lock.lock();
        assert_eq!(*held, 4_000, "every increment was made under the lock");
        assert_eq!(*lock.count(), 1, "the one administrator holding it");
        drop(held);
        assert_eq!(*lock.count(), 0, "and none once it is released");
    }

    #[test]
    fn administrators_and_signers_interleaved_all_finish() {
        let lock = Arc::new(KeyLock::new(0_u32));
        let mut workers = Vec::new();
        for worker in 0..12 {
            let lock = Arc::clone(&lock);
            workers.push(thread::spawn(move || {
                for _ in 0..300 {
                    if worker % 4 == 0 {
                        *lock.lock() += 1;
                    } else {
                        *lock.lock_to_sign() += 1;
                    }
                }
            }));
        }
        for worker in workers {
            worker.join().expect("worker");
        }
        assert_eq!(
            *lock.lock_to_sign(),
            3_600,
            "nothing was lost or left waiting"
        );
        assert_eq!(
            *lock.count(),
            0,
            "no administrator is counted once all are done"
        );
    }
}
