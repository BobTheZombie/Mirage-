//! x86_64 timer support: real PIT programming for bare-metal boots and a
//! deterministic synthetic tick counter for host simulation/test builds.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The default tick frequency used by the conceptual hardware clock.
pub const DEFAULT_FREQUENCY_HZ: u64 = 1_000_000;
/// PIT input oscillator and mode-2 reload (approximately 1000 Hz).
pub const PIT_HZ: u64 = 1_193_182;
pub const MTSS_TIMER_HZ: u64 = 1000;
pub const PIT_DIVISOR: u64 = (PIT_HZ + MTSS_TIMER_HZ / 2) / MTSS_TIMER_HZ;
#[cfg(all(target_os = "none", not(test)))]
static PIT_STARTED: AtomicBool = AtomicBool::new(false);
#[cfg(all(target_os = "none", not(test)))]
pub fn start_pit() -> u64 {
    super::interrupts::without_interrupts(|| {
        // Early architecture setup programs the reference before AP startup.
        // Later timekeeping initialization only takes a new epoch.
        if PIT_STARTED.swap(true, Ordering::AcqRel) {return super::timer_ticks();}
        unsafe {
            core::arch::asm!("out dx, al", in("dx") 0x43u16, in("al") 0x34u8, options(nomem, nostack, preserves_flags));
            core::arch::asm!("out dx, al", in("dx") 0x40u16, in("al") PIT_DIVISOR as u8, options(nomem, nostack, preserves_flags));
            core::arch::asm!("out dx, al", in("dx") 0x40u16, in("al") (PIT_DIVISOR >> 8) as u8, options(nomem, nostack, preserves_flags));
        }
        super::timer_ticks()
    })
}

/// A minimal model of a multi-core aware hardware clock.
pub struct HardwareClock {
    counter: AtomicU64,
    frequency_hz: AtomicU64,
    calibrated: AtomicBool,
}

impl HardwareClock {
    pub const fn new() -> Self {
        Self {
            counter: AtomicU64::new(0),
            frequency_hz: AtomicU64::new(DEFAULT_FREQUENCY_HZ),
            calibrated: AtomicBool::new(false),
        }
    }

    /// Reset the clock tick counter back to zero.
    pub fn reset(&self) {
        self.counter.store(0, Ordering::SeqCst);
    }

    /// Configure the expected tick frequency. The clock keeps running while
    /// the frequency changes, mirroring how a real kernel would adjust the PIT
    /// or HPET divisor at runtime.
    pub fn set_frequency(&self, frequency_hz: u64) {
        let frequency = frequency_hz.max(1);
        self.frequency_hz.store(frequency, Ordering::SeqCst);
    }

    /// Record that the clock has been calibrated against a reference source.
    pub fn mark_calibrated(&self) {
        self.calibrated.store(true, Ordering::SeqCst);
    }

    /// Returns whether the clock has been calibrated.
    pub fn is_calibrated(&self) -> bool {
        self.calibrated.load(Ordering::SeqCst)
    }

    /// Advance the clock by a single tick and return the new tick count.
    pub fn tick(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Advance the clock by `ticks` and return the resulting tick count.
    pub fn advance(&self, ticks: u64) -> u64 {
        if ticks == 0 {
            return self.counter.load(Ordering::SeqCst);
        }
        self.counter.fetch_add(ticks, Ordering::SeqCst) + ticks
    }

    /// Return the current tick counter without modifying it.
    pub fn now(&self) -> u64 {
        self.counter.load(Ordering::SeqCst)
    }

    /// Return the frequency associated with the clock.
    pub fn frequency(&self) -> u64 {
        self.frequency_hz.load(Ordering::SeqCst)
    }
}

/// Global instance of the conceptual hardware clock.
pub static HARDWARE_CLOCK: HardwareClock = HardwareClock::new();
