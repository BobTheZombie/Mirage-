//! Common no-heap keyboard/event input layer for early built-in hardware drivers.
//!
//! The layer is deliberately mechanism-only: architecture drivers decode raw
//! hardware reports into [`KeyboardEvent`] values and this module stores them in
//! a fixed bounded queue that can be consumed by the debug-shell path, the boot
//! phase manager diagnostics, or normal device reads.

use core::cmp::min;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::kernel::device::{MirageInputEvent, MIRAGE_DEVICE_KIND_INPUT_CONTROLLER};
use crate::kernel::sync::SpinLock;
#[path = "input_pointer.rs"]
mod pointer;
pub use pointer::RelativePointer;
#[path = "keymap_us.rs"]
pub(crate) mod keymap_us;

pub const INPUT_EVENT_TYPE_KEYBOARD: u16 = 1;
pub const INPUT_EVENT_TYPE_VENDOR: u16 = 2;
pub const INPUT_EVENT_TYPE_RESYNC: u16 = 3;
pub const INPUT_QUEUE_CAPACITY: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    Pressed,
    Released,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyCode {
    Escape,
    Enter,
    Backspace,
    Tab,
    Char(u8),
    F(u8),
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    LeftShift,
    RightShift,
    LeftCtrl,
    RightCtrl,
    LeftAlt,
    RightAlt,
    CapsLock,
    VolumeUp,
    VolumeDown,
    Mute,
    BrightnessUp,
    BrightnessDown,
    Sleep,
    Meta,
    NumLock,
    ScrollLock,
    DisplaySwitch,
    Raw(u16),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub left_shift: bool,
    pub right_shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
    pub scroll_lock: bool,
}

impl KeyModifiers {
    pub const fn empty() -> Self {
        Self {
            left_shift: false,
            right_shift: false,
            ctrl: false,
            alt: false,
            meta: false,
            caps_lock: false,
            num_lock: false,
            scroll_lock: false,
        }
    }

    pub const fn shift(self) -> bool {
        self.left_shift || self.right_shift
    }

