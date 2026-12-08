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
/// An attempt that ran out of time while its thread ran for less than this share of its wall time
/// was STARVED, not slow (marsresp; m3rest's load-gate analysis, 2026-12-03): the machine did not
/// run it (16 agents at once on a PC that also serves DAY-TO-DAY: pulses of p95 0.8 ms ran past the
/// 2 s scope three times and were answered busy). It is not counted toward
/// [`MOST_ATTEMPTS_OUT_OF_TIME`]; the asking lane's patience still bounds the whole wait.
pub const STARVED_SHARE: f64 = 0.25;

thread_local! {
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// `f`, with `patience` as this thread's read patience: the asking lane's, set by the front around
/// a handler on its blocking thread, which runs it start to end.
///
/// **THE PATIENCE IS THE REQUEST'S, NOT EACH READ'S** (perf-reads, 2026-12-07): it is a deadline
/// `patience` from now, and [`patience`] is what is left of it. A handler that reads in several
/// steps, each waited out under pressure ([`patiently`]), waited out the whole patience at every
/// step: an Ops board read that ended busy took 13 to 26 s on TEST where the lane's patience is
/// 8 s, and an agent's read could outlast the worker's own 30 s, so the answer was computed for a
/// caller already gone.
pub fn within<T>(patience: Duration, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DEADLINE.with(|cell| cell.set(self.0));
        }
    }
    // nested, never past the deadline it runs within
    let mine = Instant::now() + patience;
    let _restore = Restore(DEADLINE.with(|cell| {
        let outer = cell.get();
        cell.replace(Some(outer.map_or(mine, |outer| outer.min(mine))))
    }));
    // A FULL POOL IS WAITED FOR, within the same deadline: a scope asked while the class is at its
    // cap waits for a place of its own class (`mentis_record::waiting_for_places_until`) instead
    // of being refused at once.
    let deadline = DEADLINE.with(Cell::get).unwrap_or(mine);
    mentis_record::waiting_for_places_until(deadline, f)
}

/// What is left of this thread's read patience: of [`within`]'s deadline, else [`READ_PATIENCE`].
/// Zero once the deadline has passed: a read is then tried once and, under pressure, answered busy.
pub fn patience() -> Duration {
    DEADLINE
        .with(Cell::get)
        .map_or(READ_PATIENCE, |at| at.saturating_duration_since(Instant::now()))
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
/// another as long still fits in `patience`, and at most [`MOST_ATTEMPTS_OUT_OF_TIME`] times, not
/// counting one that was starved ([`STARVED_SHARE`]). So the whole wait stays within `patience`.
/// Every other answer is that attempt's.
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
    attempt: impl FnMut() -> T,
    pressed: impl Fn(&T) -> bool,
) -> T {
    patiently_timed(patience, attempt, pressed, thread_cpu)
}

/// [`patiently_while`], with `cpu` this thread's CPU time so far (`None`: not known, and no attempt
/// is taken for starved).
fn patiently_timed<T>(
    patience: Duration,
    mut attempt: impl FnMut() -> T,
    pressed: impl Fn(&T) -> bool,
    cpu: impl Fn() -> Option<Duration>,
) -> T {
    let began = Instant::now();
    let mut pause = Duration::from_millis(5);
    let mut out_of_time = 0;
    loop {
        let tried = Instant::now();
        let ran_before = cpu();
        let got = attempt();
        if !pressed(&got) {
            return got;
        }
        let took = tried.elapsed();
        if took >= FAILED_FAST {
            if !starved(ran_before, cpu(), took) {
                out_of_time += 1;
            }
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

/// Whether an attempt of wall time `took` ran on its thread for less than [`STARVED_SHARE`] of it.
fn starved(before: Option<Duration>, after: Option<Duration>, took: Duration) -> bool {
    match (before, after) {
        (Some(before), Some(after)) => {
            after.saturating_sub(before).as_secs_f64() < took.as_secs_f64() * STARVED_SHARE
        }
        _ => false,
    }
}

/// This thread's CPU time so far (user and kernel), where the platform says.
#[cfg(windows)]
pub fn thread_cpu() -> Option<Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the pseudo-handle of the calling thread, and four FILETIMEs it writes.
    let ok = unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    // 100 ns units.
    Some(Duration::from_nanos(
        (ticks(kernel) + ticks(user)).saturating_mul(100),
    ))
}

/// This thread's CPU time so far, where the platform says.
#[cfg(unix)]
pub fn thread_cpu() -> Option<Duration> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid clock id and a timespec it writes.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) } != 0 {
        return None;
    }
    Some(Duration::new(
        u64::try_from(now.tv_sec).ok()?,
        u32::try_from(now.tv_nsec).ok()?,
    ))
}

