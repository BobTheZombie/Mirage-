//! UART 16550 serial console driver for the legacy COM1 port.

use crate::arch::x86_64::io::{inb, outb};
use crate::kernel::device::{DeviceDriver, DeviceError, DeviceKind};
use crate::kernel::sync::SpinLock;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::subkernel::{DeviceSecurity, SecurityClass};

const COM1: u16 = 0x3f8;
const DATA: u16 = 0;
const INTERRUPT_ENABLE: u16 = 1;
const FIFO_CONTROL: u16 = 2;
const LINE_CONTROL: u16 = 3;
const MODEM_CONTROL: u16 = 4;
const LINE_STATUS: u16 = 5;
const DLAB: u8 = 0x80;
const LCR_8N1: u8 = 0x03;
const LSR_DATA_READY: u8 = 0x01;
const LSR_TRANSMIT_EMPTY: u8 = 0x20;

/// Early, allocation-free serial console for boot diagnostics.
///
/// This writer is intentionally mechanism-only: it performs direct programmed I/O
/// to COM1 so early kernel code can emit milestones before the supervised device
/// manager and logging policy exist.
pub struct EarlyCom1;

static EARLY_COM1_LOCK: SpinLock<()> = SpinLock::new(());
static EARLY_COM1_INITIALISED: AtomicBool = AtomicBool::new(false);

/// Initialise the legacy COM1 port for polling-based early output.
///
/// Safe to call repeatedly; the UART programming sequence runs once and does not
/// allocate or depend on kernel device registration.
pub fn init_early_serial() {
    if EARLY_COM1_INITIALISED.swap(true, Ordering::SeqCst) {
        return;
    }

    unsafe {
        initialise_com1();
    }
}

/// Write formatted text to COM1 using the early boot console.
///
/// Formatting is handled by `core::fmt` and does not allocate.
pub fn early_print(args: fmt::Arguments<'_>) {
    if let Some(_guard) = EARLY_COM1_LOCK.try_lock() {
        init_early_serial();
        let _ = EarlyCom1.write_fmt(args);
    } else {
        // Boot diagnostics can run after interrupts are enabled. If an
        // interrupt/NMI path emits serial output while the current CPU already
        // holds the early console lock, spinning here would halt boot progress
        // in the middle of a status line. The UART writer is stateless, so use
        // best-effort unlocked output rather than blocking the startup
        // orchestrator or device-manager continuation edge.
        init_early_serial();
        let _ = EarlyCom1.write_fmt(args);
    }
}

/// Binary terminal output bypasses the diagnostic formatter, whose LF
/// conversion is unconditional and which accepts UTF-8 only.
pub fn write_terminal_bytes(data: &[u8], crlf: bool, postprocess: bool) {
    let _guard = EARLY_COM1_LOCK.try_lock();
    init_early_serial();
    let mut port = EarlyCom1;
    for &byte in data {
        if byte == 0x0c && postprocess {
            for &escape in b"\x1b[2J\x1b[H" { port.write_byte(escape); }
        } else {
            if byte == b'\n' && crlf { port.write_byte(b'\r'); }
            port.write_byte(byte);
        }
    }
}

/// Write panic diagnostics to COM1 without risking a spin-lock deadlock.
///
/// The panic path remains serial-first.  If the normal serial lock is already
/// held by interrupted logging code, COM1 is written directly rather than
/// spinning forever.  The UART writer is stateless, so this preserves best-effort
/// panic output without allocating or invoking higher-level logging.
pub fn panic_print(args: fmt::Arguments<'_>) {
    if let Some(_guard) = EARLY_COM1_LOCK.try_lock() {
        init_early_serial();
        let _ = EarlyCom1.write_fmt(args);
    } else {
        init_early_serial();
        let _ = EarlyCom1.write_fmt(args);
    }
}

impl EarlyCom1 {
    fn write_byte(&mut self, byte: u8) {
        #[cfg(any(test, feature = "qfs-std"))]
        {
            let _ = byte;
        }

        #[cfg(not(any(test, feature = "qfs-std")))]
        {
            let mut spins = 0usize;
            while unsafe { inb(COM1 + LINE_STATUS) } & LSR_TRANSMIT_EMPTY == 0 && spins < 100_000 {
                core::hint::spin_loop();
                spins += 1;
            }
            unsafe { outb(COM1 + DATA, byte) };
        }
    }
}

impl fmt::Write for EarlyCom1 {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
        Ok(())
    }
}

unsafe fn initialise_com1() {
    outb(COM1 + INTERRUPT_ENABLE, 0x00);
    outb(COM1 + LINE_CONTROL, DLAB);
    outb(COM1 + DATA, 0x03); // 38400 baud divisor low byte.
    outb(COM1 + INTERRUPT_ENABLE, 0x00);
    outb(COM1 + LINE_CONTROL, LCR_8N1);
    outb(COM1 + FIFO_CONTROL, 0xc7); // Enable FIFO, clear RX/TX, 14-byte threshold.
    outb(COM1 + MODEM_CONTROL, 0x0b); // IRQs enabled, RTS/DSR set.
}

pub struct Uart16550Driver {
    state: SpinLock<UartState>,
}

#[derive(Clone, Copy)]
struct UartState {
    initialised: bool,
}

impl Uart16550Driver {
    pub const fn new() -> Self {
        Self {
            state: SpinLock::new(UartState { initialised: false }),
        }
    }

    fn ensure_initialised(&self) {
        let mut state = self.state.lock();
        if state.initialised {
            return;
        }
        init_early_serial();
        state.initialised = true;
    }

    fn line_status(&self) -> u8 {
        unsafe { inb(COM1 + LINE_STATUS) }
    }
}

impl DeviceDriver for Uart16550Driver {
    fn kind(&self) -> DeviceKind {
        DeviceKind::SerialConsole
    }

    fn name(&self) -> &'static str {
        "uart16550-com1"
    }

    fn security(&self) -> DeviceSecurity {
        DeviceSecurity::new(SecurityClass::Internal, false)
    }

    fn read(&self, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        self.ensure_initialised();
        let mut count = 0usize;
        while count < buffer.len() && self.line_status() & LSR_DATA_READY != 0 {
            buffer[count] = unsafe { inb(COM1 + DATA) };
            count += 1;
        }
        Ok(count)
    }

    fn write(&self, data: &[u8]) -> Result<usize, DeviceError> {
        self.ensure_initialised();
        for &byte in data {
            let mut spins = 0usize;
            while self.line_status() & LSR_TRANSMIT_EMPTY == 0 && spins < 100_000 {
                core::hint::spin_loop();
                spins += 1;
            }
            unsafe { outb(COM1 + DATA, byte) };
        }
        Ok(data.len())
    }
}

pub static UART16550_COM1_DRIVER: Uart16550Driver = Uart16550Driver::new();

/// Read one available COM1 byte without blocking or allocating.
pub fn try_read_console_byte() -> Option<u8> {
    let _guard = EARLY_COM1_LOCK.try_lock()?;
    init_early_serial();
    if unsafe { inb(COM1 + LINE_STATUS) } & LSR_DATA_READY != 0 {
        Some(unsafe { inb(COM1 + DATA) })
    } else { None }
}

/// Check the polled console without consuming a byte from the tty.
#[cfg(all(feature="hw-smp-next",target_os="none",not(feature="emergency-boot"),not(test)))]
pub(crate) fn console_input_pending() -> bool {
    EARLY_COM1_INITIALISED.load(Ordering::Acquire)
        && unsafe { inb(COM1 + LINE_STATUS) } & LSR_DATA_READY != 0
}
