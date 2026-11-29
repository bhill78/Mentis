//! A Rust-owned read under pressure (owner, 2026-11-29): **a slow Rust read is never handed to
//! Python for being slow.** Forwarding it only moves the queue onto Python's one interpreter, where
//! it cascades: TEST's step-6 load run, on a busy machine at 16 agents, forwarded 892 reads instead
//! of 542, Python's CPU went from 54% to 167% and agent p95 from 3.2 s to 14.3 s.
//!
//! So a read that meets a full pool, passes its deadline or runs out of its scope's time is tried
//! again here, each attempt whole on a fresh scope with the scope's limit never raised, until the
//! patience of the lane that asked is spent ([`crate::front::lanes::Lanes::read_patience`]); then
//! it is answered busy (`503`, `Retry-After`), which every client already retries. Nothing partial
//! is ever answered: an attempt answers whole or not at all.
//!
//! What still forwards is in `docs/rust/contracts/route-table.md`, "Forwards, by class": a case
//! Rust doesn't own (compatibility) and a record Rust can't read (availability). Nothing forwards
//! for latency or resources.

use std::cell::Cell;
use std::time::{Duration, Instant};

use mentis_ops::OpError;
use mentis_record::RecordError;

/// How long a Rust-owned read waits when no lane has said (M0's patience): a handler called
/// directly, as tests do. The front always says ([`within`]).
pub const READ_PATIENCE: Duration = Duration::from_secs(8);
/// An attempt that fails faster than this met a full pool rather than ran out of time.
pub const FAILED_FAST: Duration = Duration::from_millis(50);
/// At most this many attempts that ran out of time, each on its own scope. Past it the record is
/// too slow for this read just now, and it is busy rather than tried for ever.
pub const MOST_ATTEMPTS_OUT_OF_TIME: u32 = 3;

thread_local! {
    static PATIENCE: Cell<Option<Duration>> = const { Cell::new(None) };
}

/// `f`, with `patience` as this thread's read patience: the asking lane's, set by the front around
/// a handler on its blocking thread, which runs it start to end.
pub fn within<T>(patience: Duration, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Duration>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PATIENCE.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(PATIENCE.with(|cell| cell.replace(Some(patience))));
    f()
}

/// This thread's read patience: [`within`]'s, else [`READ_PATIENCE`].
pub fn patience() -> Duration {
    PATIENCE.with(Cell::get).unwrap_or(READ_PATIENCE)
}

/// Whether `error` is only the record being busy or slow: a full pool, a deadline or a scope's
/// limit passing, SQLite's own lock wait. Such a read is waited out and then answered busy, never
/// forwarded.
pub fn under_pressure(error: &OpError) -> bool {
    match error {
        OpError::Busy { .. }
        | OpError::Record(RecordError::ScopeExpired | RecordError::Busy { .. }) => true,
        OpError::Record(RecordError::Sqlite { detail }) => {
            detail.contains("database is locked") || detail.contains("database table is locked")
        }
        _ => false,
    }
}

/// `attempt` until it isn't under pressure ([`under_pressure`]), or `patience` is spent. A full
/// pool is waited out with a short backoff; an attempt that ran out of time is tried again only if
/// another as long still fits in `patience`, and at most [`MOST_ATTEMPTS_OUT_OF_TIME`] times. So the
/// whole wait stays within `patience`. Every other answer is that attempt's.
pub fn patiently<T>(
    patience: Duration,
    attempt: impl FnMut() -> Result<T, OpError>,
) -> Result<T, OpError> {
    patiently_while(
        patience,
        attempt,
        |got| matches!(got, Err(error) if under_pressure(error)),
    )
}

