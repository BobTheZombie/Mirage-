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


// Optional invariant-TSC clocksource. Hardware monotonic timestamps now use
// nanosecond units, with the same units for the PIT fallback and RTC anchor.
#[cfg(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test)))]
mod tsc {
    use super::*;
    use core::sync::atomic::AtomicI64;
    const N:usize=crate::kernel::cpu::MAX_CORES;
    static RATE:AtomicU64=AtomicU64::new(0);
    static ANCHOR:AtomicU64=AtomicU64::new(0);
    static BASE:AtomicU64=AtomicU64::new(0);
    static LAST:AtomicU64=AtomicU64::new(0);
    static OFFSETS:[AtomicI64;N]=[const{AtomicI64::new(0)};N];

    pub(super) fn invariant()->bool{
        use core::arch::x86_64::__cpuid;
        unsafe{
            __cpuid(1).edx&(1<<4)!=0 &&
            __cpuid(0x80000000).eax>=0x80000007 &&
            __cpuid(0x80000007).edx&(1<<8)!=0
        }
    }
    #[inline]
    pub(super) fn read()->u64{
        let lo:u32;let hi:u32;
        unsafe{core::arch::asm!("lfence","rdtsc","lfence",out("eax")lo,out("edx")hi,options(nostack,preserves_flags));}
        (hi as u64)<<32|lo as u64
    }
    fn wait_tick(epoch:u64)->bool{
        for _ in 0..20_000_000{
            if super::super::timer_ticks()!=epoch{return true;}
            core::hint::spin_loop();
        }
        false
    }
    fn measure_rate()->Option<u64>{
        // Calibrate at IRQ boundaries, not CPU marketing frequency.
        let epoch=super::super::timer_ticks();
        if !wait_tick(epoch){return None;}
        let start_tick=super::super::timer_ticks();
        let start=read();
        for step in 1..=32{
            let observed=super::super::timer_ticks();
            if observed.saturating_sub(start_tick)<step && !wait_tick(observed){return None;}
        }
        let stop=read();
        let ticks=super::super::timer_ticks().saturating_sub(start_tick);
        if ticks<32||stop<=start{return None;}
        let hz=((stop-start) as u128*PIT_HZ as u128/(ticks as u128*PIT_DIVISOR as u128)) as u64;
        (1_000_000..=20_000_000_000).contains(&hz).then_some(hz)
    }
    pub(super) fn init(irq_base:u64){
        RATE.store(0,Ordering::Release);
        if !invariant()||!super::super::interrupts::are_enabled(){return;}
        let (Some(a),Some(b),Some(c))=(measure_rate(),measure_rate(),measure_rate())else{return;};
        let mut samples=[a,b,c];samples.sort_unstable();
        let hz=samples[1];
        // Do not select an unstable source on a heavily delayed virtual CPU.
        if samples[2]-samples[0]>hz/20{
            crate::kprintln!("[clock] TSC calibration jitter; PIT fallback");return;
        }
        // Reject the entire source if any admitted AP cannot be synchronized.
        let Some(offsets)=super::super::smp_probe::synchronize_tsc(hz) else{
            crate::kprintln!("[clock] invariant TSC synchronization rejected; PIT fallback");return;
        };
        for (i,offset) in offsets.iter().enumerate(){OFFSETS[i].store(*offset,Ordering::Relaxed);}
        let base=pit_to_ns(super::super::timer_ticks().saturating_sub(irq_base).saturating_mul(PIT_DIVISOR));
        BASE.store(base,Ordering::Relaxed);
        ANCHOR.store(read(),Ordering::Relaxed);
        LAST.store(base,Ordering::Relaxed);
        RATE.store(hz,Ordering::Release);
        crate::kprintln!("[clock] invariant TSC synchronized frequency_hz={}",hz);
    }
    pub(super) fn rate()->u64{RATE.load(Ordering::Acquire)}
    pub(super) fn nanos(pit:u64)->Option<u64>{
        let hz=rate();if hz==0{return None;}
        let value=if let Some(cpu)=super::super::diagnostic_current_cpu(){
            let adjusted=read() as i128+OFFSETS[cpu].load(Ordering::Relaxed) as i128;
            let elapsed=adjusted.saturating_sub(ANCHOR.load(Ordering::Relaxed) as i128).max(0) as u128;
            let delta=elapsed.saturating_mul(1_000_000_000)/hz as u128;
            BASE.load(Ordering::Relaxed).saturating_add(delta.min(u64::MAX as u128) as u64)
        }else{pit};
        Some(value.max(LAST.fetch_max(value,Ordering::AcqRel)))
    }
}
#[cfg(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test)))]
pub(super) fn read_tsc()->u64{tsc::read()}
#[cfg(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test)))]
pub(super) fn invariant_tsc()->bool{tsc::invariant()}

pub(crate) fn tsc_frequency()->u64{
    #[cfg(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test)))]
    {tsc::rate()}
    #[cfg(not(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test))))]
    {0}
}
pub(crate) fn init_tsc(irq_base:u64){
    #[cfg(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test)))]
    tsc::init(irq_base);
    #[cfg(not(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test))))]
    let _=irq_base;
}
pub(crate) const fn pit_to_ns(cycles:u64)->u64{
    let ns=cycles as u128*1_000_000_000/PIT_HZ as u128;
    if ns>u64::MAX as u128{u64::MAX}else{ns as u64}
}
pub(crate) fn monotonic_nanos(pit_cycles:u64)->u64{
    let pit=pit_to_ns(pit_cycles);
    #[cfg(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test)))]
    {tsc::nanos(pit).unwrap_or(pit)}
    #[cfg(not(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test))))]
    {pit}
}
#[cfg(test)]
mod conversion_tests{
    use super::*;
    #[test] fn pit_conversion(){
        assert_eq!(pit_to_ns(PIT_HZ),1_000_000_000);
        assert_eq!(pit_to_ns(0),0);
        assert_eq!(pit_to_ns(PIT_DIVISOR),999_847);
        assert_eq!(pit_to_ns(u64::MAX),u64::MAX);
    }
}
