//! Timekeeping utilities layered on top of the architecture specific hardware
//! clock abstraction.

use core::sync::atomic::{AtomicU64, Ordering};
#[cfg(all(target_os = "none", not(test)))]
use crate::arch::x86_64::clock::{self, PIT_DIVISOR, PIT_HZ};

use crate::arch::x86_64::clock::HARDWARE_CLOCK;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonotonicTimestamp {
    ticks: u64,
    frequency_hz: u64,
}

impl MonotonicTimestamp {
    pub const fn new(ticks: u64, frequency_hz: u64) -> Self {
        Self {
            ticks,
            frequency_hz,
        }
    }

    pub const fn ticks(&self) -> u64 {
        self.ticks
    }

    pub const fn frequency(&self) -> u64 {
        self.frequency_hz
    }

    pub fn as_nanos(&self) -> u128 {
        if self.frequency_hz == 0 {
            return 0;
        }
        (self.ticks as u128 * 1_000_000_000u128) / self.frequency_hz as u128
    }

    pub fn as_micros(&self) -> u128 {
        if self.frequency_hz == 0 {
            return 0;
        }
        (self.ticks as u128 * 1_000_000u128) / self.frequency_hz as u128
    }
}

pub struct KernelTime {
    last_tick: AtomicU64,
    irq_base: AtomicU64,
    // u64::MAX means no validated RTC epoch. Published after the anchor.
    rtc_epoch: AtomicU64,
    rtc_anchor_ticks: AtomicU64,
}

impl KernelTime {
    pub const fn new() -> Self {
        Self {
            last_tick: AtomicU64::new(0),
            irq_base: AtomicU64::new(0),
            rtc_epoch: AtomicU64::new(u64::MAX),
            rtc_anchor_ticks: AtomicU64::new(0),
        }
    }

    pub fn init(&self, frequency_hz: u64) {
        HARDWARE_CLOCK.set_frequency(frequency_hz);
        HARDWARE_CLOCK.reset();
        HARDWARE_CLOCK.mark_calibrated();
        self.last_tick.store(0, Ordering::SeqCst);
        self.rtc_epoch.store(u64::MAX, Ordering::Release);
        self.irq_base.store(0, Ordering::Relaxed);
        #[cfg(all(target_os = "none", not(test)))]
        {
            let base=clock::start_pit();
            self.irq_base.store(base, Ordering::Release);
            clock::init_tsc(base);
            if let Some(epoch) = crate::arch::x86_64::rtc::read_utc_epoch() {
                self.rtc_anchor_ticks.store(self.now().ticks(), Ordering::Relaxed);
                self.rtc_epoch.store(epoch, Ordering::Release);
                crate::kprintln!("[clock] CMOS RTC UTC epoch={} PIT={}/{} Hz", epoch, PIT_HZ, PIT_DIVISOR);
            } else {
                crate::kprintln!("[clock] CMOS RTC unavailable; realtime disabled");
            }
        }
    }

    pub fn tick(&self) -> MonotonicTimestamp {
        #[cfg(all(target_os = "none", not(test)))]
        { self.now() }
        #[cfg(not(all(target_os = "none", not(test))))]
        {
            let ticks = HARDWARE_CLOCK.tick();
            self.last_tick.store(ticks, Ordering::SeqCst);
            MonotonicTimestamp::new(ticks, HARDWARE_CLOCK.frequency())
        }
    }

    pub fn advance_ticks(&self, ticks: u64) -> MonotonicTimestamp {
        #[cfg(all(target_os = "none", not(test)))]
        { let _ = ticks; self.now() }
        #[cfg(not(all(target_os = "none", not(test))))]
        {
            let total = HARDWARE_CLOCK.advance(ticks);
            self.last_tick.store(total, Ordering::SeqCst);
            MonotonicTimestamp::new(total, HARDWARE_CLOCK.frequency())
        }
    }

    pub fn now(&self) -> MonotonicTimestamp {
        #[cfg(all(target_os = "none", not(test)))]
        {
            let ticks = crate::arch::x86_64::timer_ticks()
                .saturating_sub(self.irq_base.load(Ordering::Acquire))
                .saturating_mul(PIT_DIVISOR);
            MonotonicTimestamp::new(clock::monotonic_nanos(ticks), 1_000_000_000)
        }
        #[cfg(not(all(target_os = "none", not(test))))]
        { MonotonicTimestamp::new(HARDWARE_CLOCK.now(), HARDWARE_CLOCK.frequency()) }
    }

    pub fn uptime_ticks(&self) -> u64 {
        self.now().ticks()
    }

    pub fn realtime_nanos(&self) -> Option<u128> {
        let epoch = self.rtc_epoch.load(Ordering::Acquire);
        if epoch == u64::MAX { return None; }
        let now = self.now();
        let elapsed = MonotonicTimestamp::new(
            now.ticks().saturating_sub(self.rtc_anchor_ticks.load(Ordering::Relaxed)),
            now.frequency(),
        );
        Some(epoch as u128 * 1_000_000_000 + elapsed.as_nanos())
    }
}

pub static KERNEL_TIME: KernelTime = KernelTime::new();
