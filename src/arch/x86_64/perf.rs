//! Opt-in per-executor telemetry. TSC deltas measure reference ticks.
//! Hardware events count only userspace, with overflow interrupts disabled.
use core::arch::x86_64::CpuidResult;

// One word per CPU. Values 3..=66 store the Intel fixed-counter width + 2.
const UNAVAILABLE: u64 = 1;
const TSC_ONLY: u64 = 2;
const ZEN2: u64 = 67;

// AMD64 APM vol. 2, Performance Monitoring, and the Family 17h PPR,
// Core PMCs 0C0h (retired instructions) and 076h (cycles not halted).
// Extended core control MSRs alternate with the 48-bit data MSRs.
const PERF_CTR_EXT_CORE: u32 = 1 << 23;
const PERF_CTL0: u32 = 0xc001_0200;
const PERF_CTL1: u32 = 0xc001_0202;
const ENABLE_USER: u64 = (1 << 22) | (1 << 16);
const INSTRUCTIONS_RETIRED: u64 = ENABLE_USER | 0xc0;
const UNHALTED_CYCLES: u64 = ENABLE_USER | 0x76;

fn configure(
    cpuid: impl Fn(u32) -> CpuidResult,
    read: impl Fn(u32) -> u64,
    write: impl Fn(u32, u64),
) -> u64 {
    let basic = cpuid(0);
    if basic.eax < 1 {
        return UNAVAILABLE;
    }
    let features = cpuid(1);
    if features.edx & (1 << 4) == 0 {
        return UNAVAILABLE;
    }
    if features.edx & (1 << 5) == 0 {
        return TSC_ONLY;
    }
    match (basic.ebx, basic.edx, basic.ecx) {
        // AuthenticAMD. Do not infer extended PMC access under a hypervisor,
        // from the vendor alone or from a later CPU generation.
        (0x6874_7541, 0x6974_6e65, 0x444d_4163) => {
            let id = mirage_platform::RyzenCpuId::from_leaf1_eax(features.eax);
            if features.ecx & (1 << 31) != 0
                || id.family() != 0x17
                || !matches!(id.model(), 0x30..=0x3f | 0x60..=0x7f | 0x90..=0x9f | 0xa0..=0xaf)
                || cpuid(0x8000_0000).eax < 0x8000_0001
                || cpuid(0x8000_0001).ecx & PERF_CTR_EXT_CORE == 0
            {
                return TSC_ONLY;
            }
            // Reserve the pair only if both selectors are unused. Keep the
            // existing data values: sampling subtracts the initial reading.
            if read(PERF_CTL0) != 0 || read(PERF_CTL1) != 0 {
                return TSC_ONLY;
            }
            write(PERF_CTL0, INSTRUCTIONS_RETIRED);
            write(PERF_CTL1, UNHALTED_CYCLES);
            if read(PERF_CTL0) != INSTRUCTIONS_RETIRED || read(PERF_CTL1) != UNHALTED_CYCLES {
                write(PERF_CTL0, 0);
                write(PERF_CTL1, 0);
                return TSC_ONLY;
            }
            ZEN2
        }
        // GenuineIntel. Preserve other fixed and programmable counters.
        (0x756e_6547, 0x4965_6e69, 0x6c65_746e) if basic.eax >= 0xa => {
            let p = cpuid(0xa);
            let width = (p.edx >> 5) & 0xff;
            if p.eax & 0xff < 2 || p.edx & 0x1f < 2 || !(1..=64).contains(&width) {
                return TSC_ONLY;
            }
            write(0x38d, (read(0x38d) & !0xff) | 0x22);
            write(0x38f, read(0x38f) | (3u64 << 32));
            width as u64 + 2
        }
        _ => TSC_ONLY,
    }
}

// Intel architectural fixed counters require ECX[30]. AMD programmable
// counters use the plain counter index. A TSC-only mode never issues RDPMC.
fn counters(mode: u64) -> Option<(u32, u64)> {
    let (base, width) = match mode {
        ZEN2 => (0, 48),
        3..=66 => (1 << 30, mode - 2),
        _ => return None,
    };
    Some((base, u64::MAX >> (64 - width)))
}