/// This thread's CPU time so far: not known here.
#[cfg(not(any(windows, unix)))]
pub fn thread_cpu() -> Option<Duration> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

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

    /// A CPU clock that says each attempt ran on its thread for its whole wall time: a slow query,
    /// never starved, whatever the test machine is doing.
    fn ran_throughout() -> impl Fn() -> Option<Duration> {
        let began = Instant::now();
        move || Some(began.elapsed())
    }

    fn pressed(got: &Result<usize, OpError>) -> bool {
        matches!(got, Err(error) if under_pressure(error))
    }

    #[test]
    fn a_read_out_of_time_is_tried_again_while_another_fits_and_no_more_than_the_most() {
        let mut tries = 0;
        let got = patiently_timed(
            READ_PATIENCE,
            || {
                tries += 1;
                std::thread::sleep(FAILED_FAST);
                Err(OpError::Record(RecordError::ScopeExpired))
            },
            pressed,
            ran_throughout(),
        );
        assert_eq!(got, Err(OpError::Record(RecordError::ScopeExpired)));
        assert_eq!(tries, MOST_ATTEMPTS_OUT_OF_TIME as usize);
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

    /// m3rest's load-gate refinement: an attempt that ran out of time while its thread hardly ran
    /// was starved by the machine, not slow; it does not use up the attempts, so the read is tried
    /// again for as long as the lane's patience allows, and no longer.
    #[test]
    fn a_starved_attempt_does_not_count_toward_the_most() {
        let mut tries = 0;
        let began = Instant::now();
        let got = patiently_timed(
            Duration::from_millis(600),
            || {
                tries += 1;
                std::thread::sleep(FAILED_FAST);
                Err(OpError::Record(RecordError::ScopeExpired))
            },
            pressed,
            || Some(Duration::ZERO),
        );
        assert_eq!(got, Err(OpError::Record(RecordError::ScopeExpired)));
        assert!(tries > MOST_ATTEMPTS_OUT_OF_TIME as usize, "{tries}");
        assert!(began.elapsed() < Duration::from_millis(700), "{:?}", began.elapsed());
        // Starved twice and slow once, then it answers: counting all three, it would have been
        // answered busy after the third.
        let tries = Cell::new(0usize);
        let ran = Cell::new(Duration::ZERO);
        let got = patiently_timed(
            READ_PATIENCE,
            || {
                tries.set(tries.get() + 1);
                std::thread::sleep(FAILED_FAST);
                if tries.get() < 4 {
                    Err(OpError::Record(RecordError::ScopeExpired))
                } else {
                    Ok(tries.get())
                }
            },
            pressed,
            || {
                let step = if tries.get() == 3 { 60 } else { 1 };
                ran.set(ran.get() + Duration::from_millis(step));
                Some(ran.get())
            },
        );
        assert_eq!(got, Ok(4), "two starved attempts and one slow one leave the cap unspent");
        // A platform that cannot say counts every attempt, as before.
        let mut tries = 0;
        let _ = patiently_timed(
            READ_PATIENCE,
            || {
                tries += 1;
                std::thread::sleep(FAILED_FAST);
                Err::<usize, _>(OpError::Record(RecordError::ScopeExpired))
            },
            pressed,
            || None,
        );
        assert_eq!(tries, MOST_ATTEMPTS_OUT_OF_TIME as usize);
    }

    #[test]
    fn this_thread_s_cpu_time_is_read_and_sleeping_adds_little() {
        let Some(start) = thread_cpu() else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut spun = 0u64;
        while thread_cpu().unwrap().saturating_sub(start) < Duration::from_millis(30) {
            spun = spun.wrapping_add(std::hint::black_box(1));
            assert!(Instant::now() < deadline, "the CPU clock never moved");
        }
        std::hint::black_box(spun);
        let before = thread_cpu().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let slept = thread_cpu().unwrap().saturating_sub(before);
        assert!(slept < Duration::from_millis(50), "{slept:?}");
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
        assert!(inner <= Duration::from_secs(25) && inner > Duration::from_secs(24), "{inner:?}");
        assert_eq!(patience(), READ_PATIENCE);
    }

    /// perf-reads: a handler that waits out pressure in three steps waits out ONE patience in all,
    /// not one per step, and is answered busy within it.
    #[test]
    fn a_request_s_steps_share_one_patience() {
        let began = Instant::now();
        let (answers, tries) = within(Duration::from_millis(300), || {
            let mut tries = 0;
            let mut answers = Vec::new();
            for _ in 0..3 {
                answers.push(patiently(patience(), || {
                    tries += 1;
                    Err::<(), _>(pool_full())
                }));
            }
            (answers, tries)
        });
        let took = began.elapsed();
        assert!(answers.iter().all(|a| *a == Err(pool_full())));
        // the first step spends the patience; the later ones are each tried once
        assert!(took < Duration::from_millis(500), "{took:?}");
        assert!(tries >= 3, "{tries}");
        // what a later step is given is what is left; nested, never past the outer deadline
        let left = within(Duration::from_millis(200), || {
            std::thread::sleep(Duration::from_millis(50));
            within(Duration::from_secs(25), patience)
        });
        assert!(left <= Duration::from_millis(150), "{left:?}");
    }
}
