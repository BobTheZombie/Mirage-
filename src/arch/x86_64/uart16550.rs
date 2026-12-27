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
const SCRATCH: u16 = 7;
const LSR_RX_ERRORS:u8=0x1e;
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
static EARLY_COM1_PRESENT:AtomicBool=AtomicBool::new(false);

// Empty legacy PC I/O space commonly reads ff (and sometimes zero).
// Check a real scratch register before interpreting LSR as live UART data.
// Preserve its old contents and never run an unbounded probe.
fn probe_com1(mut read:impl FnMut(u16)->u8,mut write:impl FnMut(u16,u8))->bool {
    if read(LINE_STATUS)==0xff {return false;}
    let old=read(SCRATCH);
    write(SCRATCH,0x5a);
    let first=read(SCRATCH)==0x5a;
    write(SCRATCH,0xa5);
    let second=read(SCRATCH)==0xa5;
    write(SCRATCH,old);
    first&&second
}

fn valid_rx_status(status:u8)->bool {
    status!=0xff && status&LSR_DATA_READY!=0 && status&LSR_RX_ERRORS==0
}

fn serial_present()->bool {EARLY_COM1_PRESENT.load(Ordering::Acquire)}

/// Initialise the legacy COM1 port for polling-based early output.
///
/// Safe to call repeatedly; the UART programming sequence runs once and does not
/// allocate or depend on kernel device registration.
pub fn init_early_serial() {
    if EARLY_COM1_INITIALISED.swap(true, Ordering::SeqCst) {
        return;
    }

    unsafe {
        if probe_com1(|reg|inb(COM1+reg),|reg,b|outb(COM1+reg,b)){
            initialise_com1();
            EARLY_COM1_PRESENT.store(true,Ordering::Release);
        }
    }
}

/// Write formatted text to COM1 using the early boot console.
///
/// Formatting is handled by `core::fmt` and does not allocate.
pub fn early_print(args: fmt::Arguments<'_>) {
    if let Some(_guard) = EARLY_COM1_LOCK.try_lock() {
        init_early_serial();
        if serial_present(){let _ = EarlyCom1.write_fmt(args);}
    } else {
        // Boot diagnostics can run after interrupts are enabled. If an
        // interrupt/NMI path emits serial output while the current CPU already
        // holds the early console lock, spinning here would halt boot progress
        // in the middle of a status line. The UART writer is stateless, so use
        // best-effort unlocked output rather than blocking the startup
        // orchestrator or device-manager continuation edge.
        init_early_serial();
        if serial_present(){let _ = EarlyCom1.write_fmt(args);}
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
        if serial_present(){let _ = EarlyCom1.write_fmt(args);}
    } else {
        init_early_serial();
        if serial_present(){let _ = EarlyCom1.write_fmt(args);}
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
            let _=try_transmit(byte);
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

// Keep serial diagnostic writes bounded and do not write to a floating
// bus or full FIFO after the deadline.
fn try_transmit(byte:u8)->bool{
    if !serial_present(){return false;}
    for _ in 0..100_000 {
        let status=unsafe{inb(COM1+LINE_STATUS)};
        if status==0xff{return false;}
        if status&LSR_TRANSMIT_EMPTY!=0{
            unsafe{outb(COM1+DATA,byte);}
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn receive_byte()->Option<u8>{
    if !serial_present(){return None;}
    let status=unsafe{inb(COM1+LINE_STATUS)};
    if status==0xff || status&LSR_DATA_READY==0{return None;}
    // Drain a corrupt byte without ever delivering it as terminal input.
    let byte=unsafe{inb(COM1+DATA)};
    valid_rx_status(status).then_some(byte)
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

    fn read(&self,buffer:&mut[u8])->Result<usize,DeviceError>{
        self.ensure_initialised();
        let _guard=EARLY_COM1_LOCK.lock();
        if !serial_present(){return Err(DeviceError::NotFound);}
        let mut count=0;
        while count<buffer.len(){
            let Some(byte)=receive_byte() else{break;};
            buffer[count]=byte;count+=1;
        }
        Ok(count)
    }

    fn write(&self,data:&[u8])->Result<usize,DeviceError>{
        self.ensure_initialised();
        let _guard=EARLY_COM1_LOCK.lock();
        if !serial_present(){return Err(DeviceError::NotFound);}
        let mut count=0;
        for &byte in data{
            if !try_transmit(byte){break;}
            count+=1;
        }
        Ok(count)
    }
}

pub static UART16550_COM1_DRIVER: Uart16550Driver = Uart16550Driver::new();

/// Read one available COM1 byte without blocking or allocating.
pub fn try_read_console_byte() -> Option<u8> {
    let _guard = EARLY_COM1_LOCK.try_lock()?;
    init_early_serial();
    receive_byte()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn floating_bus_and_empty_port_cannot_report_keyboard_bytes(){
        assert!(!probe_com1(|_|0xff,|_,_|{}));
        assert!(!probe_com1(|_|0,|_,_|{}));
        assert!(!valid_rx_status(0xff));
        assert!(!valid_rx_status(0x60));
        assert!(!valid_rx_status(0x65)); // parity error
        assert!(valid_rx_status(0x61));
    }
    #[test]
    fn real_scratch_register_probe_restores_original_value(){
        let scratch=core::cell::Cell::new(0x37);
        assert!(probe_com1(|reg|if reg==SCRATCH{scratch.get()}else{0x60},
            |reg,value|{assert_eq!(reg,SCRATCH);scratch.set(value);}));
        assert_eq!(scratch.get(),0x37);
    }
}
