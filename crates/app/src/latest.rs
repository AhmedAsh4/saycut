//! A box that holds one job. A newer job replaces one nobody has started, so a slow worker never falls behind.

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

pub struct Latest<T> {
    job: Mutex<Option<T>>,
    arrived: Condvar,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self {
            job: Mutex::new(None),
            arrived: Condvar::new(),
        }
    }
}

impl<T> Latest<T> {
    pub fn put(&self, job: T) {
        *self.job.lock().unwrap_or_else(PoisonError::into_inner) = Some(job);
        self.arrived.notify_one();
    }

    pub fn wait(&self) -> T {
        let mut job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            match job.take() {
                Some(job) => return job,
                None => {
                    job = self
                        .arrived
                        .wait(job)
                        .unwrap_or_else(PoisonError::into_inner)
                }
            }
        }
    }

    pub fn wait_at_most(&self, time: Duration) -> Option<T> {
        let mut job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        if job.is_none() && !time.is_zero() {
            job = self
                .arrived
                .wait_timeout(job, time)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        job.take()
    }

    pub fn is_waiting(&self) -> bool {
        self.job
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_job_is_done() {
        let jobs = Latest::default();
        jobs.put(1);
        jobs.put(2);
        assert!(jobs.is_waiting());
        assert_eq!(jobs.wait(), 2);
        assert_eq!(jobs.wait_at_most(Duration::from_millis(1)), None);
    }
}