fn delta(start: u64, end: u64, mask: u64) -> u64 {
    end.wrapping_sub(start) & mask
}

#[cfg(not(test))]
pub(crate) use hardware::{begin, diagnostic, finish};

#[cfg(not(test))]
mod hardware {
    use super::{configure, counters, delta, TSC_ONLY, UNAVAILABLE, ZEN2};
    use crate::arch::x86_64::msr;
    use crate::kernel::cpu::MAX_CORES;
    use core::sync::atomic::{AtomicU64, Ordering};

    static MODE: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(0) }; MAX_CORES];
    static TICKS: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(0) }; MAX_CORES];
    static INSTRUCTIONS: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(0) }; MAX_CORES];
    static CYCLES: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(0) }; MAX_CORES];

    #[inline]
    fn tsc() -> u64 {
        let lo: u32;
        let hi: u32;
        unsafe {
            core::arch::asm!("lfence", "rdtsc", "lfence", out("eax")lo, out("edx")hi,
                options(nostack, preserves_flags));
        }
        (hi as u64) << 32 | lo as u64
    }

    #[inline]
    fn pmc(index: u32) -> u64 {
        let lo: u32;
        let hi: u32;
        unsafe {
            core::arch::asm!("lfence", "rdpmc", "lfence", in("ecx")index,
                out("eax")lo, out("edx")hi, options(nostack, preserves_flags));
        }
        (hi as u64) << 32 | lo as u64
    }

    pub(crate) struct Sample {
        mode: u64,
        tsc: u64,
        instructions: u64,
        cycles: u64,
    }

    // The executor owns the dispatch claim with interrupts disabled from
    // begin through finish. PMCs must always be read on the same CPU.
    pub(crate) fn begin(cpu: usize) -> Sample {
        let mut mode = MODE[cpu].load(Ordering::Acquire);
        if mode == 0 {
            #[allow(unused_unsafe)]
            {
                mode = configure(
                    |leaf| unsafe { core::arch::x86_64::__cpuid(leaf) },
                    |reg| unsafe { msr::read(reg) },
                    |reg, value| unsafe { msr::write(reg, value) },
                );
            }
            MODE[cpu].store(mode, Ordering::Release);
        }
        let tsc = if mode >= TSC_ONLY { tsc() } else { 0 };
        let (instructions, cycles) = counters(mode)
            .map(|(base, _)| (pmc(base), pmc(base + 1)))
            .unwrap_or((0, 0));
        Sample {
            mode,
            tsc,
            instructions,
            cycles,
        }
    }

    pub(crate) fn finish(cpu: usize, sample: Sample) {
        if sample.mode >= TSC_ONLY {
            if let Some(ticks) = tsc().checked_sub(sample.tsc) {
                TICKS[cpu].fetch_add(ticks, Ordering::Relaxed);
            }
        }
        if let Some((base, mask)) = counters(sample.mode) {
            INSTRUCTIONS[cpu].fetch_add(
                delta(sample.instructions, pmc(base), mask),
                Ordering::Relaxed,
            );
            CYCLES[cpu].fetch_add(delta(sample.cycles, pmc(base + 1), mask), Ordering::Relaxed);
        }
    }

    pub(crate) fn diagnostic(cpu: usize) -> (&'static str, u64, u64, u64) {
        let mode = match MODE[cpu].load(Ordering::Acquire) {
            0 => "not-sampled",
            UNAVAILABLE => "unavailable",
            TSC_ONLY => "tsc-reference-only",
            ZEN2 => "amd-zen2-core",
            _ => "architectural-fixed",
        };
        (
            mode,
            TICKS[cpu].load(Ordering::Relaxed),
            INSTRUCTIONS[cpu].load(Ordering::Relaxed),
            CYCLES[cpu].load(Ordering::Relaxed),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    fn zen2(leaf: u32) -> CpuidResult {
        let mut r = CpuidResult {
            eax: 0,
            ebx: 0,
            ecx: 0,
            edx: 0,
        };
        match leaf {
            0 => {
                r.eax = 1;
                r.ebx = 0x6874_7541;
                r.edx = 0x6974_6e65;
                r.ecx = 0x444d_4163;
            }
            1 => {
                r.eax = 0x0086_0f01; // family 17h, model 60h
                r.edx = 0x30;
            }
            0x8000_0000 => r.eax = 0x8000_0001,
            0x8000_0001 => r.ecx = 1 << 23,
            _ => panic!("unexpected CPUID leaf"),
        }
        r
    }

    #[test]
    fn zen2_user_events_use_plain_rdpmc_indices_and_wrap_at_48_bits() {
        let ctl = [Cell::new(0), Cell::new(0)];
        let idx = |reg: u32| -> usize {
            match reg {
                0xc001_0200 => 0,
                0xc001_0202 => 1,
                _ => panic!("unexpected MSR"),
            }
        };
        let mode = configure(zen2, |r| ctl[idx(r)].get(), |r, v| ctl[idx(r)].set(v));
        assert_eq!(mode, ZEN2);
        assert_eq!((ctl[0].get(), ctl[1].get()), (0x41_00c0, 0x41_0076));
        let (base, mask) = counters(mode).unwrap();
        assert_eq!(base, 0);
        assert_eq!(mask, (1 << 48) - 1);
        assert_eq!(delta(mask - 2, 2, mask), 5);
    }

    #[test]
    fn unsupported_identity_and_features_do_not_probe_msrs() {
        for (leaf, change, expected) in [
            (0, (0, 0, 0, 1), TSC_ONLY),
            (1, (0x0020_0000, 0, 0, 0), TSC_ONLY), // family 19h
            (1, (0x0007_0000, 0, 0, 0), TSC_ONLY), // model 10h
            (1, (0, 0, 1 << 31, 0), TSC_ONLY),
            (1, (0, 0, 0, 1 << 5), TSC_ONLY),
            (1, (0, 0, 0, 1 << 4), UNAVAILABLE),
            (0x8000_0000, (1, 0, 0, 0), TSC_ONLY),
            (0x8000_0001, (0, 0, 1 << 23, 0), TSC_ONLY),
        ] {
            let mode = configure(
                |n| {
                    let mut r = zen2(n);
                    if n == leaf {
                        r.eax ^= change.0;
                        r.ebx ^= change.1;
                        r.ecx ^= change.2;
                        r.edx ^= change.3;
                    }
                    r
                },
                |_| panic!("MSR read"),
                |_, _| panic!("MSR write"),
            );
            assert_eq!(mode, expected);
            assert_eq!(counters(mode), None);
        }
    }

    #[test]
    fn preserve_busy_selectors_and_rollback_failed_zen2_setup() {
        for active in [PERF_CTL0, PERF_CTL1] {
            assert_eq!(
                configure(zen2, |r| u64::from(r == active), |_, _| panic!()),
                TSC_ONLY
            );
        }
        let writes = core::cell::RefCell::new(Vec::new());
        assert_eq!(
            configure(zen2, |_| 0, |r, v| writes.borrow_mut().push((r, v))),
            TSC_ONLY
        );
        assert_eq!(&writes.borrow()[2..], &[(PERF_CTL0, 0), (PERF_CTL1, 0)]);
    }

    #[test]
    fn intel_fixed_preserves_other_controls_and_full_width() {
        let writes = core::cell::RefCell::new(Vec::new());
        let mode = configure(
            |n| match n {
                0 => CpuidResult {
                    eax: 10,
                    ebx: 0x756e_6547,
                    edx: 0x4965_6e69,
                    ecx: 0x6c65_746e,
                },
                1 => zen2(1),
                10 => CpuidResult {
                    eax: 2,
                    edx: (64 << 5) | 2,
                    ebx: 0,
                    ecx: 0,
                },
                _ => panic!(),
            },
            |_| 0x177,
            |r, v| writes.borrow_mut().push((r, v)),
        );
        assert_eq!(counters(mode), Some((1 << 30, u64::MAX)));
        assert_eq!(
            &*writes.borrow(),
            &[(0x38d, 0x122), (0x38f, (3 << 32) | 0x177)]
        );
    }
}