    pub const fn bits(self) -> u16 {
        (self.left_shift as u16)
            | ((self.right_shift as u16) << 1)
            | ((self.ctrl as u16) << 2)
            | ((self.alt as u16) << 3)
            | ((self.meta as u16) << 4)
            | ((self.caps_lock as u16) << 5)
            | ((self.num_lock as u16) << 6)
            | ((self.scroll_lock as u16) << 7)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRawSource {
    Ps2,
    UsbHid,
    AcpiEc,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyboardEvent {
    pub keycode: KeyCode,
    pub state: KeyState,
    pub modifiers: KeyModifiers,
    pub ascii: Option<u8>,
    pub raw_source: InputRawSource,
    pub raw_code: u16,
}

impl KeyboardEvent {
    pub const fn new(
        keycode: KeyCode,
        state: KeyState,
        modifiers: KeyModifiers,
        ascii: Option<u8>,
        raw_source: InputRawSource,
        raw_code: u16,
    ) -> Self {
        Self {
            keycode,
            state,
            modifiers,
            ascii,
            raw_source,
            raw_code,
        }
    }

    pub fn to_mirage_input_event(self) -> MirageInputEvent {
        MirageInputEvent {
            event_type: match self.keycode {
                KeyCode::Raw(_) if self.raw_source == InputRawSource::AcpiEc => {
                    INPUT_EVENT_TYPE_VENDOR
                }
                _ => INPUT_EVENT_TYPE_KEYBOARD,
            },
            code: encode_keycode(self.keycode, self.ascii),
            value: match self.state {
                KeyState::Pressed => 1,
                KeyState::Released => 0,
            },
            timestamp_ns: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct InputQueue {
    events: [KeyboardEvent; INPUT_QUEUE_CAPACITY],
    head: usize,
    len: usize,
    dropped: u64,
    owner: u64,
    observed_drops: u64,
    pointer: pointer::PointerQueue,
    prefer_pointer: bool,
    terminal_pending: [u8;6],
    terminal_pos: usize,
    terminal_len: usize,
}

impl InputQueue {
    const EMPTY_EVENT: KeyboardEvent = KeyboardEvent::new(
        KeyCode::Raw(0),
        KeyState::Released,
        KeyModifiers::empty(),
        None,
        InputRawSource::Unknown,
        0,
    );

    const fn new() -> Self {
        Self {
            events: [Self::EMPTY_EVENT; INPUT_QUEUE_CAPACITY],
            head: 0,
            len: 0,
            dropped: 0,
            owner: 0,
            observed_drops: 0,
            pointer: pointer::PointerQueue::new(),
            prefer_pointer: false,
            terminal_pending:[0;6],terminal_pos:0,terminal_len:0,
        }
    }

    fn push(&mut self, event: KeyboardEvent) {
        if self.len == self.events.len() {
            self.head = (self.head + 1) % self.events.len();
            self.len -= 1;
            self.dropped = self.dropped.saturating_add(1);
        }
        let tail = (self.head + self.len) % self.events.len();
        self.events[tail] = event;
        self.len += 1;
    }

    fn pop(&mut self) -> Option<KeyboardEvent> {
        if self.len == 0 {
            return None;
        }
        let event = self.events[self.head];
        self.head = (self.head + 1) % self.events.len();
        self.len -= 1;
        Some(event)
    }
}

#[derive(Clone, Copy)]
struct InputRegistry {
    ps2_online: bool,
    usb_online: bool,
    ec_online: bool,
}

impl InputRegistry {
    const fn new() -> Self {
        Self {
            ps2_online: false,
            usb_online: false,
            ec_online: false,
        }
    }

    const fn any_online(self) -> bool {
        self.ps2_online || self.usb_online || self.ec_online
    }
}

static INPUT_QUEUE: SpinLock<InputQueue> = SpinLock::new(InputQueue::new());
static INPUT_QUEUE_BUSY_DROPS: AtomicU64 = AtomicU64::new(0);
static TERMINAL_INPUT_EPOCH: AtomicU64=AtomicU64::new(0);
pub fn terminal_input_epoch()->u64{TERMINAL_INPUT_EPOCH.load(Ordering::Acquire)}
static INPUT_REGISTRY: SpinLock<InputRegistry> = SpinLock::new(InputRegistry::new());

pub fn publish_keyboard_event(event: KeyboardEvent) {
    INPUT_QUEUE.lock().push(event);
    TERMINAL_INPUT_EPOCH.fetch_add(1,Ordering::Release);
}

/// IRQ-safe producer path.  It never spins on the queue lock; if a normal
/// consumer temporarily owns the queue, the interrupt drops the event and
/// accounts the loss instead of risking an interrupt-time deadlock.
pub fn try_publish_keyboard_event(event: KeyboardEvent) -> bool {
    if let Some(mut queue) = INPUT_QUEUE.try_lock() {
        queue.push(event);
        TERMINAL_INPUT_EPOCH.fetch_add(1,Ordering::Release);
        true
    } else {
        INPUT_QUEUE_BUSY_DROPS.fetch_add(1, Ordering::Relaxed);
        false
    }
}

/// Sources: 0 = PS/2; 1..=4 = admitted USB HID endpoint slots.
pub fn mark_pointer_online(source:usize,ready:bool) {
    let mut q=INPUT_QUEUE.lock();
    let grabbed=q.owner!=0;
    q.pointer.online(source,ready,grabbed);
}
pub fn publish_pointer(source:usize,sample:RelativePointer,irq:bool) {
    if irq {
        if let Some(mut q)=INPUT_QUEUE.try_lock() {
            let grabbed=q.owner!=0;
            q.pointer.report(source,sample,grabbed);
        }else{INPUT_QUEUE_BUSY_DROPS.fetch_add(1,Ordering::Relaxed);}
    }else{
        let mut q=INPUT_QUEUE.lock();let grabbed=q.owner!=0;
        q.pointer.report(source,sample,grabbed);
    }
}
pub fn input_queue_overflows() -> u64 {
    INPUT_QUEUE
        .lock()
        .dropped
        .saturating_add(INPUT_QUEUE_BUSY_DROPS.load(Ordering::Relaxed))
}

pub fn input_queue_depth() -> usize {
    INPUT_QUEUE.lock().len
}

pub fn pop_keyboard_event() -> Option<KeyboardEvent> {
    let mut queue=INPUT_QUEUE.lock();
    if queue.owner != 0 {None} else {queue.pop()}
}

pub fn copy_mirage_events(buffer: &mut [u8]) -> usize {
    let event_size = core::mem::size_of::<MirageInputEvent>();
    if buffer.len() < event_size {
        return 0;
    }

    let event_capacity = buffer.len() / event_size;
    let mut written = 0usize;
    let mut queue = INPUT_QUEUE.lock();
    if queue.owner != 0 { return 0; }
    while written < min(event_capacity, INPUT_QUEUE_CAPACITY) {
        let Some(event) = queue.pop() else { break };
        let abi = event.to_mirage_input_event();
        let bytes = unsafe {
            core::slice::from_raw_parts(
                core::ptr::addr_of!(abi) as *const u8,
                core::mem::size_of::<MirageInputEvent>(),
            )
        };
        buffer[written * event_size..][..event_size].copy_from_slice(bytes);
        written += 1;
    }
    written * event_size
}

pub fn mark_source_online(source: InputRawSource) {
    let mut registry = INPUT_REGISTRY.lock();
    match source {
        InputRawSource::Ps2 => registry.ps2_online = true,
        InputRawSource::UsbHid => registry.usb_online = true,
        InputRawSource::AcpiEc => registry.ec_online = true,
        InputRawSource::Unknown => {}
    }
}

pub fn any_keyboard_online() -> bool {
    INPUT_REGISTRY.lock().any_online()
}

/// Poll configured sources once, without blocking.
pub(super) fn poll_hardware() {
    #[cfg(all(feature = "hw-usb-hid", not(test), target_os = "none"))]
    crate::arch::x86_64::xhci_keyboard::poll_configured_hid_keyboards();
    #[cfg(all(feature = "hw-ps2-keyboard", not(test), target_os = "none"))]
    crate::arch::x86_64::ps2_keyboard::PS2_KEYBOARD_DRIVER.poll_hardware();
}

fn terminal_sequence(event:KeyboardEvent)->([u8;6],usize){
    let mut out=[0;6];
    if event.state!=KeyState::Pressed{return(out,0);}
    let mut code=event.keycode;
    // NumLock-off keypad emits normal navigation sequences, while raw
    // applications retain the stable separate keypad identity.
    if code==KeyCode::Char(0) && event.ascii.is_none(){
        let (base,keypad)=match event.raw_source{
            InputRawSource::Ps2=>(keymap_us::set1_base(event.raw_code),keymap_us::set1_keypad(event.raw_code)),
            InputRawSource::UsbHid if event.raw_code<=255=>(keymap_us::hid_base(event.raw_code as u8),keymap_us::hid_keypad(event.raw_code as u8)),
            _=>(None,false),
        };
        if keypad{
            code=match base{
                Some(b'0')=>KeyCode::Insert,Some(b'1')=>KeyCode::End,Some(b'2')=>KeyCode::ArrowDown,
                Some(b'3')=>KeyCode::PageDown,Some(b'4')=>KeyCode::ArrowLeft,Some(b'6')=>KeyCode::ArrowRight,
                Some(b'7')=>KeyCode::Home,Some(b'8')=>KeyCode::ArrowUp,Some(b'9')=>KeyCode::PageUp,
                Some(b'.')=>KeyCode::Delete,_=>code,
            };
        }
    }
    let sequence:&[u8]=match code{
        KeyCode::ArrowUp=>b"\x1b[A",KeyCode::ArrowDown=>b"\x1b[B",
        KeyCode::ArrowRight=>b"\x1b[C",KeyCode::ArrowLeft=>b"\x1b[D",
        KeyCode::Home=>b"\x1b[H",KeyCode::End=>b"\x1b[F",
        KeyCode::Insert=>b"\x1b[2~",KeyCode::Delete=>b"\x1b[3~",
        KeyCode::PageUp=>b"\x1b[5~",KeyCode::PageDown=>b"\x1b[6~",
        KeyCode::Tab if event.modifiers.shift()=>b"\x1b[Z",
        KeyCode::F(1)=>b"\x1bOP",KeyCode::F(2)=>b"\x1bOQ",KeyCode::F(3)=>b"\x1bOR",KeyCode::F(4)=>b"\x1bOS",
        KeyCode::F(5)=>b"\x1b[15~",KeyCode::F(6)=>b"\x1b[17~",KeyCode::F(7)=>b"\x1b[18~",KeyCode::F(8)=>b"\x1b[19~",
        KeyCode::F(9)=>b"\x1b[20~",KeyCode::F(10)=>b"\x1b[21~",KeyCode::F(11)=>b"\x1b[23~",KeyCode::F(12)=>b"\x1b[24~",
        _=>{
            let byte=match code{
                KeyCode::Enter=>Some(b'\n'),KeyCode::Backspace=>Some(8),KeyCode::Tab=>Some(b'\t'),
                KeyCode::Escape=>Some(27),KeyCode::Char(_)=>event.ascii,_=>None,
            };
            if let Some(byte)=byte{
                if event.modifiers.alt && code!=KeyCode::Escape {out[0]=27;out[1]=byte;return(out,2);}
                out[0]=byte;return(out,1);
            }
            return(out,0);
        }
    };
    out[..sequence.len()].copy_from_slice(sequence);
    (out,sequence.len())
}
pub fn read_terminal_input(buffer: &mut [u8]) -> usize {
    if buffer.is_empty() || grab_owner() != 0 { return 0; }
    poll_hardware();
    let mut count = 0;
    {
        let mut q=INPUT_QUEUE.lock();
        if q.owner!=0{return 0;}
        while count<buffer.len(){
            if q.terminal_pos<q.terminal_len{
                buffer[count]=q.terminal_pending[q.terminal_pos];
                q.terminal_pos+=1;count+=1;continue;
            }
            let Some(event)=q.pop() else{break;};
            let (pending,len)=terminal_sequence(event);
            q.terminal_pending=pending;q.terminal_pos=0;q.terminal_len=len;
        }
    }
    #[cfg(all(not(test), target_os = "none"))]
    while count < buffer.len() {
        let Some(byte) = crate::arch::x86_64::uart16550::try_read_console_byte() else { break; };
        buffer[count] = byte; count += 1;
    }
    count
}

pub fn poll_debug_escape() -> bool {
    if grab_owner() != 0 { return false; }
    let mut found = false;
    let mut requeue = [InputQueue::EMPTY_EVENT; 8];
    let mut requeue_len = 0usize;

    while let Some(event) = pop_keyboard_event() {
        if event.keycode == KeyCode::Escape && event.state == KeyState::Pressed {
            found = true;
            break;
        }
        if requeue_len < requeue.len() {
            requeue[requeue_len] = event;
            requeue_len += 1;
        }
    }

    let mut index = 0usize;
    while index < requeue_len {
        publish_keyboard_event(requeue[index]);
        index += 1;
    }

    found
}

/// Stable unshifted physical-key identity; text ASCII is deliberately separate.
fn raw_key(event: KeyboardEvent) -> u16 {
    match event.keycode {
        KeyCode::Char(_) | KeyCode::Raw(_) => {
            let (base,keypad) = match event.raw_source {
                InputRawSource::Ps2 => (keymap_us::set1_base(event.raw_code),keymap_us::set1_keypad(event.raw_code)),
                InputRawSource::UsbHid if event.raw_code <= 0xff =>
                    (keymap_us::hid_base(event.raw_code as u8),keymap_us::hid_keypad(event.raw_code as u8)),
                _ => (match event.keycode {KeyCode::Char(c) if c!=0=>Some(c.to_ascii_lowercase()),_=>None},false),
            };
            base.filter(|c| *c>=32 && *c<127).map_or(0,|c|(if keypad{0x600}else{0x200})|u16::from(c))
        }
        _ => encode_keycode(event.keycode,None),
    }
}

pub fn grab_owner() -> u64 { INPUT_QUEUE.lock().owner }
pub fn release_owner(owner: u64) {
    let released={
        let mut q=INPUT_QUEUE.lock();
        if owner!=0 && q.owner==owner {
            q.owner=0;q.head=0;q.len=0;q.pointer.clear();q.terminal_pos=0;q.terminal_len=0;
            true
        }else{false}
    };
    // Restore after dropping the input lock; console logging can itself
    // occur while other subsystems hold the framebuffer lock.
    #[cfg(all(feature="hw-framebuffer",target_os="none",not(test)))]
    if released{crate::arch::x86_64::framebuffer_console::restore_graphics_owner(owner);}
    let _=released;
}
pub fn grab(owner: u64) -> Result<(), crate::kernel::fs::VfsError> {
    let mut q = INPUT_QUEUE.lock();
    if owner == 0 || (q.owner != 0 && q.owner != owner) { return Err(crate::kernel::fs::VfsError::Busy); }
    if q.owner == 0 {
        q.owner = owner; q.head = 0; q.len = 0; q.pointer.clear(); q.terminal_pos=0;q.terminal_len=0;
        if q.pointer.buttons()!=0 {q.pointer.snapshot();}
        q.observed_drops = q.dropped.saturating_add(q.pointer.drops).saturating_add(INPUT_QUEUE_BUSY_DROPS.load(Ordering::Relaxed));
    }
    Ok(())
}
pub fn read_grabbed(owner: u64, out: &mut [MirageInputEvent], now: u64) -> Result<usize, crate::kernel::fs::VfsError> {
    poll_hardware();
    let mut q = INPUT_QUEUE.lock();
    if q.owner != owner || owner == 0 { return Err(crate::kernel::fs::VfsError::PermissionDenied); }
    if out.is_empty() { return Ok(0); }
    let drops = q.dropped.saturating_add(q.pointer.drops).saturating_add(INPUT_QUEUE_BUSY_DROPS.load(Ordering::Relaxed));
    if drops != q.observed_drops {
        q.head = 0; q.len = 0; q.pointer.clear(); q.pointer.snapshot(); q.observed_drops = drops;
        out[0] = MirageInputEvent { event_type: INPUT_EVENT_TYPE_RESYNC, code: 0, value: 0, timestamp_ns: now };
        return Ok(1);
    }
    let mut count = 0;
    while count < out.len() {
        if q.prefer_pointer || q.len==0 {
            if let Some(sample)=q.pointer.pop() {
                out[count]=sample.event(now);count+=1;q.prefer_pointer=false;continue;
            }
        }
        let Some(event) = q.pop() else { break; };
        q.prefer_pointer=true;
        let code = raw_key(event);
        if code == 0 { continue; }
        out[count] = MirageInputEvent { event_type: INPUT_EVENT_TYPE_KEYBOARD, code,
            value: i32::from(event.state == KeyState::Pressed), timestamp_ns: now };
        count += 1;
    }
    Ok(count)
}
pub fn diagnostics(out: &mut impl core::fmt::Write) -> core::fmt::Result {
    let q = INPUT_QUEUE.lock();
    let registry = INPUT_REGISTRY.lock();
    writeln!(out, "interface: mirage-input-v1\nkeymap: us-ansi\ncharmap: ascii-utf8-subset\nps2_online: {}\nusb_online: {}\nraw_owner: {}\nqueued: {}\ndropped: {}",
        registry.ps2_online, registry.usb_online, q.owner, q.len,
        q.dropped.saturating_add(INPUT_QUEUE_BUSY_DROPS.load(Ordering::Relaxed)))?;
    writeln!(out,"pointer_abi: relative-v1\nps2_mouse_online: {}\nusb_mouse_online: {}\nps2_mouse_reports: {}\nusb_mouse_reports: {}\nmouse_queued: {}\nmouse_dropped: {}\nmouse_buttons: {:#x}",
        q.pointer.ps2_online(),q.pointer.usb_online(),q.pointer.ps2_reports,q.pointer.usb_reports,
        q.pointer.len(),q.pointer.drops,q.pointer.buttons())?;
    // xHCI poll publishes while holding the controller lock. Release input
    // locks before acquiring any USB diagnostics (no inverted lock order).
    drop(registry);drop(q);
    #[cfg(all(feature="hw-usb-hid",not(test),target_os="none"))]
    crate::arch::x86_64::xhci_keyboard::hid_diagnostics(out)?;
    Ok(())
}

pub const fn encode_keycode(keycode: KeyCode, ascii: Option<u8>) -> u16 {
    match keycode {
        KeyCode::Escape => 0x0001,
        KeyCode::Enter => 0x001c,
        KeyCode::Backspace => 0x000e,
        KeyCode::Tab => 0x000f,
        KeyCode::Char(_) => match ascii {
            Some(byte) => 0x0200 | byte as u16,
            None => 0x0200,
        },
        KeyCode::F(n) => 0x0300 | n as u16,
        KeyCode::Insert => 0x5200,
        KeyCode::Delete => 0x5300,
        KeyCode::Home => 0x4700,
        KeyCode::End => 0x4f00,
        KeyCode::PageUp => 0x4900,
        KeyCode::PageDown => 0x5100,
        KeyCode::ArrowUp => 0x4800,
        KeyCode::ArrowDown => 0x5000,
        KeyCode::ArrowLeft => 0x4b00,
        KeyCode::ArrowRight => 0x4d00,
        KeyCode::LeftShift => 0x002a,
        KeyCode::RightShift => 0x0036,
        KeyCode::LeftCtrl => 0x001d,
        KeyCode::RightCtrl => 0x011d,
        KeyCode::LeftAlt => 0x0038,
        KeyCode::RightAlt => 0x0138,
        KeyCode::CapsLock => 0x003a,
        KeyCode::VolumeUp => 0x0401,
        KeyCode::VolumeDown => 0x0402,
        KeyCode::Mute => 0x0403,
        KeyCode::BrightnessUp => 0x0404,
        KeyCode::BrightnessDown => 0x0405,
        KeyCode::Sleep => 0x0406,
        KeyCode::Meta => 0x0408,
        KeyCode::NumLock => 0x0045,
        KeyCode::ScrollLock => 0x0046,
        KeyCode::DisplaySwitch => 0x0407,
        KeyCode::Raw(code) => code,
    }
}

pub const fn device_kind_tag() -> u32 {
    MIRAGE_DEVICE_KIND_INPUT_CONTROLLER
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_event_converts_to_mirage_input_event() {
        let event = KeyboardEvent::new(
            KeyCode::Escape,
            KeyState::Pressed,
            KeyModifiers::empty(),
            None,
            InputRawSource::Ps2,
            1,
        );
        let abi = event.to_mirage_input_event();
        assert_eq!(abi.event_type, INPUT_EVENT_TYPE_KEYBOARD);
        assert_eq!(abi.code, 1);
        assert_eq!(abi.value, 1);
    }

    #[test]
    fn raw_identity_ignores_press_release_ascii_and_shift() {
        #[cfg(feature="hw-ps2-keyboard")]
        {
            let press = KeyboardEvent::new(KeyCode::Char(0), KeyState::Pressed,
                KeyModifiers { left_shift:true, ..KeyModifiers::empty() }, Some(b'A'), InputRawSource::Ps2, 0x1e);
            let mut release=press; release.state=KeyState::Released; release.ascii=None;
            assert_eq!(raw_key(press),0x261); assert_eq!(raw_key(release),0x261);
        }
        #[cfg(feature="hw-usb-hid")]
        {
            let press=crate::arch::x86_64::xhci_keyboard::hid_usage_to_event(0x04,KeyState::Pressed,KeyModifiers::empty()).unwrap();
            let release=crate::arch::x86_64::xhci_keyboard::hid_usage_to_event(0x04,KeyState::Released,KeyModifiers::empty()).unwrap();
            assert_eq!(raw_key(press),0x261); assert_eq!(raw_key(release),0x261);
            let space=crate::arch::x86_64::xhci_keyboard::hid_usage_to_event(0x2c,KeyState::Released,KeyModifiers::empty()).unwrap();
            assert_eq!(raw_key(space),0x220);
        }
    }

    #[test]
    fn terminal_sequence_navigation_and_control() {
        let e=KeyboardEvent::new(KeyCode::ArrowLeft,KeyState::Pressed,KeyModifiers::empty(),None,InputRawSource::Ps2,0x14b);
        let (bytes,n)=terminal_sequence(e);assert_eq!(&bytes[..n],b"\x1b[D");
        let e=KeyboardEvent::new(KeyCode::Char(0),KeyState::Pressed,KeyModifiers{ctrl:true,..KeyModifiers::empty()},Some(3),InputRawSource::Ps2,0x2e);
        let (bytes,n)=terminal_sequence(e);assert_eq!(&bytes[..n],&[3]);
        let e=KeyboardEvent::new(KeyCode::Char(0),KeyState::Pressed,KeyModifiers::empty(),None,InputRawSource::UsbHid,0x60);
        let (bytes,n)=terminal_sequence(e);assert_eq!(&bytes[..n],b"\x1b[A");
        assert_eq!(raw_key(e),0x638);
    }

    #[test]
    fn queue_overflow_drops_oldest() {
        let mut queue = InputQueue::new();
        for code in 0..(INPUT_QUEUE_CAPACITY + 1) {
            queue.push(KeyboardEvent::new(
                KeyCode::Raw(code as u16),
                KeyState::Pressed,
                KeyModifiers::empty(),
                None,
                InputRawSource::Unknown,
                code as u16,
            ));
        }
        assert_eq!(queue.dropped, 1);
        assert_eq!(queue.pop().unwrap().raw_code, 1);
    }
}