/// [`patiently`], for an answer of any shape, with `pressed` saying which are under pressure.
pub fn patiently_while<T>(
    patience: Duration,
    mut attempt: impl FnMut() -> T,
    pressed: impl Fn(&T) -> bool,
) -> T {
    let began = Instant::now();
    let mut pause = Duration::from_millis(5);
    let mut out_of_time = 0;
    loop {
        let tried = Instant::now();
        let got = attempt();
        if !pressed(&got) {
            return got;
        }
        let took = tried.elapsed();
        if took >= FAILED_FAST {
            out_of_time += 1;
            if out_of_time >= MOST_ATTEMPTS_OUT_OF_TIME || began.elapsed() + took > patience {
                return got;
            }
            continue;
        }
        if began.elapsed() + pause >= patience {
            return got;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool_full() -> OpError {
        OpError::Busy {
            why: "the foreground readers are all in use".into(),
        }
    }

    #[test]
    fn a_full_pool_is_waited_out() {
        let mut tries = 0;
        let got = patiently(READ_PATIENCE, || {
            tries += 1;
            if tries < 6 {
                Err(pool_full())
            } else {
                Ok(tries)
            }
        });
        assert_eq!(got, Ok(6));
    }

    #[test]
    fn a_full_pool_is_given_up_once_the_patience_is_spent() {
        let began = Instant::now();
        let got: Result<(), _> = patiently(Duration::from_millis(300), || Err(pool_full()));
        assert_eq!(got, Err(pool_full()));
        let took = began.elapsed();
        assert!(took < Duration::from_millis(600), "{took:?}");
    }

    #[test]
    fn a_read_out_of_time_is_tried_again_while_another_fits_and_no_more_than_the_most() {
        let mut tries = 0;
        let got: Result<(), _> = patiently(READ_PATIENCE, || {
            tries += 1;
            std::thread::sleep(FAILED_FAST);
            Err(OpError::Record(RecordError::ScopeExpired))
        });
        assert_eq!(got, Err(OpError::Record(RecordError::ScopeExpired)));
        assert_eq!(tries, MOST_ATTEMPTS_OUT_OF_TIME);
        // An attempt as long as the patience left is not started.
        let mut tries = 0;
        let began = Instant::now();
        let got: Result<(), _> = patiently(Duration::from_millis(250), || {
            tries += 1;
            std::thread::sleep(Duration::from_millis(150));
            Err(OpError::Record(RecordError::ScopeExpired))
        });
        assert!(got.is_err());
        assert_eq!(tries, 1);
        assert!(began.elapsed() < Duration::from_millis(250));
        let mut tries = 0;
        let got = patiently(READ_PATIENCE, || {
            tries += 1;
            std::thread::sleep(FAILED_FAST);
            if tries == 1 {
                Err(OpError::Busy {
                    why: "turns-view ran past its deadline".into(),
                })
            } else {
                Ok(tries)
            }
        });
        assert_eq!(got, Ok(2));
    }

    #[test]
    fn every_other_answer_is_the_first_attempt_s() {
        for error in [
            OpError::NotFound { what: "x".into() },
            OpError::NotOwned { why: "x".into() },
            OpError::Record(RecordError::Sqlite {
                detail: "disk I/O error".into(),
            }),
        ] {
            let mut tries = 0;
            let got: Result<(), _> = patiently(READ_PATIENCE, || {
                tries += 1;
                Err(error.clone())
            });
            assert_eq!(got, Err(error));
            assert_eq!(tries, 1);
        }
    }

    #[test]
    fn what_is_pressure_and_what_is_not() {
        assert!(under_pressure(&pool_full()));
        assert!(under_pressure(&OpError::Record(RecordError::ScopeExpired)));
        assert!(under_pressure(&OpError::Record(RecordError::Sqlite {
            detail: "database is locked".into()
        })));
        assert!(!under_pressure(&OpError::Record(RecordError::Sqlite {
            detail: "disk I/O error".into()
        })));
        assert!(!under_pressure(&OpError::NotOwned { why: "x".into() }));
    }

    #[test]
    fn a_lane_s_patience_holds_for_what_it_runs_and_no_longer() {
        assert_eq!(patience(), READ_PATIENCE);
        let inner = within(Duration::from_secs(25), patience);
        assert_eq!(inner, Duration::from_secs(25));
        assert_eq!(patience(), READ_PATIENCE);
    }
}
