//! Modular hardware-backed USB driver stack for early Mirage input.
//!
//! This file keeps the current x86_64 boot path no-heap and bounded while
//! splitting USB into kernel-registered modules: `xhci-host0`, `usb-core0`,
//! `usb-hid0`, and `usb-kbd0`.  The boundaries mirror the future supervised
//! driver-service ownership model and avoid the old fragile inline HID init path.

mod usb_bot;
mod topology;
#[path = "hid_relative.rs"]
mod hid_relative;
use hid_relative::{MouseLayout, MAX_REPORT_BYTES, parse_mouse_descriptor};
pub use usb_bot::{usb_storage_ready, USB_BOT_DRIVER};
#[cfg(feature="qfs-root-usb")]
pub use usb_bot::{configure_qfs_root, qfs_root_read_only, USB_QFS_ROOT_DRIVER};
use crate::kernel::device::{DeviceDriver, DeviceError, DeviceKind};
use crate::kernel::mmio::{map_mmio, MmioFlags, PhysAddr};
use crate::kernel::input::{
    copy_mirage_events, mark_source_online, publish_keyboard_event, InputRawSource, KeyCode,
    KeyModifiers, KeyState, KeyboardEvent,
};
use crate::subkernel::{DeviceSecurity, SecurityClass};
use mirage_platform::{
    PlatformDevice, PlatformLocation, PlatformRegistry, MAX_PLATFORM_DEVICE_EVENTS,
};

const PCI_CONFIG_ADDRESS: u16 = 0xcf8;
const PCI_CONFIG_DATA: u16 = 0xcfc;
static XHCI_PCI_ACCESS:crate::kernel::sync::IrqTicketLock<()>=crate::kernel::sync::IrqTicketLock::new(());
pub const PCI_CLASS_SERIAL_BUS: u8 = 0x0c;
pub const PCI_SUBCLASS_USB: u8 = 0x03;
pub const PCI_PROGIF_XHCI: u8 = 0x30;

const USBSTS_HCH: u32 = 1 << 0;
const USBSTS_EINT: u32 = 1 << 3;
const USBCMD_RUN: u32 = 1 << 0;
const USBCMD_RESET: u32 = 1 << 1;
const USBCMD_INTE: u32 = 1 << 2;
const PORTSC_CCS: u32 = 1 << 0;
const PORTSC_PED: u32 = 1 << 1;
const PORTSC_PR: u32 = 1 << 4;
const PORTSC_WPR: u32 = 1 << 31;
const PORTSC_PP: u32 = 1 << 9;
const PORTSC_PRC: u32 = 1 << 21;
const PORTSC_WRC: u32 = 1 << 19;
const PORT_REGISTER_STRIDE: usize = 0x10;
const PORT_REGISTER_BASE: usize = 0x400;
const WAIT_LIMIT: usize = 1_000_000;
// Bound the early device mapping; typical PCI xHCI BARs are 16–64 KiB.
const MAX_XHCI_BAR_BYTES: u64 = 16 * 1024 * 1024;
// Command and control completion latency is hardware-dependent, unlike
// a CPU-speed-dependent polling cap. MFINDEX ticks at 8 kHz;
// retain a spin ceiling for a halted controller whose clock cannot advance.
const CONTROL_POLL_LIMIT:usize=16_000_000;
const CONTROL_TIMEOUT_FRAMES:u32=4000; // 500 ms, shorter than MFINDEX wrap
fn control_deadline_elapsed(first:u32,now:u32)->bool{
    now.wrapping_sub(first)&0x3fff>=CONTROL_TIMEOUT_FRAMES
}
fn background_event(typ:u32)->bool{matches!(typ,34|38|39)}
const MAX_USB_DEVICES: usize = 32;
const MAX_ROOT_PORTS: usize = 32;
const XHCI_EVENT_TRBS: usize = 256;
const MAX_HID_DEVICES: usize = 4;
// Bank zero belongs to the selected storage/primary controller. Peers own
// permanent, disjoint banks; never switch a live controller onto another bank.
pub(crate) const MAX_XHCI_CONTROLLERS: usize = 4;
const MAX_STORAGE_DEVICES: usize = MAX_USB_DEVICES;
const XHCI_PAGE_SIZE: usize = crate::kernel::memory::PAGE_SIZE;
const XHCI_MAX_SCRATCHPADS: usize = 1024;

const XHCI_MODULE: usize = 0;
const USB_CORE_MODULE: usize = 1;
const USB_HID_MODULE: usize = 2;
const USB_KBD_MODULE: usize = 3;
const DRIVER_MODULE_CAPACITY: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverCategory {
    Bus,
    HostController,
    UsbClass,
    Input,
    Storage,
    Network,
    Display,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverStatus {
    Registered,
    Matched,
    ProbeAttempted,
    Started,
    Initialized,
    Online,
    Pending,
    Skipped,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleInitStatus {
    Online,
    Ok,
    Pending(&'static str),
    Skipped(&'static str),
    Failed(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriverModuleDescriptor {
    pub name: &'static str,
    pub category: DriverCategory,
    pub phase: crate::kernel::boot_phase::BootPhase,
    pub required: bool,
    pub dependencies: &'static [crate::kernel::boot_phase::BootPhase],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverError {
    DmaAllocationFailed,
    DependencySkipped(&'static str),
    DependencyFailed(&'static str),
    NoController,
    NoDevice,
    NoConnectedPorts,
    PortResetTimeout,
    AddressDeviceFailed,
    DescriptorReadFailed,
    NoHid,
    NoKeyboard,
    InvalidMmio(&'static str),
    Timeout(&'static str),
    DescriptorMalformed,
    EndpointSetupFailed,
}

impl DriverError {
    const fn message(self) -> &'static str {
        match self {
            Self::DmaAllocationFailed => "DMA allocation failed",
            Self::DependencySkipped(name) => name,
            Self::DependencyFailed(name) => name,
            Self::NoController => "no xHCI controller",
            Self::NoDevice => "no USB devices",
            Self::NoConnectedPorts => "no connected USB ports",
            Self::PortResetTimeout => "port reset timeout",
            Self::AddressDeviceFailed => "address-device failure",
            Self::DescriptorReadFailed => "descriptor read failure",
            Self::NoHid => "no HID devices",
            Self::NoKeyboard => "no HID boot keyboard",
            Self::InvalidMmio(stage) => stage,
            Self::Timeout(stage) => stage,
            Self::DescriptorMalformed => "descriptor malformed",
            Self::EndpointSetupFailed => "endpoint setup failed",
        }
    }
}

pub trait DriverModule {
    fn descriptor(&self) -> DriverModuleDescriptor;
    fn preflight_skip(&self) -> Option<&'static str> {
        None
    }

    fn init(&self) -> Result<(), DriverError>;
    fn start(&self) -> Result<(), DriverError>;
    fn stop(&self) -> Result<(), DriverError>;
    fn poll(&self);
    fn status(&self) -> DriverStatus;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriverRegistry {
    modules: [Option<DriverModuleDescriptor>; DRIVER_MODULE_CAPACITY],
    statuses: [DriverStatus; DRIVER_MODULE_CAPACITY],
}

impl DriverRegistry {
    pub const fn new() -> Self {
        Self {
            modules: [None; DRIVER_MODULE_CAPACITY],
            statuses: [DriverStatus::Registered; DRIVER_MODULE_CAPACITY],
        }
    }

    fn register(&mut self, slot: usize, descriptor: DriverModuleDescriptor) {
        if slot < DRIVER_MODULE_CAPACITY {
            self.modules[slot] = Some(descriptor);
            self.statuses[slot] = DriverStatus::Registered;
        }
    }

    fn set_status(&mut self, slot: usize, status: DriverStatus) {
        if slot < DRIVER_MODULE_CAPACITY {
            self.statuses[slot] = status;
        }
    }

    const fn status(&self, slot: usize) -> DriverStatus {
        self.statuses[slot]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsbSpeed { Unknown, Low, Full, High, Super }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PortProtocol { major:u8, slot_type:u8, speeds:[UsbSpeed;16] }
impl PortProtocol {
    const fn empty()->Self {Self{major:0,slot_type:0,speeds:[UsbSpeed::Unknown;16]}}
    fn speed(self,id:u8)->UsbSpeed {
        if self.major==0 { return standard_speed(id); }
        self.speeds.get(id as usize).copied().unwrap_or(UsbSpeed::Unknown)
    }
}
fn standard_speed(id:u8)->UsbSpeed {
    match id {1=>UsbSpeed::Full,2=>UsbSpeed::Low,3=>UsbSpeed::High,4|5=>UsbSpeed::Super,_=>UsbSpeed::Unknown}
}
fn protocol_speed(major:u8,psi:u32)->UsbSpeed {
    let rate=((psi>>16) as u64)*[1,1000,1_000_000,1_000_000_000][((psi>>4)&3) as usize];
    match (major,rate) {
        (2,1_500_000)=>UsbSpeed::Low,(2,12_000_000)=>UsbSpeed::Full,(2,480_000_000)=>UsbSpeed::High,
        (3,r) if r>=5_000_000_000=>UsbSpeed::Super,_=>UsbSpeed::Unknown,
    }
}
// Parse the xHCI extended capability linked list with BAR bounds and a
// forward-only walk. Read callback keeps the parser host-testable.
fn extended_capabilities(
    bar_len:usize,first:usize,ports:usize,mut read:impl FnMut(usize)->u32,
)->Result<([PortProtocol;MAX_ROOT_PORTS],Option<usize>),UsbKbdError> {
    let mut out=[PortProtocol::empty();MAX_ROOT_PORTS];
    let mut legacy=None;
    let invalid=UsbKbdError::InvalidMmio("invalid xHCI extended capability range");
    let mut offset=first;
    for _ in 0..256 {
        if offset==0 {return Ok((out,legacy));}
        if offset<0x20 || offset%4!=0 || offset.checked_add(4).is_none_or(|e|e>bar_len) {return Err(invalid);}
        let h=read(offset);
        let next=((h>>8)&255) as usize*4;
        let limit=if next==0 {bar_len}else{offset.checked_add(next).filter(|&e|e<=bar_len).ok_or(invalid)?};
        match h&255 {
            1=>{
                if offset+8>limit || legacy.replace(offset).is_some() {return Err(invalid);}
            }
            2=>{
                if offset+16>limit {return Err(invalid);}
                let major=(h>>24) as u8;
                let range=read(offset+8);
                let port_first=(range&255) as usize;
                let count=((range>>8)&255) as usize;
                let psi_count=(range>>28) as usize;
                if offset+16+psi_count*4>limit {return Err(invalid);}
                // QEMU exposes both Supported Protocol capabilities even
                // when one generation has no ports (p2=0 or p3=0). An empty
                // range owns no ports; validate nonempty ranges as before.
                if read(offset+4)==0x20425355 && matches!(major,2|3) && count!=0 {
                    if port_first==0 || port_first+count-1>ports ||
                        port_first+count-1>MAX_ROOT_PORTS {return Err(invalid);}
                    let mut protocol=PortProtocol{major,slot_type:(read(offset+12)&31) as u8,speeds:[UsbSpeed::Unknown;16]};
                    if psi_count==0 {
                        for id in 1..=5 {
                            let class=standard_speed(id);
                            if (major==2 && matches!(class,UsbSpeed::Low|UsbSpeed::Full|UsbSpeed::High)) ||
                                (major==3 && class==UsbSpeed::Super) {protocol.speeds[id as usize]=class;}
                        }
                    }
                    for i in 0..psi_count {
                        let psi=read(offset+16+i*4);
                        let id=(psi&15) as usize;
                        if id==0 {return Err(invalid);}
                        let speed=protocol_speed(major,psi);
                        // Asymmetric RX/TX PSI entries may describe the same ID.
                        if speed!=UsbSpeed::Unknown {protocol.speeds[id]=speed;}
                    }
                    for port in &mut out[port_first-1..port_first-1+count] {
                        if port.major!=0 {return Err(invalid);}
                        *port=protocol;
                    }
                }
            }
            _=>{}
        }
        offset=if next==0 {0}else{limit};
    }
    Err(invalid)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct XhciController {
    bank: usize,
    function: PciFunction,
    mmio_base: usize,
    bar_len:usize,
    cap: usize,
    op: usize,
    runtime: usize,
    doorbells: usize,
    max_ports: u8,
    max_slots: u8,
    protocols: [PortProtocol;MAX_ROOT_PORTS],
    context_size: u16,
    command_index: usize,
    command_cycle: bool,
    // A missing/mismatched completion makes the command ring unsafe to reuse.
    command_failed: bool,
    last_command_stage:&'static str,
    last_command_error:Option<UsbKbdError>,
    last_command_code:u8,
    last_event_control:u32,
    last_event_status:u32,
    last_event_pointer:u64,
    expected_command_pointer:u64,
    event_cycle: bool,
    event_index: usize,
    runtime_events: bool,
    deferred: [Option<(u64,u64)>; MAX_HID_DEVICES * 2],
    attempted: u8,
    ep0_failed: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UsbDeviceRecord {
    id: u8,
    slot_id: u8,
    port: u8,
    parent_slot:u8,
    hub_port:u8,
    active:bool,
    class:u8,
    hub_interface:Option<UsbInterfaceDescriptor>,
    vendor_id:u16,
    product_id:u16,
    endpoint_count: u8,
    port_speed: u8,
    speed_class: UsbSpeed,
    hid_interface_number: u8,
    interrupt_in_endpoint: u8,
    interrupt_in_max_packet_size: u16,
    interrupt_in_interval: u8,
    interrupt_in_max_burst:Option<u8>,
    interrupt_in_bytes_per_interval:Option<u16>,
    configuration_value: u8,
    is_hid_boot_keyboard_candidate: bool,
    mouse_interface: Option<UsbInterfaceDescriptor>,
    mouse_interrupt_in: Option<UsbEndpointDescriptor>,
    report_hids: [Option<ReportHidCandidate>; MAX_HID_DEVICES],
    storage_interface_number: u8,
    bulk_in_endpoint: u8,
    bulk_in_max_packet_size: u16,
    bulk_in_max_burst: Option<u8>,
    bulk_out_endpoint: u8,
    bulk_out_max_packet_size: u16,
    bulk_out_max_burst: Option<u8>,
    is_mass_storage_bot_candidate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HidDeviceRecord {
    device_id: u8,
    dma_index: usize,
    port: u8,
    slot_id: u8,
    interface_number: u8,
    interrupt_in_endpoint: u8,
    max_packet_size: u16,
    interval: u8,
    speed_class:UsbSpeed,
    max_burst:Option<u8>,
    bytes_per_interval:Option<u16>,
    configuration_value: u8,
    polling_live: bool,
    previous_report: HidBootKeyboardReport,
    keyboard_locks: u8,
    boot_keyboard: bool,
    report_descriptor_len: u16, // nonzero for report-protocol candidates
    mouse_layout: Option<MouseLayout>,
    reports_seen: u64,
    reports_ignored: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UsbStorageDeviceRecord {
    device_id: u8,
    slot_id: u8,
    interface_number: u8,
    bulk_in_endpoint: u8,
    bulk_in_max_packet_size: u16,
    bulk_out_endpoint: u8,
    bulk_out_max_packet_size: u16,
    configuration_value: u8,
    bot_ready: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UsbDriverStackState {
    registry: DriverRegistry,
    xhci: Option<XhciController>,
    devices: [Option<UsbDeviceRecord>; MAX_USB_DEVICES],
    hids: [Option<HidDeviceRecord>; MAX_HID_DEVICES],
    storage_devices: [Option<UsbStorageDeviceRecord>; MAX_STORAGE_DEVICES],
    keyboard_online: bool,
    topology:topology::Topology,
}

impl UsbDriverStackState {
    pub const fn new() -> Self {
        Self {
            registry: DriverRegistry::new(),
            xhci: None,
            devices: [None; MAX_USB_DEVICES],
            hids: [None; MAX_HID_DEVICES],
            storage_devices: [None; MAX_STORAGE_DEVICES],
            keyboard_online: false,
            topology:topology::Topology::new(),
        }
    }

    fn clear_runtime(&mut self) {
        self.xhci = None;
        self.devices = [None; MAX_USB_DEVICES];
        for hid in self.hids.iter().flatten() {
            if !hid.boot_keyboard {crate::kernel::input::mark_pointer_online(hid.dma_index+1,false);}
        }
        self.hids = [None; MAX_HID_DEVICES];
        self.storage_devices = [None; MAX_STORAGE_DEVICES];
        self.keyboard_online = false;
        self.topology=topology::Topology::new();
    }

    fn add_device(&mut self, record: UsbDeviceRecord) -> bool {
        let mut index = 0usize;
        while index < self.devices.len() {
            if self.devices[index].is_none() {
                self.devices[index] = Some(record);
                return true;
            }
            index += 1;
        }
        false
    }

    fn add_hid(&mut self, record: HidDeviceRecord) -> bool {
        let mut index = 0usize;
        while index < self.hids.len() {
            if self.hids[index].is_none() {
                self.hids[index] = Some(record);
                return true;
            }
            index += 1;
        }
        false
    }

    fn add_storage(&mut self, record: UsbStorageDeviceRecord) -> bool {
        let mut index = 0usize;
        while index < self.storage_devices.len() {
            if self.storage_devices[index].is_none() {
                self.storage_devices[index] = Some(record);
                return true;
            }
            index += 1;
        }
        false
    }

    fn hid_count(&self) -> usize {
        let mut count = 0usize;
        let mut index = 0usize;
        while index < self.hids.len() {
            if self.hids[index].is_some() {
                count += 1;
            }
            index += 1;
        }
        count
    }

    fn has_boot_keyboard(&self) -> bool {
        let mut index = 0usize;
        while index < self.hids.len() {
            if let Some(record) = self.hids[index] {
                if record.boot_keyboard {
                    return true;
                }
            }
            index += 1;
        }
        false
    }

    fn has_live_boot_keyboard_polling(&self) -> bool {
        let mut index = 0usize;
        while index < self.hids.len() {
            if let Some(record) = self.hids[index] {
                if record.boot_keyboard && record.polling_live {
                    return true;
                }
            }
            index += 1;
        }
        false
    }
}

static USB_DRIVER_STACK: crate::kernel::sync::SpinLock<UsbDriverStackState> =
    crate::kernel::sync::SpinLock::new(UsbDriverStackState::new());

struct XhciHostModule;
struct UsbCoreModule;
struct UsbHidModule;
struct UsbKeyboardModule;

const XHCI_DEPS: &[crate::kernel::boot_phase::BootPhase] = &[];
const USB_CORE_DEPS: &[crate::kernel::boot_phase::BootPhase] =
    &[crate::kernel::boot_phase::BootPhase::Xhci];
const USB_HID_DEPS: &[crate::kernel::boot_phase::BootPhase] =
    &[crate::kernel::boot_phase::BootPhase::UsbCore];
const USB_KBD_DEPS: &[crate::kernel::boot_phase::BootPhase] =
    &[crate::kernel::boot_phase::BootPhase::UsbHid];

static XHCI_HOST_MODULE_INSTANCE: XhciHostModule = XhciHostModule;
static USB_CORE_MODULE_INSTANCE: UsbCoreModule = UsbCoreModule;
static USB_HID_MODULE_INSTANCE: UsbHidModule = UsbHidModule;
static USB_KEYBOARD_MODULE_INSTANCE: UsbKeyboardModule = UsbKeyboardModule;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbStackBootStatus {
    pub xhci: DriverStatus,
    pub core: DriverStatus,
    pub hid: DriverStatus,
    pub keyboard: XhciKeyboardStatus,
}

impl DriverModule for XhciHostModule {
    fn descriptor(&self) -> DriverModuleDescriptor {
        DriverModuleDescriptor {
            name: "xhci-host0",
            category: DriverCategory::HostController,
            dependencies: XHCI_DEPS,
            phase: crate::kernel::boot_phase::BootPhase::Xhci,
            required: false,
        }
    }

    fn preflight_skip(&self) -> Option<&'static str> {
        if selected_xhci_function().is_none() {
            Some("no xHCI controller")
        } else {
            None
        }
    }

    fn init(&self) -> Result<(), DriverError> {
        let Some(function) = selected_xhci_function() else {
            crate::kprintln!("[xhci] skipped: no xHCI controller");
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(XHCI_MODULE, DriverStatus::Skipped);
            return Err(DriverError::NoController);
        };

        crate::kprintln!(
            "[xhci] device matched: pci {}:{}.{}",
            function.bus,
            function.device,
            function.function
        );
        USB_DRIVER_STACK
            .lock()
            .registry
            .set_status(XHCI_MODULE, DriverStatus::Matched);
        crate::boot_trace_substep!("[xhci 01]", "PCI function selected; validate BAR0");
        let Some(bar0) = selected_xhci_mmio_bar().or_else(|| pci_mmio_bar_base(function, 0x10))
        else {
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(XHCI_MODULE, DriverStatus::Failed);
            return Err(DriverError::InvalidMmio("MMIO BAR discovery failed"));
        };
        // BARs are not RAM. Limine's HHDM need not cover PCI MMIO on
        // physical hardware; explicitly install supervisor-only UC mappings.
        let bar_len = probe_xhci_bar_extent(function, bar0)?;
        crate::boot_trace_substep!("[xhci 02]", "BAR0 extent validated; map device MMIO");
        let region = map_mmio(PhysAddr(bar0), bar_len, MmioFlags::DEVICE)
            .map_err(|_| DriverError::InvalidMmio("xHCI BAR0 mapping failed"))?;
        let mmio = region.virt.0 as usize;
        crate::boot_trace_substep!("[xhci 03]", "MMIO mapped; enable PCI decoding");
        enable_pci_command(function);
        crate::kprintln!("[xhci] probe attempted: mmio base {:#x}, len {:#x}, virtual {:#x}", bar0, bar_len, mmio);
        USB_DRIVER_STACK
            .lock()
            .registry
            .set_status(XHCI_MODULE, DriverStatus::ProbeAttempted);

        let controller = unsafe { bring_up_xhci(mmio as *mut u8, function, bar0 as usize, bar_len, 0) }
            .map_err(|error| match error {
                UsbKbdError::DmaAllocationFailed => {
                    crate::kprintln!("AMD XHCI RINGS [FAILED: DMA allocation failed]");
                    DriverError::DmaAllocationFailed
                }
                UsbKbdError::InvalidMmio(stage) => DriverError::InvalidMmio(stage),
                UsbKbdError::Timeout(stage) => DriverError::Timeout(stage),
            })?;

        {
            let mut stack = USB_DRIVER_STACK.lock();
            stack.xhci = Some(controller);
            stack
                .registry
                .set_status(XHCI_MODULE, DriverStatus::Started);
        }
        crate::kprintln!(
            "[xhci] ports={} slots={} context_size={}",
            controller.max_ports,
            controller.max_slots,
            controller.context_size
        );
        Ok(())
    }

    fn start(&self) -> Result<(), DriverError> {
        if USB_DRIVER_STACK.lock().xhci.is_none() {
            return Err(DriverError::NoController);
        }
        let mut stack = USB_DRIVER_STACK.lock();
        let Some(mut controller) = stack.xhci else {
            return Err(DriverError::NoController);
        };
        drop(stack);
        crate::boot_trace_substep!("[xhci 09]", "test command/event ring with No-Op");
        let result=unsafe { submit_noop_command_and_wait(&mut controller) };
        USB_DRIVER_STACK.lock().xhci=Some(controller);
        result.map_err(|error| match error {
            UsbKbdError::DmaAllocationFailed => DriverError::DmaAllocationFailed,
            UsbKbdError::InvalidMmio(stage) => DriverError::InvalidMmio(stage),
            UsbKbdError::Timeout(stage) => DriverError::Timeout(stage),
        })?;
        let mut stack = USB_DRIVER_STACK.lock();
        stack.xhci = Some(controller);
        stack.registry.set_status(XHCI_MODULE, DriverStatus::Online);
        crate::kprintln!("[xhci] online: command/event rings ok; irq mode: polling");
        Ok(())
    }

    fn stop(&self) -> Result<(), DriverError> {
        USB_DRIVER_STACK
            .lock()
            .registry
            .set_status(XHCI_MODULE, DriverStatus::Skipped);
        Ok(())
    }

    fn poll(&self) {}

    fn status(&self) -> DriverStatus {
        USB_DRIVER_STACK.lock().registry.status(XHCI_MODULE)
    }
}

impl DriverModule for UsbCoreModule {
    fn descriptor(&self) -> DriverModuleDescriptor {
        DriverModuleDescriptor {
            name: "usb-core0",
            category: DriverCategory::Bus,
            dependencies: USB_CORE_DEPS,
            phase: crate::kernel::boot_phase::BootPhase::UsbCore,
            required: false,
        }
    }

    fn init(&self) -> Result<(), DriverError> {
        if XHCI_HOST_MODULE_INSTANCE.status() == DriverStatus::Skipped {
            crate::kprintln!("[usb] skipped: dependency xhci-host0 skipped");
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Skipped);
            return Err(DriverError::DependencySkipped("xhci-host0 skipped"));
        }
        if XHCI_HOST_MODULE_INSTANCE.status() == DriverStatus::Failed {
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Failed);
            return Err(DriverError::DependencyFailed("xhci-host0 failed"));
        }
        if XHCI_HOST_MODULE_INSTANCE.status() != DriverStatus::Online {
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Skipped);
            return Err(DriverError::DependencySkipped("xhci-host0 not online"));
        }
        let controller = match USB_DRIVER_STACK.lock().xhci {
            Some(controller) => controller,
            None => {
                USB_DRIVER_STACK
                    .lock()
                    .registry
                    .set_status(USB_CORE_MODULE, DriverStatus::Skipped);
                return Err(DriverError::DependencySkipped("xhci-host0 unavailable"));
            }
        };

        unsafe { validate_root_hub_register_access(controller) }.map_err(|error| match error {
            UsbKbdError::DmaAllocationFailed => DriverError::DmaAllocationFailed,
            UsbKbdError::InvalidMmio(stage) => DriverError::InvalidMmio(stage),
            UsbKbdError::Timeout(stage) => DriverError::Timeout(stage),
        })?;
        crate::kprintln!(
            "[usb] root hub registers validated; ports={}",
            controller.max_ports
        );
        USB_DRIVER_STACK
            .lock()
            .registry
            .set_status(USB_CORE_MODULE, DriverStatus::Initialized);
        Ok(())
    }

    fn start(&self) -> Result<(), DriverError> {
        if XHCI_HOST_MODULE_INSTANCE.status() != DriverStatus::Online {
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Skipped);
            return Err(DriverError::DependencySkipped("xhci-host0 not online"));
        }
        if self.status() != DriverStatus::Initialized {
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Skipped);
            return Err(DriverError::DependencySkipped(
                "usb-core0 root hub registers not validated",
            ));
        }

        let mut stack = USB_DRIVER_STACK.lock();
        let Some(mut controller) = stack.xhci else {
            stack
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Skipped);
            return Err(DriverError::DependencySkipped("xhci-host0 unavailable"));
        };
        drop(stack);

        crate::boot_trace_substep!("[xhci 10]", "scan root ports");
        crate::kprintln!("[usb] port scan: {} ports", controller.max_ports);
        let mut connected = 0usize;
        let mut reset = 0usize;
        let mut enumerated = 0usize;
        // Never recycle the DMA context of a failed-but-still-enabled slot.
        let mut attempted = 0usize;
        let mut saw_address_failure = false;
        let mut saw_descriptor_failure = false;
        let mut port = 0u8;
        while port < controller.max_ports && attempted < MAX_USB_DEVICES && !controller.command_failed {
            match unsafe { port_connected(controller, port) } {
                Ok(true) => {
                    connected += 1;
                    crate::kprintln!("[usb] connected port {}", port + 1);
                    if let Err(error) = unsafe { reset_connected_port(controller, port) } {
                        crate::boot_trace_substep!("[usb scan]", "port reset failed; continue to other ports");
                        crate::kprintln!("[usb] port {} reset failed: {}", port + 1, error.message());
                        saw_address_failure = true;
                        port += 1;
                        continue;
                    }
                    reset += 1;
                    crate::kprintln!("[usb] port {} reset complete", port + 1);
                    attempted += 1;
                    controller.attempted=attempted as u8;
                    let device_id = attempted as u8;
                    match unsafe { enumerate_usb_device(&mut controller, device_id, port) } {
                        Ok(record) => {
                            crate::kprintln!(
                                "[usb] device {} descriptor enumeration succeeded",
                                device_id
                            );
                            if USB_DRIVER_STACK.lock().add_device(record) {
                                enumerated += 1;
                            }
                        }
                        Err(UsbEnumerationError::AddressDeviceFailed) => {
                            crate::boot_trace_substep!("[usb scan]", "address device failed");
                            saw_address_failure = true;
                            crate::kprintln!(
                                "USB DEVICE {} [FAILED: address-device failure]",
                                device_id
                            );
                        }
                        Err(UsbEnumerationError::DescriptorReadFailed) => {
                            crate::boot_trace_substep!("[usb scan]", "descriptor read failed");
                            saw_descriptor_failure = true;
                            crate::kprintln!(
                                "USB DEVICE {} [FAILED: descriptor read failure]",
                                device_id
                            );
                        }
                        Err(UsbEnumerationError::EndpointSetupFailed) => {
                            crate::boot_trace_substep!("[usb scan]", "device endpoint setup failed");
                            saw_descriptor_failure = true;
                            crate::kprintln!(
                                "USB DEVICE {} [FAILED: endpoint setup failed before descriptor completion]",
                                device_id
                            );
                        }
                    }
                }
                Ok(false) => {}
                Err(error) => {
                    USB_DRIVER_STACK
                        .lock()
                        .registry
                        .set_status(USB_CORE_MODULE, DriverStatus::Failed);
                    return Err(match error {
                        UsbKbdError::DmaAllocationFailed => DriverError::DmaAllocationFailed,
                        UsbKbdError::InvalidMmio(stage) => DriverError::InvalidMmio(stage),
                        UsbKbdError::Timeout(stage) => DriverError::Timeout(stage),
                    });
                }
            }
            port += 1;
        }
        crate::kprintln!(
            "[usb] port scan completed: connected={} reset={} enumerated={}",
            connected,
            reset,
            enumerated
        );

        let mut stack = USB_DRIVER_STACK.lock();
        stack.xhci = Some(controller);
        if enumerated > 0 {
            stack
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Online);
            crate::kprintln!("[usb] online: successful descriptor enumeration");
            Ok(())
        } else if connected == 0 {
            stack
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Skipped);
            crate::kprintln!("[usb] skipped: no connected ports");
            Err(DriverError::NoConnectedPorts)
        } else if saw_address_failure {
            stack
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Failed);
            Err(DriverError::AddressDeviceFailed)
        } else if saw_descriptor_failure {
            stack
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Failed);
            Err(DriverError::DescriptorReadFailed)
        } else {
            stack
                .registry
                .set_status(USB_CORE_MODULE, DriverStatus::Failed);
            Err(DriverError::NoDevice)
        }
    }

    fn stop(&self) -> Result<(), DriverError> {
        USB_DRIVER_STACK
            .lock()
            .registry
            .set_status(USB_CORE_MODULE, DriverStatus::Skipped);
        Ok(())
    }

    fn poll(&self) {}

    fn status(&self) -> DriverStatus {
        USB_DRIVER_STACK.lock().registry.status(USB_CORE_MODULE)
    }
}

impl DriverModule for UsbHidModule {
    fn descriptor(&self) -> DriverModuleDescriptor {
        DriverModuleDescriptor {
            name: "usb-hid0",
            category: DriverCategory::UsbClass,
            dependencies: USB_HID_DEPS,
            phase: crate::kernel::boot_phase::BootPhase::UsbHid,
            required: false,
        }
    }

    fn init(&self) -> Result<(), DriverError> {
        if USB_CORE_MODULE_INSTANCE.status() != DriverStatus::Online
            && USB_CORE_MODULE_INSTANCE.status() != DriverStatus::Initialized
        {
            crate::kprintln!("[usb] HID skipped: dependency usb-core0 not active");
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_HID_MODULE, DriverStatus::Skipped);
            return Err(DriverError::DependencySkipped("usb-core0 skipped"));
        }

        let devices = USB_DRIVER_STACK.lock().devices;
        let mut claimed = 0usize;
        // Preserve boot keyboard/mouse admission priority; generic HID report
        // interfaces are admitted only after their report descriptor proves
        // the presence of a relative pointer.
        for kind in 0..3 {
            for device in devices.iter().flatten() {
                let mut candidates=[None;MAX_HID_DEVICES];
                match kind {
                    0 if device.is_hid_boot_keyboard_candidate => {
                        candidates[0]=Some((device.hid_interface_number,UsbEndpointDescriptor{
                            address:device.interrupt_in_endpoint,attributes:3,
                            max_packet_size:device.interrupt_in_max_packet_size,
                            interval:device.interrupt_in_interval,max_burst:device.interrupt_in_max_burst,
                            bytes_per_interval:device.interrupt_in_bytes_per_interval,
                        },0));
                    },
                    1 => {
                        if let (Some(iface),Some(ep))=(device.mouse_interface,device.mouse_interrupt_in){
                            candidates[0]=Some((iface.number,ep,0));
                        }
                    },
                    2 => {
                        for (i,candidate) in device.report_hids.iter().enumerate(){
                            if let Some(candidate)=candidate{
                                if let Some(ep)=candidate.endpoint{
                                    if candidate.descriptor_len!=0{
                                        candidates[i]=Some((candidate.interface.number,ep,candidate.descriptor_len));
                                    }
                                }
                            }
                        }
                    },
                    _=>{},
                }
                for (iface,ep,descriptor_len) in candidates.into_iter().flatten(){
                    if claimed==MAX_HID_DEVICES{break;}
                    let duplicate=USB_DRIVER_STACK.lock().hids.iter().flatten().any(|h|
                        h.slot_id==device.slot_id && (h.interrupt_in_endpoint==ep.address || h.interface_number==iface));
                    if duplicate{continue;}
                    let hid=HidDeviceRecord{
                        device_id:device.id,dma_index:claimed,port:device.port,slot_id:device.slot_id,
                        interface_number:iface,interrupt_in_endpoint:ep.address,max_packet_size:ep.max_packet_size,
                        interval:ep.interval,speed_class:device.speed_class,max_burst:ep.max_burst,
                        bytes_per_interval:ep.bytes_per_interval,configuration_value:device.configuration_value,
                        polling_live:false,previous_report:HidBootKeyboardReport::default(),keyboard_locks:0,
                        boot_keyboard:kind==0,report_descriptor_len:descriptor_len,mouse_layout:None,
                        reports_seen:0,reports_ignored:0,
                    };
                    if USB_DRIVER_STACK.lock().add_hid(hid){
                        crate::kprintln!("[usb] HID {} candidate slot={} iface={}",match kind{0=>"boot keyboard",1=>"boot mouse",_=>"report"},device.slot_id,iface);
                        claimed+=1;
                    }
                }
            }
        }

        if claimed == 0 {
            detect_usb_mass_storage_after_descriptor_enumeration();
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_HID_MODULE, DriverStatus::Skipped);
            return Err(DriverError::NoHid);
        }
        detect_usb_mass_storage_after_descriptor_enumeration();

        USB_DRIVER_STACK
            .lock()
            .registry
            .set_status(USB_HID_MODULE, DriverStatus::Initialized);
        Ok(())
    }

    fn start(&self) -> Result<(), DriverError> {
        if USB_DRIVER_STACK.lock().hid_count() == 0 {
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_HID_MODULE, DriverStatus::Skipped);
            return Err(DriverError::NoHid);
        }
        USB_DRIVER_STACK
            .lock()
            .registry
            .set_status(USB_HID_MODULE, DriverStatus::Online);
        Ok(())
    }

    fn stop(&self) -> Result<(), DriverError> {
        USB_DRIVER_STACK
            .lock()
            .registry
            .set_status(USB_HID_MODULE, DriverStatus::Skipped);
        Ok(())
    }

    fn poll(&self) {}

    fn status(&self) -> DriverStatus {
        USB_DRIVER_STACK.lock().registry.status(USB_HID_MODULE)
    }
}

fn detect_usb_mass_storage_after_descriptor_enumeration() {
    let devices = USB_DRIVER_STACK.lock().devices;
    let mut index = 0usize;
    while index < devices.len() {
        if let Some(device) = devices[index] {
            if device.is_mass_storage_bot_candidate {
                let record = UsbStorageDeviceRecord {
                    device_id: device.id,
                    slot_id: device.slot_id,
                    interface_number: device.storage_interface_number,
                    bulk_in_endpoint: device.bulk_in_endpoint,
                    bulk_in_max_packet_size: device.bulk_in_max_packet_size,
                    bulk_out_endpoint: device.bulk_out_endpoint,
                    bulk_out_max_packet_size: device.bulk_out_max_packet_size,
                    configuration_value: device.configuration_value,
                    bot_ready: false,
                };
                if USB_DRIVER_STACK.lock().add_storage(record) {
                    crate::kprintln!(
                        "USB STORAGE [DETECTED] device={} slot={} iface={} cfg={} bot_ready={} bulk-in=0x{:02x}/{} bulk-out=0x{:02x}/{}",
                        record.device_id,
                        record.slot_id,
                        record.interface_number,
                        record.configuration_value,
                        record.bot_ready,
                        record.bulk_in_endpoint,
                        record.bulk_in_max_packet_size,
                        record.bulk_out_endpoint,
                        record.bulk_out_max_packet_size
                    );
                    crate::kprintln!("USB STORAGE [PENDING: BOT probe]");
                }
            }
        }
        index += 1;
    }
}

impl DriverModule for UsbKeyboardModule {
    fn descriptor(&self) -> DriverModuleDescriptor {
        DriverModuleDescriptor {
            name: "usb-kbd0",
            category: DriverCategory::Input,
            dependencies: USB_KBD_DEPS,
            phase: crate::kernel::boot_phase::BootPhase::UsbKeyboard,
            required: false,
        }
    }

    fn init(&self) -> Result<(), DriverError> {
        if USB_HID_MODULE_INSTANCE.status() != DriverStatus::Online
            && USB_HID_MODULE_INSTANCE.status() != DriverStatus::Initialized
        {
            crate::kprintln!("[usbkbd] skipped: dependency usb-hid0 not active");
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_KBD_MODULE, DriverStatus::Skipped);
            return Err(DriverError::DependencySkipped("usb-hid0 skipped"));
        }
        if USB_DRIVER_STACK.lock().hid_count()==0 {
            USB_DRIVER_STACK.lock().registry.set_status(USB_KBD_MODULE,DriverStatus::Skipped);
            return Err(DriverError::NoKeyboard);
        }
        let mut stack = USB_DRIVER_STACK.lock();
        let Some(mut controller) = stack.xhci else {
            stack
                .registry
                .set_status(USB_KBD_MODULE, DriverStatus::Failed);
            return Err(DriverError::NoController);
        };
        let mut hids = stack.hids;
        drop(stack);

        // Do not prime any HID transfer until every endpoint setup has
        // finished: synchronous EP0/command waits must not consume live
        // interrupt completions. A single broken keyboard is optional.
        let mut configured_slots=[false;MAX_HID_DEVICES];
        let mut configured_devices=[false;MAX_USB_DEVICES];
        let mut blocked_devices=[false;MAX_USB_DEVICES];
        for index in 0..hids.len(){
            if controller.command_failed {break;}
            if let Some(mut hid)=hids[index] {
                let device_index=usize::from(hid.device_id-1);
                if blocked_devices[device_index]{continue;}
                if !configured_devices[device_index]{
                    match unsafe{ep0_control_no_data(&mut controller,hid.device_id,hid.slot_id,
                        0,9,u16::from(hid.configuration_value),0,"USB Set Configuration")}{
                        Ok(())=>configured_devices[device_index]=true,
                        Err(error)=>{
                            blocked_devices[device_index]=true;
                            crate::kprintln!("[usb] slot={} configuration failed: {}",hid.slot_id,error.message());
                            continue;
                        }
                    }
                }
                match unsafe{configure_hid_endpoint(&mut controller,&mut hid)}{
                    Ok(true)=>{configured_slots[index]=true;hids[index]=Some(hid);}
                    Ok(false)=>{
                        // Descriptor parsed without a supported relative mouse.
                        crate::kprintln!("[usb] slot={} iface={} no supported relative mouse",hid.slot_id,hid.interface_number);
                        hids[index]=Some(hid);
                    }
                    Err(error)=>{
                        // A failed EP0 request cannot safely be followed by
                        // another control transfer on the same device.
                        blocked_devices[device_index]=true;
                        crate::kernel::boot_diagnostics::log(crate::kernel::boot_diagnostics::BootLogLevel::Warn,
                            "USB HID",error.message());
                        crate::kprintln!("[usb] slot={} iface={} endpoint setup error: {}",hid.slot_id,hid.interface_number,error.message());
                        hids[index]=Some(hid);
                    }
                }
            }
        }
        let mut configured=false;
        for index in 0..hids.len(){
            if !configured_slots[index]{continue;}
            if let Some(mut hid)=hids[index] {
                if unsafe{prime_interrupt_in_transfer(&mut controller,&hid)}.is_ok(){
                    hid.polling_live=true;
                    hids[index]=Some(hid);
                    if hid.boot_keyboard {configured=true;}
                    else {crate::kernel::input::mark_pointer_online(hid.dma_index+1,true);}
                    crate::kprintln!("[usb{}] slot={} DCI={} polling enabled",
                        if hid.boot_keyboard{"kbd"}else{"mouse"},hid.slot_id,(hid.interrupt_in_endpoint&15)*2+1);
                }
            }
        }

        let mut stack = USB_DRIVER_STACK.lock();
        stack.xhci = Some(controller);
        stack.hids = hids;
        if !configured {
            stack
                .registry
                .set_status(USB_KBD_MODULE, DriverStatus::Skipped);
            return Err(DriverError::NoKeyboard);
        }
        stack
            .registry
            .set_status(USB_KBD_MODULE, DriverStatus::Initialized);
        Ok(())
    }

    fn start(&self) -> Result<(), DriverError> {
        if !USB_DRIVER_STACK.lock().has_boot_keyboard() {
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_KBD_MODULE, DriverStatus::Skipped);
            return Err(DriverError::NoKeyboard);
        }
        poll_configured_hid_keyboards();
        if !USB_DRIVER_STACK.lock().has_live_boot_keyboard_polling() {
            USB_DRIVER_STACK
                .lock()
                .registry
                .set_status(USB_KBD_MODULE, DriverStatus::Failed);
            return Err(DriverError::EndpointSetupFailed);
        }
        mark_source_online(InputRawSource::UsbHid);
        {
            let mut stack = USB_DRIVER_STACK.lock();
            stack.keyboard_online = true;
            stack
                .registry
                .set_status(USB_KBD_MODULE, DriverStatus::Online);
        }
        crate::kprintln!("[usbkbd] online");
        Ok(())
    }

    fn stop(&self) -> Result<(), DriverError> {
        USB_DRIVER_STACK
            .lock()
            .registry
            .set_status(USB_KBD_MODULE, DriverStatus::Skipped);
        Ok(())
    }

    fn poll(&self) {
        poll_configured_hid_keyboards();
    }

    fn status(&self) -> DriverStatus {
        USB_DRIVER_STACK.lock().registry.status(USB_KBD_MODULE)
    }
}

pub fn initialize_usb_driver_stack_with_platform(
    hhdm_offset: Option<u64>,
    platform: &PlatformRegistry<MAX_PLATFORM_DEVICE_EVENTS>,
) -> UsbStackBootStatus {
    #[cfg(feature="qfs-root-usb")]
    { return discover_usb_root(hhdm_offset,platform); }
    #[cfg(not(feature="qfs-root-usb"))]
    {
        select_xhci_from_platform(platform);
        initialize_usb_driver_stack(hhdm_offset);
        topology::start_primary_and_peers(platform);
        usb_stack_status()
    }
}

fn initialize_controller_modules(hhdm_offset:Option<u64>) {
    set_current_hhdm_offset(hhdm_offset);
    {
        let mut stack = USB_DRIVER_STACK.lock();
        stack.clear_runtime();
        stack
            .registry
            .register(XHCI_MODULE, XHCI_HOST_MODULE_INSTANCE.descriptor());
        stack
            .registry
            .register(USB_CORE_MODULE, USB_CORE_MODULE_INSTANCE.descriptor());
        stack
            .registry
            .register(USB_HID_MODULE, USB_HID_MODULE_INSTANCE.descriptor());
        stack
            .registry
            .register(USB_KBD_MODULE, USB_KEYBOARD_MODULE_INSTANCE.descriptor());
    }

    run_dependency_gated_module(&XHCI_HOST_MODULE_INSTANCE, XHCI_MODULE);
    run_dependency_gated_module(&USB_CORE_MODULE_INSTANCE, USB_CORE_MODULE);
    run_dependency_gated_module(&USB_HID_MODULE_INSTANCE, USB_HID_MODULE);
}

pub fn initialize_usb_driver_stack(hhdm_offset: Option<u64>) -> UsbStackBootStatus {
    initialize_controller_modules(hhdm_offset);
    crate::boot_trace_substep!("[xhci 11]", "probe USB mass storage");
    usb_bot::probe();
    crate::boot_trace_substep!("[xhci 12]", "USB mass storage probe returned");
    run_dependency_gated_module(&USB_KEYBOARD_MODULE_INSTANCE, USB_KBD_MODULE);

    usb_stack_status()
}

fn usb_stack_status()->UsbStackBootStatus {
    let stack = USB_DRIVER_STACK.lock();
    let keyboard = match stack.registry.status(USB_KBD_MODULE) {
        DriverStatus::Online => XhciKeyboardStatus::Online,
        DriverStatus::Skipped => {
            if stack.registry.status(XHCI_MODULE) == DriverStatus::Skipped {
                XhciKeyboardStatus::SkippedNoController
            } else {
                XhciKeyboardStatus::SkippedNoKeyboard
            }
        }
        DriverStatus::Failed => XhciKeyboardStatus::Failed("USB keyboard module failed"),
        DriverStatus::Pending | DriverStatus::Started | DriverStatus::Initialized => {
            XhciKeyboardStatus::SkippedNoKeyboard
        }
        _ => XhciKeyboardStatus::SkippedNoKeyboard,
    };
    let (peer_host,peer_core,peer_hid,peer_keyboard)=topology::peer_status();
    UsbStackBootStatus {
        xhci: if peer_host{DriverStatus::Online}else{stack.registry.status(XHCI_MODULE)},
        core: if peer_core{DriverStatus::Online}else{stack.registry.status(USB_CORE_MODULE)},
        hid: if peer_hid || stack.hids.iter().flatten().any(|h|h.polling_live){DriverStatus::Online}else{stack.registry.status(USB_HID_MODULE)},
        keyboard: if peer_keyboard || stack.has_live_boot_keyboard_polling(){XhciKeyboardStatus::Online}else{keyboard},
    }
}

#[cfg(feature="qfs-root-usb")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RootChoice<T> { None, Found(T), Ambiguous }
#[cfg(feature="qfs-root-usb")]
impl<T> RootChoice<T> {
    fn observe(&mut self,value:T) {
        *self=if matches!(self,Self::None) {Self::Found(value)} else {Self::Ambiguous};
    }
}

#[cfg(feature="qfs-root-usb")]
fn discover_usb_root(hhdm_offset:Option<u64>,platform:&PlatformRegistry<MAX_PLATFORM_DEVICE_EVENTS>)->UsbStackBootStatus {
    use usb_bot::RootScan;
    let mut selected:RootChoice<(PlatformDevice,usb_bot::RootMatch)>=RootChoice::None;
    let mut unsafe_dma=false;
    let mut seen=0usize;
    // AMD controllers first; PCI class-compatible external controllers and
    // QEMU remain eligible. Firmware and all ports are scanned read-only.
    for amd in [true,false] {
        platform.platform_iter_pci(|device| {
            if matches!(selected,RootChoice::Ambiguous) || unsafe_dma || (device.vendor_id==Some(0x1022))!=amd ||
                !matches!((device.class_code,device.subclass,device.prog_if),(Some(0x0c),Some(0x03),Some(0x30))) {return;}
            seen+=1;
            crate::boot_trace_substep!("[usb discovery]", "scan next PCI xHCI controller");
            select_xhci_device(Some(device));
            initialize_controller_modules(hhdm_offset);
            let online=USB_DRIVER_STACK.lock().registry.status(XHCI_MODULE)==DriverStatus::Online;
            let scan=if online {
                usb_bot::scan_roots()
            } else {RootScan::None};
            match scan {
                RootScan::None=>{},
                RootScan::Found(root)=>selected.observe((device,root)),
                RootScan::Ambiguous=>selected=RootChoice::Ambiguous,
            }
            // Root discovery intentionally reuses bank zero serially.
            // Never clear/reassign it until the old controller is halted
            // and PCI bus mastering has been disabled and read back.
            if !quiesce_current_controller() {unsafe_dma=true;}
            usb_bot::clear_root_probe();
        });
    }
    if seen==0 {
        select_xhci_device(None);
        initialize_controller_modules(hhdm_offset);
    }
    if !unsafe_dma {
        if let RootChoice::Found((device,expected))=selected {
            use usb_bot::{CacheAttempt,RootAdmission};
            let mut attempt=CacheAttempt::Full;
            // Four cache attempts and at most one additional enumeration
            // retry for a transient address/link failure. Every retry requires
            // verified DMA shutdown and revalidation of the exact disk identity.
            let mut enumeration_retried=false;
            for _ in 0..5 {
                crate::boot_trace_substep!("[usb discovery]", "reinitialize unique QFS root controller");
                select_xhci_device(Some(device));
                initialize_controller_modules(hhdm_offset);
                let online=USB_DRIVER_STACK.lock().registry.status(XHCI_MODULE)==DriverStatus::Online;
                let admission=if online {usb_bot::admit_root(expected,attempt)}else{RootAdmission::Unavailable};
                if admission==RootAdmission::Ready {
                    // Finish primary HID setup after all cache and identity
                    // probes. Additional controllers use their own DMA banks
                    // and never participate in writable BOT admission.
                    crate::boot_trace_substep!("[usb root]", "configure keyboard alongside admitted storage");
                    run_dependency_gated_module(&USB_KEYBOARD_MODULE_INSTANCE,USB_KBD_MODULE);
                    topology::start_primary_and_peers(platform);
                    return usb_stack_status();
                }
                unsafe_dma=!quiesce_current_controller();
                usb_bot::clear_root_probe();
                if unsafe_dma {break;}
                match admission {
                    RootAdmission::Retry(next)=>{
                        crate::boot_trace_substep!("[usb cache]", "restart transport for next cache capability probe");
                        attempt=next;
                    }
                    RootAdmission::Unavailable if !enumeration_retried=>{
                        enumeration_retried=true;
                        crate::boot_trace_substep!("[usb discovery]", "retry selected controller after enumeration failure");
                    }
                    _=>break,
                }
            }
        }
    }
    let reason=if unsafe_dma {"xHCI DMA shutdown could not be verified"}
        else if matches!(selected,RootChoice::Ambiguous) {"multiple valid Mirage USB roots; disconnect extras"}
        else {"no unique usable Mirage QFS USB root"};
    crate::kernel::boot_diagnostics::log(crate::kernel::boot_diagnostics::BootLogLevel::Error,"USB discovery",reason);
    {
        let mut stack=USB_DRIVER_STACK.lock();
        stack.registry.set_status(XHCI_MODULE,if unsafe_dma {DriverStatus::Failed}else{DriverStatus::Skipped});
        stack.registry.set_status(USB_CORE_MODULE,DriverStatus::Skipped);
        stack.registry.set_status(USB_HID_MODULE,DriverStatus::Skipped);
        stack.registry.set_status(USB_KBD_MODULE,DriverStatus::Skipped);
    }
    usb_stack_status()
}

fn run_dependency_gated_module(module: &dyn DriverModule, slot: usize) -> ModuleInitStatus {
    use crate::kernel::boot_phase::{
        boot_phase_failed, boot_phase_ok, boot_phase_online, boot_phase_pending,
        boot_phase_skipped, boot_phase_start, PhaseState,
    };

    let descriptor = module.descriptor();
    let mut dep_index = 0usize;
    while dep_index < descriptor.dependencies.len() {
        let dependency = descriptor.dependencies[dep_index];
        let dependency_state = crate::kernel::boot_phase::boot_phase_state(dependency);
        match dependency_state {
            PhaseState::Ok
            | PhaseState::Ready
            | PhaseState::Online
            | PhaseState::Enabled
            | PhaseState::Degraded
            | PhaseState::Running => {}
            PhaseState::Failed => {
                let reason = "required dependency failed";
                let mut stack = USB_DRIVER_STACK.lock();
                stack.registry.set_status(slot, DriverStatus::Skipped);
                drop(stack);
                boot_phase_skipped(descriptor.phase, reason);
                crate::kprintln!(
                    "[usbdrv] {} skipped: dependency {} failed",
                    descriptor.name,
                    dependency.name()
                );
                return ModuleInitStatus::Skipped(reason);
            }
            PhaseState::Skipped
            | PhaseState::Disabled
            | PhaseState::Stub
            | PhaseState::Unregistered
            | PhaseState::Registered
            | PhaseState::Pending
            | PhaseState::Started
            | PhaseState::Detected
            | PhaseState::Found => {
                let reason = "required dependency unavailable";
                let mut stack = USB_DRIVER_STACK.lock();
                stack.registry.set_status(slot, DriverStatus::Skipped);
                drop(stack);
                boot_phase_skipped(descriptor.phase, reason);
                crate::kprintln!(
                    "[usbdrv] {} skipped: dependency {} not online",
                    descriptor.name,
                    dependency.name()
                );
                return ModuleInitStatus::Skipped(reason);
            }
        }
        dep_index += 1;
    }

    if let Some(reason) = module.preflight_skip() {
        let mut stack = USB_DRIVER_STACK.lock();
        stack.registry.set_status(slot, DriverStatus::Skipped);
        drop(stack);
        boot_phase_skipped(descriptor.phase, reason);
        crate::kprintln!("[usbdrv] {} skipped: {}", descriptor.name, reason);
        return ModuleInitStatus::Skipped(reason);
    }

    boot_phase_start(descriptor.phase);
    let status = match module.init().and_then(|_| module.start()) {
        Ok(()) => match module.status() {
            DriverStatus::Online => ModuleInitStatus::Online,
            DriverStatus::Started => {
                ModuleInitStatus::Pending("controller started; event path pending")
            }
            DriverStatus::Initialized => ModuleInitStatus::Ok,
            DriverStatus::Matched => ModuleInitStatus::Pending("driver matched; probe pending"),
            DriverStatus::ProbeAttempted => {
                ModuleInitStatus::Pending("driver probe attempted; initialization pending")
            }
            DriverStatus::Pending => ModuleInitStatus::Pending("driver pending"),
            DriverStatus::Skipped => ModuleInitStatus::Skipped("module skipped"),
            DriverStatus::Failed => ModuleInitStatus::Failed("driver module failed"),
            DriverStatus::Registered => ModuleInitStatus::Skipped("driver module did not start"),
        },
        Err(error) => {
            let skipped = matches!(
                error,
                DriverError::DependencySkipped(_)
                    | DriverError::NoController
                    | DriverError::NoDevice
                    | DriverError::NoConnectedPorts
                    | DriverError::NoHid
                    | DriverError::NoKeyboard
            );
            let mut stack = USB_DRIVER_STACK.lock();
            stack.registry.set_status(
                slot,
                if skipped {
                    DriverStatus::Skipped
                } else {
                    DriverStatus::Failed
                },
            );
            drop(stack);
            crate::kprintln!("[usbdrv] {}: {}", descriptor.name, error.message());
            if skipped {
                ModuleInitStatus::Skipped(error.message())
            } else {
                ModuleInitStatus::Failed(error.message())
            }
        }
    };

    match status {
        ModuleInitStatus::Online => boot_phase_online(descriptor.phase),
        ModuleInitStatus::Ok => boot_phase_ok(descriptor.phase),
        ModuleInitStatus::Pending(message) => boot_phase_pending(descriptor.phase, message),
        ModuleInitStatus::Skipped(message) => boot_phase_skipped(descriptor.phase, message),
        ModuleInitStatus::Failed(message) => boot_phase_failed(descriptor.phase, message),
    }
    status
}

static CURRENT_HHDM_OFFSET: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(u64::MAX);
static SELECTED_XHCI_FUNCTION: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(u32::MAX);
static SELECTED_XHCI_MMIO_BAR: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

fn select_xhci_device(device:Option<PlatformDevice>) {
    if let Some(device)=device {
        if let Some(function)=pci_function_from_platform_device(device) {
            SELECTED_XHCI_FUNCTION.store(encode_pci_function(function),core::sync::atomic::Ordering::Relaxed);
            SELECTED_XHCI_MMIO_BAR.store(device.mmio_bar(0).map(|b|b.base).unwrap_or(0),
                core::sync::atomic::Ordering::Relaxed);
            return;
        }
    }
    SELECTED_XHCI_FUNCTION.store(u32::MAX, core::sync::atomic::Ordering::Relaxed);
    SELECTED_XHCI_MMIO_BAR.store(0, core::sync::atomic::Ordering::Relaxed);
}
fn select_xhci_from_platform(platform: &PlatformRegistry<MAX_PLATFORM_DEVICE_EVENTS>) {
    select_xhci_device(platform.platform_find_xhci_controller());
}

fn pci_function_from_platform_device(device: PlatformDevice) -> Option<PciFunction> {
    match device.location {
        PlatformLocation::Pci {
            bus,
            device,
            function,
        } => Some(PciFunction {
            bus,
            device,
            function,
        }),
        _ => None,
    }
}

const fn encode_pci_function(function: PciFunction) -> u32 {
    ((function.bus as u32) << 16) | ((function.device as u32) << 8) | function.function as u32
}

const fn decode_pci_function(raw: u32) -> PciFunction {
    PciFunction {
        bus: ((raw >> 16) & 0xff) as u8,
        device: ((raw >> 8) & 0xff) as u8,
        function: (raw & 0xff) as u8,
    }
}

fn selected_xhci_function() -> Option<PciFunction> {
    let raw = SELECTED_XHCI_FUNCTION.load(core::sync::atomic::Ordering::Relaxed);
    if raw == u32::MAX {
        None
    } else {
        Some(decode_pci_function(raw))
    }
}

fn selected_xhci_mmio_bar() -> Option<u64> {
    let raw = SELECTED_XHCI_MMIO_BAR.load(core::sync::atomic::Ordering::Relaxed);
    if raw == 0 {
        None
    } else {
        Some(raw)
    }
}

fn set_current_hhdm_offset(offset: Option<u64>) {
    CURRENT_HHDM_OFFSET.store(
        offset.unwrap_or(u64::MAX),
        core::sync::atomic::Ordering::Relaxed,
    );
}

fn current_hhdm_offset() -> Option<u64> {
    let raw = CURRENT_HHDM_OFFSET.load(core::sync::atomic::Ordering::Relaxed);
    if raw == u64::MAX {
        None
    } else {
        Some(raw)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XhciKeyboardStatus {
    Online,
    SkippedNoController,
    SkippedNoKeyboard,
    Failed(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsbKbdError {
    DmaAllocationFailed,
    InvalidMmio(&'static str),
    Timeout(&'static str),
}

impl UsbKbdError {
    const fn message(self) -> &'static str {
        match self {
            Self::DmaAllocationFailed => "xHCI DMA allocation failed",
            Self::InvalidMmio(stage) | Self::Timeout(stage) => stage,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PciFunction {
    bus: u8,
    device: u8,
    function: u8,
}

pub struct UsbHidKeyboardDriver;

impl UsbHidKeyboardDriver {
    pub const fn new() -> Self {
        Self
    }

    pub fn initialize(&self, hhdm_offset: Option<u64>) -> XhciKeyboardStatus {
        self.initialize_stack(hhdm_offset).keyboard
    }

    pub fn initialize_stack(&self, hhdm_offset: Option<u64>) -> UsbStackBootStatus {
        initialize_usb_driver_stack(hhdm_offset)
    }

    pub fn initialize_stack_with_platform(
        &self,
        hhdm_offset: Option<u64>,
        platform: &PlatformRegistry<MAX_PLATFORM_DEVICE_EVENTS>,
    ) -> UsbStackBootStatus {
        initialize_usb_driver_stack_with_platform(hhdm_offset, platform)
    }

    pub fn ingest_boot_report(
        &self,
        previous: HidBootKeyboardReport,
        current: HidBootKeyboardReport,
    ) {
        for event in diff_hid_boot_reports(previous, current)
            .into_iter()
            .flatten()
        {
            publish_keyboard_event(event);
            if event.keycode == KeyCode::Escape && event.state == KeyState::Pressed {
                crate::kprintln!("usb-hid-keyboard0: ESC raw={:#x}", event.raw_code);
            }
        }
    }
}

impl DeviceDriver for UsbHidKeyboardDriver {
    fn kind(&self) -> DeviceKind {
        DeviceKind::InputController
    }

    fn name(&self) -> &'static str {
        "usb-hid-keyboard0"
    }

    fn security(&self) -> DeviceSecurity {
        DeviceSecurity::new(SecurityClass::Internal, false)
    }

    fn read(&self, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        if buffer.len() < core::mem::size_of::<crate::kernel::device::MirageInputEvent>() {
            return Err(DeviceError::BufferTooSmall);
        }
        Ok(copy_mirage_events(buffer))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HidBootKeyboardReport {
    pub modifiers: u8,
    pub reserved: u8,
    pub keys: [u8; 6],
}

pub fn diff_hid_boot_reports(previous:HidBootKeyboardReport,current:HidBootKeyboardReport)
    -> [Option<KeyboardEvent>;20]{
    let mut locks=0;
    diff_hid_boot_reports_with_locks(previous,current,&mut locks)
}
fn diff_hid_boot_reports_with_locks(previous:HidBootKeyboardReport,current:HidBootKeyboardReport,
    locks:&mut u8)->[Option<KeyboardEvent>;20]{
    let mut out=[None;20]; // 8 modifier edges, six releases, six presses
    let mut index=0;
    if current.keys.iter().any(|&key|matches!(key,1..=3)){return out;}
    for (usage,bit) in [(0x39,1),(0x53,2),(0x47,4)]{
        if contains_key(current.keys,usage) && !contains_key(previous.keys,usage){*locks^=bit;}
    }
    let mut modifiers=hid_modifiers(current.modifiers);
    modifiers.caps_lock=*locks&1!=0;modifiers.num_lock=*locks&2!=0;modifiers.scroll_lock=*locks&4!=0;
    for bit in 0..8{
        let mask=1u8<<bit;
        if (previous.modifiers^current.modifiers)&mask!=0{
            out[index]=hid_usage_to_event(0xe0+bit,if current.modifiers&mask!=0{KeyState::Pressed}else{KeyState::Released},modifiers);
            index+=1;
        }
    }
    for (slot,&key) in previous.keys.iter().enumerate(){
        if key!=0 && !previous.keys[..slot].contains(&key) && !contains_key(current.keys,key){
            out[index]=hid_usage_to_event(key,KeyState::Released,modifiers);index+=1;
        }
    }
    for (slot,&key) in current.keys.iter().enumerate(){
        if key!=0 && !current.keys[..slot].contains(&key) && !contains_key(previous.keys,key){
            out[index]=hid_usage_to_event(key,KeyState::Pressed,modifiers);index+=1;
        }
    }
    out
}

fn contains_key(keys: [u8; 6], needle: u8) -> bool {
    let mut index = 0usize;
    while index < keys.len() {
        if keys[index] == needle {
            return true;
        }
        index += 1;
    }
    false
}

pub fn hid_modifiers(bits: u8) -> KeyModifiers {
    KeyModifiers {
        left_shift: bits & (1 << 1) != 0,
        right_shift: bits & (1 << 5) != 0,
        ctrl: bits & ((1 << 0) | (1 << 4)) != 0,
        alt: bits & ((1 << 2) | (1 << 6)) != 0,
        meta: bits & ((1 << 3) | (1 << 7)) != 0,
        caps_lock: false,
        num_lock: false,
        scroll_lock: false,
    }
}

pub fn hid_usage_to_event(
    usage: u8,
    state: KeyState,
    modifiers: KeyModifiers,
) -> Option<KeyboardEvent> {
    let keycode = match usage {
        _ if crate::kernel::input::keymap_us::hid_base(usage).is_some() => KeyCode::Char(0),
        0x28 | 0x58 => KeyCode::Enter,
        0x39 => KeyCode::CapsLock,
        0x47 => KeyCode::ScrollLock,
        0x53 => KeyCode::NumLock,
        0x29 => KeyCode::Escape,
        0x2a => KeyCode::Backspace,
        0x2b => KeyCode::Tab,
        0x3a..=0x45 => KeyCode::F(usage - 0x39),
        0x49 => KeyCode::Insert,
        0x4a => KeyCode::Home,
        0x4b => KeyCode::PageUp,
        0x4c => KeyCode::Delete,
        0x4d => KeyCode::End,
        0x4e => KeyCode::PageDown,
        0x4f => KeyCode::ArrowRight,
        0x50 => KeyCode::ArrowLeft,
        0x51 => KeyCode::ArrowDown,
        0x52 => KeyCode::ArrowUp,
        0xe0 => KeyCode::LeftCtrl,
        0xe1 => KeyCode::LeftShift,
        0xe2 => KeyCode::LeftAlt,
        0xe4 => KeyCode::RightCtrl,
        0xe5 => KeyCode::RightShift,
        0xe6 => KeyCode::RightAlt,
        0xe3 | 0xe7 => KeyCode::Meta,
        _ => KeyCode::Raw(usage as u16),
    };
    let ascii = if state == KeyState::Pressed {
        hid_usage_ascii(usage, modifiers)
    } else {
        None
    };
    Some(KeyboardEvent::new(
        keycode,
        state,
        modifiers,
        ascii,
        InputRawSource::UsbHid,
        usage as u16,
    ))
}

pub fn hid_usage_ascii(usage: u8, modifiers: KeyModifiers) -> Option<u8> {
    crate::kernel::input::keymap_us::hid_text(usage,modifiers)
}

pub const fn is_xhci_class(class: u8, subclass: u8, prog_if: u8) -> bool {
    class == PCI_CLASS_SERIAL_BUS && subclass == PCI_SUBCLASS_USB && prog_if == PCI_PROGIF_XHCI
}

fn pci_mmio_bar_base(function: PciFunction, offset: u8) -> Option<u64> {
    let raw = pci_read_u32(function, offset);
    if raw == 0 || raw == 0xffff_ffff || (raw & 0x1) != 0 {
        return None;
    }

    let memory_type = (raw >> 1) & 0x3;
    let base = match memory_type {
        0x0 => (raw & !0x0f) as u64,
        0x2 => {
            let high = pci_read_u32(function, offset + 4);
            ((high as u64) << 32) | ((raw & !0x0f) as u64)
        }
        _ => return None,
    };

    if base == 0 {
        None
    } else {
        Some(base)
    }
}

fn pci_read_u32(function: PciFunction, offset: u8) -> u32 {
    let _access=XHCI_PCI_ACCESS.lock();
    let address = 0x8000_0000u32
        | ((function.bus as u32) << 16)
        | ((function.device as u32) << 11)
        | ((function.function as u32) << 8)
        | ((offset as u32) & 0xfc);
    unsafe {
        crate::arch::x86_64::io::outl(PCI_CONFIG_ADDRESS, address);
        crate::arch::x86_64::io::inl(PCI_CONFIG_DATA)
    }
}

fn pci_write_u32(function: PciFunction, offset: u8, value: u32) {
    let _access=XHCI_PCI_ACCESS.lock();
    let address = 0x8000_0000u32
        | ((function.bus as u32) << 16)
        | ((function.device as u32) << 11)
        | ((function.function as u32) << 8)
        | ((offset as u32) & 0xfc);
    unsafe {
        crate::arch::x86_64::io::outl(PCI_CONFIG_ADDRESS, address);
        crate::arch::x86_64::io::outl(PCI_CONFIG_DATA, value);
    }
}

fn probe_xhci_bar_extent(function: PciFunction, base: u64) -> Result<usize, DriverError> {
    let invalid = DriverError::InvalidMmio("invalid xHCI BAR0 extent");
    if pci_mmio_bar_base(function, 0x10) != Some(base) {
        return Err(invalid);
    }
    let low = pci_read_u32(function, 0x10);
    let is_64 = (low >> 1) & 3 == 2;
    let high = if is_64 { pci_read_u32(function, 0x14) } else { 0 };
    // Preserve the firmware BAR; PCI status bits are W1C, so only write the
    // command half of the command/status register. Disable decode and DMA
    // during sizing, as the NVMe driver does.
    let command = pci_read_u32(function, 0x04) & 0xffff;
    pci_write_u32(function, 0x04, command & !6);
    pci_write_u32(function, 0x10, u32::MAX);
    if is_64 { pci_write_u32(function, 0x14, u32::MAX); }
    let mask = pci_read_u32(function, 0x10) & !15;
    let mask_hi = if is_64 { pci_read_u32(function, 0x14) } else { 0 };
    pci_write_u32(function, 0x10, low);
    if is_64 { pci_write_u32(function, 0x14, high); }
    pci_write_u32(function, 0x04, command);
    xhci_bar_extent(base, mask, mask_hi, is_64).ok_or(invalid)
}

fn xhci_bar_extent(base: u64, mask: u32, mask_hi: u32, is_64: bool) -> Option<usize> {
    let bytes = if is_64 {
        (!(((mask_hi as u64) << 32) | mask as u64)).wrapping_add(1)
    } else {
        (!mask).wrapping_add(1) as u64
    };
    if base == 0 || !(4096..=MAX_XHCI_BAR_BYTES).contains(&bytes)
        || !bytes.is_power_of_two() || base & (bytes - 1) != 0
        || base.checked_add(bytes).is_none()
    {
        return None;
    }
    Some(bytes as usize)
}

fn enable_pci_command(function: PciFunction) {
    // Polling owns the event ring, not the interrupt controller.
    let value = (pci_read_u32(function, 0x04) & 0xffff) | 2;
    pci_write_u32(function, 0x04, value);
}

static XHCI_DMA_UNSAFE:core::sync::atomic::AtomicBool=core::sync::atomic::AtomicBool::new(false);

fn set_pci_master(function:PciFunction,enable:bool)->bool {
    let mut cmd=pci_read_u32(function,4)&0xffff;
    cmd|=2|(1<<10);
    if enable {cmd|=4;} else {cmd&=!4;}
    pci_write_u32(function,4,cmd);
    (pci_read_u32(function,4)&4!=0)==enable
}
unsafe fn halt_and_disable_dma(op:*mut u8,function:PciFunction)->bool {
    let cmd=mmio_read32(op,0)&!(USBCMD_RUN|USBCMD_INTE);
    mmio_write32(op,0,cmd);
    let halted=wait_status(op,USBSTS_HCH,true,"xHCI halt during DMA handoff").is_ok();
    let disabled=set_pci_master(function,false);
    halted && disabled
}
#[cfg(feature="qfs-root-usb")]
fn quiesce_current_controller()->bool {
    if XHCI_DMA_UNSAFE.load(core::sync::atomic::Ordering::Acquire) {return false;}
    let controller=USB_DRIVER_STACK.lock().xhci;
    if let Some(c)=controller {
        if !unsafe {halt_and_disable_dma(c.op as *mut u8,c.function)} {
            XHCI_DMA_UNSAFE.store(true,core::sync::atomic::Ordering::Release);
            return false;
        }
        USB_DRIVER_STACK.lock().xhci=None;
        crate::boot_trace_substep!("[usb discovery]", "old controller halted; DMA disabled");
    }
    true
}

unsafe fn firmware_handoff(base:*mut u8,legacy:Option<usize>)->Result<(),UsbKbdError> {
    if let Some(offset)=legacy {
        // Byte access avoids writing back the independent BIOS semaphore.
        let os=base.add(offset+3);
        core::ptr::write_volatile(os,core::ptr::read_volatile(os)|1);
        for _ in 0..10_000_000 {
            let v=mmio_read32(base,offset);
            if v&(1<<16)==0 && v&(1<<24)!=0 {
                // Disable the firmware's SMI enables only after ownership
                // is ours. Preserve reserved bits and clear only W1C status.
                let ctl=mmio_read32(base,offset+4);
                let preserve=(7<<1)|(0xff<<5)|(7<<17);
                mmio_write32(base,offset+4,(ctl&preserve)|(7<<29));
                return Ok(());
            }
            core::hint::spin_loop();
        }
        return Err(UsbKbdError::Timeout("xHCI firmware ownership handoff"));
    }
    Ok(())
}

fn valid_xhci_register_layout(
    len: usize, cap: usize, doorbell: usize, runtime: usize, ports: usize, slots: usize,
) -> bool {
    (0x20..=0xfc).contains(&cap) && cap % 4 == 0
        && ports != 0 && slots != 0
        && doorbell != 0 && runtime != 0
        && cap.checked_add(PORT_REGISTER_BASE + ports * PORT_REGISTER_STRIDE)
            .is_some_and(|end| end <= len)
        && doorbell.checked_add((slots + 1) * 4).is_some_and(|end| end <= len)
        && runtime.checked_add(0x40).is_some_and(|end| end <= len)
}

unsafe fn mmio_read32(base: *mut u8, offset: usize) -> u32 {
    core::ptr::read_volatile(base.add(offset) as *const u32)
}

unsafe fn mmio_write32(base: *mut u8, offset: usize, value: u32) {
    core::ptr::write_volatile(base.add(offset) as *mut u32, value)
}

unsafe fn bring_up_xhci(
    base: *mut u8,
    function: PciFunction,
    mmio_base: usize,
    bar_len: usize,
    bank: usize,
) -> Result<XhciController, UsbKbdError> {
    if base.is_null() || bank>=MAX_XHCI_CONTROLLERS {
        return Err(UsbKbdError::InvalidMmio("invalid MMIO base"));
    }
    crate::boot_trace_substep!("[xhci 04]", "read controller capabilities");
    let cap_length = core::ptr::read_volatile(base as *const u8) as usize;
    if cap_length < 0x20 || cap_length > 0x100 {
        return Err(UsbKbdError::InvalidMmio("invalid xHCI capability length"));
    }
    let hcsparams1 = mmio_read32(base, 0x04);
    let hccparams1 = mmio_read32(base, 0x10);
    let hcsparams2 = mmio_read32(base, 0x08);
    let dboff = (mmio_read32(base, 0x14) & !0x3) as usize;
    let rtsoff = (mmio_read32(base, 0x18) & !0x1f) as usize;
    let max_slots = (hcsparams1 & 0xff).min(32) as u8;
    let max_ports = ((hcsparams1 >> 24) & 0xff) as u8;
    if max_ports as usize>MAX_ROOT_PORTS {return Err(UsbKbdError::InvalidMmio("xHCI root port count exceeds early limit"));}
    if !valid_xhci_register_layout(bar_len, cap_length, dboff, rtsoff, max_ports as usize, max_slots as usize) {
        return Err(UsbKbdError::InvalidMmio("xHCI register ranges exceed BAR0"));
    }
    let (protocols,legacy)=extended_capabilities(bar_len,((hccparams1>>16) as usize)*4,
        max_ports as usize,|offset|mmio_read32(base,offset))?;
    crate::boot_trace_substep!("[xhci ownership]", "request firmware handoff");
    firmware_handoff(base,legacy)?;
    let op = base.add(cap_length);

    crate::boot_trace_substep!("[xhci 05]", "halt controller");
    let mut cmd = mmio_read32(op, 0x00);
    cmd &= !USBCMD_RUN;
    mmio_write32(op, 0x00, cmd);
    wait_status(op, USBSTS_HCH, true, "timeout waiting for controller halt")?;
    if !set_pci_master(function,false) {return Err(UsbKbdError::InvalidMmio("xHCI cannot disable PCI DMA"));}

    crate::boot_trace_substep!("[xhci 06]", "reset controller");
    mmio_write32(op, 0x00, cmd | USBCMD_RESET);
    wait_command_clear(op, USBCMD_RESET, "timeout waiting for controller reset")?;
    wait_status(op, 1 << 11, false, "xHCI Controller Not Ready timeout")?;

    crate::boot_trace_substep!("[xhci 07]", "configure DMA command and event rings");
    let context_size = if hccparams1 & (1 << 2) != 0 { 64 } else { 32 };
    let max_scratchpads = decode_max_scratchpad_buffers(hcsparams2);
    configure_static_xhci_rings(op, base.add(rtsoff), max_scratchpads, function, bank)?;
    mmio_write32(op, 0x38, max_slots as u32);

    // The early transport polls the event ring; do not enable an unowned IRQ.
    crate::boot_trace_substep!("[xhci 08]", "start controller");
    cmd = (mmio_read32(op, 0x00) | USBCMD_RUN) & !USBCMD_INTE;
    mmio_write32(op, 0x00, cmd);
    if let Err(error)=wait_status(op, USBSTS_HCH, false, "timeout waiting for controller run") {
        if !halt_and_disable_dma(op,function) {
            XHCI_DMA_UNSAFE.store(true,core::sync::atomic::Ordering::Release);
        }
        return Err(error);
    }
    // Some AMD controllers leave port power disabled after reset. Enable
    // only PP; never reflect PORTSC's W1C status or PED back into the register.
    if hccparams1 & (1 << 3) != 0 {
        for port in 0..max_ports {
            let offset=portsc_offset(port);
            if mmio_read32(op,offset) & PORTSC_PP == 0 {
                mmio_write32(op,offset,PORTSC_PP);
            }
        }
    }
    // Give directly attached USB2 devices time to debounce and USB3 links
    // time to train. MFINDEX ticks every 125 us; the loop is bounded even
    // if a controller stops its microframe clock with no connected devices.
    if cfg!(feature="qfs-root-usb") {
        crate::boot_trace_substep!("[usb scan]", "wait for USB port power and links");
        let runtime=base.add(rtsoff);
        let first=mmio_read32(runtime,0) & 0x3fff;
        for _ in 0..10_000_000 {
            let now=mmio_read32(runtime,0) & 0x3fff;
            if (now.wrapping_sub(first) & 0x3fff) >= 800 { break; }
            core::hint::spin_loop();
        }
    }
    Ok(XhciController {
        bank,
        function,
        mmio_base,
        bar_len,
        cap: base as usize,
        op: op as usize,
        runtime: base as usize + rtsoff,
        doorbells: base as usize + dboff,
        max_ports,
        max_slots,
        protocols,
        context_size,
        command_index: 0,
        command_cycle: true,
        command_failed: false,
        last_command_stage:"none",last_command_error:None,last_command_code:0,
        last_event_control:0,last_event_status:0,last_event_pointer:0,expected_command_pointer:0,
        event_cycle: true,
        event_index: 0,
        runtime_events: false, deferred:[None;MAX_HID_DEVICES * 2], attempted:0, ep0_failed:0,
    })
}

#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct XhciAlignedU64<const N: usize>([u64; N]);

#[derive(Clone, Copy)]
#[repr(C, align(4096))]
struct XhciAlignedPageU64<const N: usize>([u64; N]);

#[derive(Clone, Copy)]
#[repr(C, align(4096))]
struct XhciPage([u8; XHCI_PAGE_SIZE]);

static mut XHCI_DCBAA: [XhciAlignedU64<256>; MAX_XHCI_CONTROLLERS] = [const { XhciAlignedU64([0; 256]) }; MAX_XHCI_CONTROLLERS];
static mut XHCI_SCRATCHPAD_POINTERS: [XhciAlignedPageU64<XHCI_MAX_SCRATCHPADS>; MAX_XHCI_CONTROLLERS] = [const { XhciAlignedPageU64([0; XHCI_MAX_SCRATCHPADS]) }; MAX_XHCI_CONTROLLERS];
static mut XHCI_SCRATCHPAD_BUFFERS: [[XhciPage; XHCI_MAX_SCRATCHPADS]; MAX_XHCI_CONTROLLERS] = [const { [const { XhciPage([0; XHCI_PAGE_SIZE]) }; XHCI_MAX_SCRATCHPADS] }; MAX_XHCI_CONTROLLERS];
static mut XHCI_COMMAND_RING: [XhciAlignedU64<64>; MAX_XHCI_CONTROLLERS] = [const { XhciAlignedU64([0; 64]) }; MAX_XHCI_CONTROLLERS];
static mut XHCI_EVENT_RING: [XhciAlignedPageU64<{ XHCI_EVENT_TRBS * 2 }>; MAX_XHCI_CONTROLLERS] = [const { XhciAlignedPageU64([0; XHCI_EVENT_TRBS * 2]) }; MAX_XHCI_CONTROLLERS];
static mut XHCI_ERST: [XhciAlignedU64<2>; MAX_XHCI_CONTROLLERS] = [const { XhciAlignedU64([0; 2]) }; MAX_XHCI_CONTROLLERS];
static mut XHCI_INPUT_CONTEXTS: [[XhciAlignedPageU64<512>; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [const { XhciAlignedPageU64([0; 512]) }; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];
static mut XHCI_DEVICE_CONTEXTS: [[XhciAlignedPageU64<512>; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [const { XhciAlignedPageU64([0; 512]) }; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];
static mut XHCI_EP0_TRANSFER_RINGS: [[XhciAlignedU64<64>; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [const { XhciAlignedU64([0; 64]) }; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];
static mut XHCI_EP0_DEQUEUE_INDEX: [[usize; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [0; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];
static mut XHCI_EP0_CYCLE: [[bool; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [true; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];
static mut XHCI_INTERRUPT_IN_RINGS: [[XhciAlignedU64<64>; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [const { XhciAlignedU64([0; 64]) }; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];
static mut XHCI_INTERRUPT_IN_DEQUEUE_INDEX: [[usize; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [0; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];
static mut XHCI_INTERRUPT_IN_CYCLE: [[bool; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [true; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];
static mut USB_DESCRIPTOR_BUFFER: [[XhciAlignedU64<64>; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [const { XhciAlignedU64([0; 64]) }; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];
static mut USB_INTERRUPT_REPORT_BUFFER: [[XhciAlignedU64<8>; MAX_USB_DEVICES]; MAX_XHCI_CONTROLLERS] = [const { [const { XhciAlignedU64([0; 8]) }; MAX_USB_DEVICES] }; MAX_XHCI_CONTROLLERS];

/// Bounded early-boot xHCI DMA reservation ledger.
///
/// This is intentionally not a general heap allocator.  The early x86_64 xHCI
/// path still uses fixed, aligned BSS objects so boot can run before the kernel
/// heap and before a supervised `usbd` DMA/IOMMU allocator exist.  The arena
/// ledger accounts every xHCI DMA object against a small fixed byte budget,
/// verifies the requested alignment, and translates the virtual address before
/// any xHCI register receives it.  The migration point for supervised `usbd`
/// is this interface: replace the fixed-object backend with capability-owned
/// DMA allocations while preserving the `dma_for_static` contract.
#[derive(Clone, Copy)]
struct XhciEarlyDmaArena {
    cursor: usize,
}

const XHCI_EARLY_DMA_ARENA_BYTES: usize = core::mem::size_of::<XhciAlignedU64<256>>()
    + core::mem::size_of::<XhciAlignedPageU64<XHCI_MAX_SCRATCHPADS>>()
    + core::mem::size_of::<[XhciPage; XHCI_MAX_SCRATCHPADS]>()
    + core::mem::size_of::<XhciAlignedPageU64<{ XHCI_EVENT_TRBS * 2 }>>()
    + core::mem::size_of::<XhciAlignedU64<64>>() * (2 + (MAX_USB_DEVICES * 5))
    + core::mem::size_of::<XhciAlignedU64<8>>() * MAX_USB_DEVICES;

impl XhciEarlyDmaArena {
    const fn new() -> Self {
        Self { cursor: 0 }
    }

    fn reset(&mut self) {
        self.cursor = 0;
    }

    fn dma_for_static(
        &mut self,
        virtual_address: u64,
        bytes: usize,
        alignment: usize,
    ) -> Result<u64, UsbKbdError> {
        if bytes == 0
            || !alignment.is_power_of_two()
            || virtual_address as usize & (alignment - 1) != 0
            || self.cursor.checked_add(bytes).is_none()
            || self.cursor + bytes > XHCI_EARLY_DMA_ARENA_BYTES
        {
            return Err(UsbKbdError::DmaAllocationFailed);
        }

        let dma = try_dma_address(virtual_address).ok_or(UsbKbdError::DmaAllocationFailed)?;
        let pages = (bytes + XHCI_PAGE_SIZE - 1) / XHCI_PAGE_SIZE;
        let mut page = 1usize;
        while page < pages {
            let page_virt = virtual_address + (page * XHCI_PAGE_SIZE) as u64;
            let page_dma = try_dma_address(page_virt).ok_or(UsbKbdError::DmaAllocationFailed)?;
            if page_dma != dma + (page * XHCI_PAGE_SIZE) as u64 {
                return Err(UsbKbdError::DmaAllocationFailed);
            }
            page += 1;
        }

        self.cursor += bytes;
        Ok(dma)
    }
}

static mut XHCI_EARLY_DMA_ARENA: [XhciEarlyDmaArena;MAX_XHCI_CONTROLLERS] = [XhciEarlyDmaArena::new();MAX_XHCI_CONTROLLERS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsbEnumerationError {
    AddressDeviceFailed,
    DescriptorReadFailed,
    EndpointSetupFailed,
}

const fn decode_max_scratchpad_buffers(hcsparams2: u32) -> usize {
    let high = ((hcsparams2 >> 21) & 0x1f) as usize;
    let low = ((hcsparams2 >> 27) & 0x1f) as usize;
    (high << 5) | low
}

unsafe fn configure_static_xhci_rings(
    op: *mut u8,
    runtime: *mut u8,
    max_scratchpads: usize,
    function: PciFunction,
    bank: usize,
) -> Result<(), UsbKbdError> {
    XHCI_EARLY_DMA_ARENA[bank].reset();
    XHCI_DCBAA[bank].0.fill(0);
    configure_xhci_scratchpads(max_scratchpads,bank)?;
    XHCI_COMMAND_RING[bank].0.fill(0);
    XHCI_EVENT_RING[bank].0.fill(0);
    XHCI_ERST[bank].0.fill(0);
    let command_ring_virt = core::ptr::addr_of_mut!(XHCI_COMMAND_RING[bank].0) as u64;
    let command_ring_dma = xhci_dma_address(bank,
        command_ring_virt,
        core::mem::size_of::<XhciAlignedU64<64>>(),
        64,
    )?;
    XHCI_COMMAND_RING[bank].0[62] = command_ring_dma;
    XHCI_COMMAND_RING[bank].0[63] = ((6u64) << 42) | (1 << 33) | (1 << 32);

    let dcbaa = xhci_dma_address(bank,
        core::ptr::addr_of_mut!(XHCI_DCBAA[bank].0) as u64,
        core::mem::size_of::<XhciAlignedU64<256>>(),
        64,
    )?;
    let command_ring = command_ring_dma | 1;
    let event_ring = xhci_dma_address(bank,
        core::ptr::addr_of_mut!(XHCI_EVENT_RING[bank].0) as u64,
        core::mem::size_of::<XhciAlignedPageU64<{ XHCI_EVENT_TRBS * 2 }>>(),
        XHCI_PAGE_SIZE,
    )?;
    let erst = xhci_dma_address(bank,
        core::ptr::addr_of_mut!(XHCI_ERST[bank].0) as u64,
        core::mem::size_of::<XhciAlignedU64<2>>(),
        64,
    )?;

    XHCI_ERST[bank].0[0] = event_ring;
    XHCI_ERST[bank].0[1] = XHCI_EVENT_TRBS as u64;

    // The controller is halted and all DMA buffers are initialized.
    // ERSTBA programming may fetch the segment table immediately, even
    // before USBCMD.RUN; allow PCI DMA before publishing its address.
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    if !set_pci_master(function,true) {
        return Err(UsbKbdError::InvalidMmio("xHCI cannot enable PCI DMA"));
    }
    mmio_write32(op, 0x30, dcbaa as u32);
    mmio_write32(op, 0x34, (dcbaa >> 32) as u32);
    mmio_write32(op, 0x18, command_ring as u32);
    mmio_write32(op, 0x1c, (command_ring >> 32) as u32);

    let interrupter = runtime.add(0x20);
    mmio_write32(interrupter, 0x00, 0x1);
    mmio_write32(interrupter, 0x04, 0);
    mmio_write32(interrupter, 0x08, 1);
    mmio_write32(interrupter, 0x10, erst as u32);
    mmio_write32(interrupter, 0x14, (erst >> 32) as u32);
    mmio_write32(interrupter, 0x18, event_ring as u32 | (1 << 3));
    mmio_write32(interrupter, 0x1c, (event_ring >> 32) as u32);
    Ok(())
}

/// Configure xHCI scratchpad buffers before the controller is started.
///
/// Mirage's early xHCI path uses the bounded static DMA arena ledger for the
/// scratchpad pointer array and buffers.  The pages are part of the kernel
/// image/BSS reservation, are page-aligned, accounted against the xHCI DMA
/// budget, and translated to DMA-visible physical addresses before they are
/// handed to the controller.
///
/// IOMMU assumption: this early boot driver does not program per-device IOMMU
/// mappings.  It therefore requires either no active IOMMU translation for the
/// xHCI PCI function or an existing identity/DMA mapping that makes these
/// physical addresses reachable by the controller before USBCMD.RUN is set.
/// Once Mirage grows a supervised DMA/IOMMU allocator, this static reservation
/// should move behind that capability-managed allocator.
unsafe fn configure_xhci_scratchpads(max_scratchpads: usize,bank:usize) -> Result<(), UsbKbdError> {
    XHCI_SCRATCHPAD_POINTERS[bank].0.fill(0);
    if max_scratchpads == 0 {
        XHCI_DCBAA[bank].0[0] = 0;
        return Ok(());
    }
    if max_scratchpads > XHCI_MAX_SCRATCHPADS {
        return Err(UsbKbdError::InvalidMmio(
            "xHCI scratchpad count exceeds reserved DMA capacity",
        ));
    }

    let pointer_array_virt = core::ptr::addr_of_mut!(XHCI_SCRATCHPAD_POINTERS[bank].0) as u64;
    if pointer_array_virt as usize & (XHCI_PAGE_SIZE - 1) != 0 {
        return Err(UsbKbdError::InvalidMmio(
            "xHCI scratchpad pointer array is not page aligned",
        ));
    }
    let pointer_array_bytes = max_scratchpads * core::mem::size_of::<u64>();
    let pointer_array_dma =
        xhci_dma_address(bank,pointer_array_virt, pointer_array_bytes, XHCI_PAGE_SIZE)?;

    let mut index = 0usize;
    while index < max_scratchpads {
        XHCI_SCRATCHPAD_BUFFERS[bank][index].0.fill(0);
        let buffer_virt = core::ptr::addr_of_mut!(XHCI_SCRATCHPAD_BUFFERS[bank][index].0) as u64;
        if buffer_virt as usize & (XHCI_PAGE_SIZE - 1) != 0 {
            return Err(UsbKbdError::InvalidMmio(
                "xHCI scratchpad buffer is not page aligned",
            ));
        }
        let buffer_dma = xhci_dma_address(bank,buffer_virt, XHCI_PAGE_SIZE, XHCI_PAGE_SIZE)?;
        XHCI_SCRATCHPAD_POINTERS[bank].0[index] = buffer_dma;
        index += 1;
    }

    XHCI_DCBAA[bank].0[0] = pointer_array_dma;
    Ok(())
}

unsafe fn xhci_dma_address(
    bank:usize,
    virtual_address: u64,
    bytes: usize,
    alignment: usize,
) -> Result<u64, UsbKbdError> {
    XHCI_EARLY_DMA_ARENA[bank].dma_for_static(virtual_address, bytes, alignment)
}

unsafe fn dma_address(virtual_address: u64) -> Result<u64, UsbKbdError> {
    let physical = try_dma_address(virtual_address).ok_or(UsbKbdError::DmaAllocationFailed)?;
    if physical & 7 != 0 { return Err(UsbKbdError::DmaAllocationFailed); }
    Ok(physical)
}

fn try_dma_address(virtual_address: u64) -> Option<u64> {
    crate::arch::x86_64::paging::translate_kernel_address(virtual_address)
}

unsafe fn submit_noop_command_and_wait(controller: &mut XhciController) -> Result<(), UsbKbdError> {
    submit_command_and_wait(
        controller,
        0,
        0,
        TRB_TYPE_NOOP_COMMAND,
        "xHCI No-Op command",
    )
    .map(|_| ())
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct DevicePath {root:u8, parent_slot:u8, downstream:u8, tt_slot:u8, tt_port:u8, multi_tt:bool}
impl DevicePath {
    fn direct(root:u8)->Self{Self{root,parent_slot:0,downstream:0,tt_slot:0,tt_port:0,multi_tt:false}}
    fn route(self)->u32{u32::from(self.downstream)}
}
unsafe fn enumerate_usb_device(
    controller: &mut XhciController, device_id: u8, port: u8,
) -> Result<UsbDeviceRecord, UsbEnumerationError> {
    let port_speed=read_port_speed(*controller,port);
    let speed_class=controller.protocols[port as usize].speed(port_speed);
    enumerate_usb_path(controller,device_id,DevicePath::direct(port),port_speed,speed_class)
}
unsafe fn enumerate_usb_path(controller:&mut XhciController,device_id:u8,path:DevicePath,
    port_speed:u8,speed_class:UsbSpeed)->Result<UsbDeviceRecord,UsbEnumerationError>{
    let port=path.root;
    if speed_class==UsbSpeed::Unknown{return Err(UsbEnumerationError::AddressDeviceFailed);}
    let slot_id = enable_slot(controller,controller.protocols[port as usize].slot_type)
        .map_err(|err| {
            crate::kprintln!("[usb scan] port {} Enable Slot: {}",port+1,err.message());
            UsbEnumerationError::AddressDeviceFailed
        })?;
    prepare_device_contexts(controller, device_id, slot_id, path, port_speed,speed_class)
        .map_err(|_| UsbEnumerationError::EndpointSetupFailed)?;
    address_device(controller, device_id, slot_id)
        .map_err(|err| {
            crate::kprintln!("[usb scan] port {} Address Device: {}",port+1,err.message());
            UsbEnumerationError::AddressDeviceFailed
        })?;

    if speed_class==UsbSpeed::Full {
        let mut first=[0u8;8];
        ep0_get_descriptor(controller,device_id,slot_id,1,0,&mut first)
            .map_err(|_|UsbEnumerationError::DescriptorReadFailed)?;
        if first[0]<18 || first[1]!=1 || !matches!(first[7],8|16|32|64) {
            return Err(UsbEnumerationError::DescriptorReadFailed);
        }
        if first[7]!=8 {
            evaluate_ep0_packet_size(controller,device_id,slot_id,first[7])
                .map_err(|_|UsbEnumerationError::EndpointSetupFailed)?;
        }
    }
    let mut device_descriptor = [0u8; 18];
    ep0_get_descriptor(controller, device_id, slot_id, 1, 0, &mut device_descriptor)
        .map_err(|_| UsbEnumerationError::DescriptorReadFailed)?;
    let parsed_device = parse_device_descriptor(&device_descriptor)
        .map_err(|_| UsbEnumerationError::DescriptorReadFailed)?;

    let mut config_header = [0u8; 9];
    ep0_get_descriptor(controller, device_id, slot_id, 2, 0, &mut config_header)
        .map_err(|_| UsbEnumerationError::DescriptorReadFailed)?;
    let total_length = u16::from_le_bytes([config_header[2], config_header[3]]) as usize;
    if total_length < 9 || total_length > 512 {
        return Err(UsbEnumerationError::DescriptorReadFailed);
    }
    let mut config_bytes = [0u8; 512];
    ep0_get_descriptor(
        controller,
        device_id,
        slot_id,
        2,
        0,
        &mut config_bytes[..total_length],
    )
    .map_err(|_| UsbEnumerationError::DescriptorReadFailed)?;
    let config = scan_configuration_descriptor(&config_bytes[..total_length])
        .map_err(|_| UsbEnumerationError::DescriptorReadFailed)?;

    crate::kprintln!(
        "USB DEVICE {} [OK: {:04x}:{:04x} port={} speed={}]",
        device_id,
        parsed_device.vendor_id,
        parsed_device.product_id,
        port + 1,
        port_speed
    );

    Ok(UsbDeviceRecord {
        id: device_id,
        slot_id,
        port,
        parent_slot:path.parent_slot,hub_port:path.downstream,active:true,class:parsed_device.class,
        hub_interface:config.hub_interface,
        vendor_id:parsed_device.vendor_id,product_id:parsed_device.product_id,
        endpoint_count: 1
            + u8::from(config.interrupt_in.is_some())
            + u8::from(config.mouse_interrupt_in.is_some())
            + config.report_hids.iter().flatten().filter(|h|h.endpoint.is_some()).count() as u8
            + u8::from(config.bulk_in.is_some())
            + u8::from(config.bulk_out.is_some()),
        port_speed,
        speed_class,
        hid_interface_number: config
            .hid_boot_keyboard
            .map(|interface| interface.number)
            .unwrap_or(0),
        interrupt_in_endpoint: config
            .interrupt_in
            .map(|endpoint| endpoint.address)
            .unwrap_or(0),
        interrupt_in_max_packet_size: config
            .interrupt_in
            .map(|endpoint| endpoint.max_packet_size)
            .unwrap_or(0),
        interrupt_in_interval: config
            .interrupt_in
            .map(|endpoint| endpoint.interval)
            .unwrap_or(0),
        interrupt_in_max_burst:config.interrupt_in.and_then(|ep|ep.max_burst),
        interrupt_in_bytes_per_interval:config.interrupt_in.and_then(|ep|ep.bytes_per_interval),
        configuration_value: config.configuration_value,
        is_hid_boot_keyboard_candidate: config.hid_boot_keyboard.is_some()
            && config.interrupt_in.is_some(),
        mouse_interface:config.hid_boot_mouse,
        mouse_interrupt_in:config.mouse_interrupt_in,
        report_hids:config.report_hids,
        storage_interface_number: config
            .mass_storage_bot
            .map(|interface| interface.number)
            .unwrap_or(0),
        bulk_in_endpoint: config.bulk_in.map(|endpoint| endpoint.address).unwrap_or(0),
        bulk_in_max_packet_size: config
            .bulk_in
            .map(|endpoint| endpoint.max_packet_size)
            .unwrap_or(0),
        bulk_in_max_burst: config.bulk_in.and_then(|endpoint| endpoint.max_burst),
        bulk_out_endpoint: config
            .bulk_out
            .map(|endpoint| endpoint.address)
            .unwrap_or(0),
        bulk_out_max_packet_size: config
            .bulk_out
            .map(|endpoint| endpoint.max_packet_size)
            .unwrap_or(0),
        bulk_out_max_burst: config.bulk_out.and_then(|endpoint| endpoint.max_burst),
        is_mass_storage_bot_candidate: config.mass_storage_bot.is_some()
            && config.bulk_in.is_some()
            && config.bulk_out.is_some(),
    })
}

unsafe fn enable_slot(controller: &mut XhciController,slot_type:u8) -> Result<u8, UsbKbdError> {
    submit_command_and_wait_raw(
        controller,
        0,
        0,
        ((TRB_TYPE_ENABLE_SLOT_COMMAND as u64)<<10)|((slot_type as u64)<<16),
        "xHCI Enable Slot command",
    )
    .and_then(|event| {
        if event.slot_id == 0 {
            Err(UsbKbdError::InvalidMmio("xHCI Enable Slot returned slot 0"))
        } else {
            Ok(event.slot_id)
        }
    })
}

unsafe fn evaluate_ep0_packet_size(
    c:&mut XhciController,device_id:u8,slot_id:u8,packet:u8
)->Result<(),UsbKbdError> {
    let index=(device_id-1) as usize;
    let input=&mut XHCI_INPUT_CONTEXTS[c.bank][index];
    input.0.fill(0);
    let stride=c.context_size as usize/8;
    for i in 0..stride {
        input.0[2*stride+i]=core::ptr::read_volatile(core::ptr::addr_of!(XHCI_DEVICE_CONTEXTS[c.bank][index].0[stride+i]));
    }
    // Evaluate Context accepts EP0's Add flag and new Max Packet Size.
    write_context_u32(c,input,0,1,1<<1);
    let old_word=(input.0[2*stride]>>32) as u32;
    write_context_u32(c,input,2,0,0);
    write_context_u32(c,input,2,1,(old_word&0xffff)|((packet as u32)<<16));
    let phys=dma_address(input.0.as_ptr() as u64)?;
    let event=submit_command_and_wait_raw(c,phys,0,(13<<10)|((slot_id as u64)<<24),"USB EP0 Evaluate Context")?;
    if event.slot_id!=slot_id {return Err(UsbKbdError::InvalidMmio("USB EP0 evaluation slot mismatch"));}
    Ok(())
}

unsafe fn address_device(
    controller: &mut XhciController,
    device_id: u8,
    slot_id: u8,
) -> Result<(), UsbKbdError> {
    let input_context = dma_address(core::ptr::addr_of_mut!(
        XHCI_INPUT_CONTEXTS[controller.bank][(device_id - 1) as usize].0
    ) as u64)?;
    let control = ((slot_id as u64) << 24) | ((TRB_TYPE_ADDRESS_DEVICE_COMMAND as u64) << 10) | 1;
    submit_command_and_wait_raw(
        controller,
        input_context,
        0,
        control,
        "xHCI Address Device command",
    )
    .and_then(|_| Ok(()))
}

#[derive(Clone, Copy)]
struct XhciCommandEvent {
    completion_code: u8,
    slot_id: u8,
}

unsafe fn submit_command_and_wait(
    controller: &mut XhciController,
    parameter: u64,
    status: u32,
    trb_type: u8,
    stage: &'static str,
) -> Result<XhciCommandEvent, UsbKbdError> {
    submit_command_and_wait_raw(
        controller,
        parameter,
        status,
        ((trb_type as u64) << 10) | 1,
        stage,
    )
}

unsafe fn submit_command_and_wait_raw(
    controller: &mut XhciController,
    parameter: u64,
    status: u32,
    control: u64,
    stage: &'static str,
) -> Result<XhciCommandEvent, UsbKbdError> {
    if controller.command_failed { return Err(UsbKbdError::InvalidMmio("xHCI command ring unavailable")); }
    controller.last_command_stage=stage;
    controller.last_command_error=None;
    controller.last_command_code=0;
    controller.last_event_control=0;controller.last_event_status=0;controller.last_event_pointer=0;
    let index = controller.command_index.min(30);
    let expected_dma=dma_address(core::ptr::addr_of!(XHCI_COMMAND_RING[controller.bank].0[index*2]) as u64)?;
    controller.expected_command_pointer=expected_dma;
    if index == 30 {
        XHCI_COMMAND_RING[controller.bank].0[63] = ((6u64) << 42) | (1u64 << 33) | (u64::from(controller.command_cycle) << 32);
    }
    let cycle_control = (control & !1) | u64::from(controller.command_cycle);
    XHCI_COMMAND_RING[controller.bank].0[index * 2] = parameter;
    XHCI_COMMAND_RING[controller.bank].0[index * 2 + 1] = ((status as u64) & 0xffff_ffff) | (cycle_control << 32);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    mmio_write32(controller.doorbells as *mut u8, 0, 0);
    let event=match wait_command_completion(controller,expected_dma,stage) {
        Ok(event)=>event,
        Err(error)=>{
            controller.last_command_error=Some(error);
            controller.command_failed=true;
            crate::kprintln!("[xhci command] bank={} failed stage={} reason={} USBSTS={:#x} event={:#x}/{:#x} ptr={:#x} expected={:#x}",
                controller.bank,stage,error.message(),mmio_read32(controller.op as *mut u8,4),
                controller.last_event_control,controller.last_event_status,controller.last_event_pointer,expected_dma);
            return Err(error);
        }
    };
    // A completed failed command has still consumed its ring slot.
    controller.command_index += 1;
    if controller.command_index >= 31 {
        controller.command_index = 0;
        controller.command_cycle = !controller.command_cycle;
    }
    controller.last_command_code=event.completion_code;
    if event.completion_code!=1 {
        controller.last_command_error=Some(UsbKbdError::InvalidMmio(stage));
        crate::kprintln!("[xhci command] bank={} {} slot={} cc={}",controller.bank,stage,event.slot_id,event.completion_code);
        return Err(UsbKbdError::InvalidMmio(stage));
    }
    Ok(event)
}

unsafe fn wait_command_completion(
    controller: &mut XhciController,
    expected_dma:u64,
    stage: &'static str,
) -> Result<XhciCommandEvent, UsbKbdError> {
    let first=mmio_read32(controller.runtime as *mut u8,0)&0x3fff;
    for count in 0..CONTROL_POLL_LIMIT {
        let event=core::ptr::addr_of!(XHCI_EVENT_RING[controller.bank].0[controller.event_index*2]);
        let event1=event.add(1).read_volatile();
        let status=event1 as u32;
        let control=(event1>>32) as u32;
        if control&1==u32::from(controller.event_cycle){
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            let typ=(control>>10)&63;
            let pointer=event.read_volatile();
            controller.last_event_control=control;
            controller.last_event_status=status;
            controller.last_event_pointer=pointer;
            if background_event(typ){acknowledge_event(controller)?;continue;}
            if typ==u32::from(TRB_TYPE_TRANSFER_EVENT){
                defer_transfer_event(controller,event1)?;continue;
            }
            if typ==u32::from(TRB_TYPE_COMMAND_COMPLETION_EVENT){
                let completion_code=(status>>24) as u8;
                let slot_id=(control>>24) as u8;
                acknowledge_event(controller)?;
                if pointer!=expected_dma{return Err(UsbKbdError::InvalidMmio("unexpected xHCI command completion"));}
                return Ok(XhciCommandEvent{completion_code,slot_id});
            }
            // A host-controller error or an unowned event must not silently
            // sit at the head of the ring until a timeout.
            return Err(UsbKbdError::InvalidMmio("unexpected xHCI event waiting for command"));
        }
        if count&127==0 {
            let now=mmio_read32(controller.runtime as *mut u8,0)&0x3fff;
            if control_deadline_elapsed(first,now){break;}
            if mmio_read32(controller.op as *mut u8,4)&(USBSTS_HCH|(1<<2)|(1<<12))!=0{
                return Err(UsbKbdError::InvalidMmio("xHCI halted or host controller error"));
            }
        }
        core::hint::spin_loop();
    }
    Err(UsbKbdError::Timeout(stage))
}

unsafe fn acknowledge_event(
    controller: &mut XhciController,
) -> Result<(), UsbKbdError> {
    controller.event_index += 1;
    if controller.event_index == XHCI_EVENT_TRBS {
        controller.event_index = 0;
        controller.event_cycle = !controller.event_cycle;
    }
    let erdp =
        dma_address(core::ptr::addr_of!(XHCI_EVENT_RING[controller.bank].0[controller.event_index * 2]) as u64)? | (1 << 3);
    let interrupter = (controller.runtime as *mut u8).add(0x20);
    mmio_write32(interrupter, 0x18, erdp as u32);
    mmio_write32(interrupter, 0x1c, (erdp >> 32) as u32);
    let sts = mmio_read32(controller.op as *mut u8, 0x04);
    let _ = sts;
    mmio_write32(controller.op as *mut u8, 0x04, USBSTS_EINT);
    Ok(())
}

unsafe fn prepare_device_contexts(
    controller: &XhciController,
    device_id: u8,
    slot_id: u8,
    path:DevicePath,
    port_speed: u8,
    speed_class:UsbSpeed,
) -> Result<(), UsbKbdError> {
    if device_id == 0 || device_id as usize > MAX_USB_DEVICES || slot_id == 0 || slot_id>controller.max_slots {
        return Err(UsbKbdError::InvalidMmio("invalid USB device slot"));
    }
    let index = (device_id - 1) as usize;
    XHCI_INPUT_CONTEXTS[controller.bank][index].0.fill(0);
    XHCI_DEVICE_CONTEXTS[controller.bank][index].0.fill(0);
    XHCI_EP0_TRANSFER_RINGS[controller.bank][index].0.fill(0);
    XHCI_EP0_DEQUEUE_INDEX[controller.bank][index] = 0;
    XHCI_EP0_CYCLE[controller.bank][index] = true;

    let device_context =
        dma_address(core::ptr::addr_of_mut!(XHCI_DEVICE_CONTEXTS[controller.bank][index].0) as u64)?;
    XHCI_DCBAA[controller.bank].0[slot_id as usize] = device_context;

    write_context_u32(controller, &mut XHCI_INPUT_CONTEXTS[controller.bank][index], 0, 0, 0);
    write_context_u32(controller, &mut XHCI_INPUT_CONTEXTS[controller.bank][index], 0, 1, 0x3);

    let route_string = path.route();
    let slot_info = route_string | ((port_speed as u32) << 20) | (u32::from(path.multi_tt)<<25) | (1 << 27);
    write_context_u32(controller, &mut XHCI_INPUT_CONTEXTS[controller.bank][index], 1, 0, slot_info);
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][index],
        1,
        1,
        (u32::from(path.root) + 1) << 16,
    );
    write_context_u32(controller,&mut XHCI_INPUT_CONTEXTS[controller.bank][index],1,2,
        u32::from(path.tt_slot)|(u32::from(path.tt_port)<<8));

    let ep0_ring_dma =
        dma_address(core::ptr::addr_of_mut!(XHCI_EP0_TRANSFER_RINGS[controller.bank][index].0) as u64)?;
    XHCI_EP0_TRANSFER_RINGS[controller.bank][index].0[62] = ep0_ring_dma;
    XHCI_EP0_TRANSFER_RINGS[controller.bank][index].0[63] = ((6u64) << 42) | (1u64 << 33) | (1u64 << 32);

    let ep0_type_control = 4u32 << 3;
    let ep0_packet = match speed_class { UsbSpeed::High=>64,UsbSpeed::Super=>512,_=>8 };
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][index],
        2,
        1,
        ep0_type_control | (3 << 1) | (ep0_packet << 16),
    );
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][index],
        2,
        2,
        (ep0_ring_dma as u32) | 1,
    );
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][index],
        2,
        3,
        (ep0_ring_dma >> 32) as u32,
    );
    write_context_u32(controller, &mut XHCI_INPUT_CONTEXTS[controller.bank][index], 2, 4, ep0_packet);
    Ok(())
}

fn write_context_u32<const N: usize>(
    controller: &XhciController,
    context: &mut XhciAlignedPageU64<N>,
    context_index: usize,
    dword: usize,
    value: u32,
) {
    let byte_offset = context_index * controller.context_size as usize + dword * 4;
    let word = byte_offset / 8;
    if word >= N {
        return;
    }
    if byte_offset & 4 == 0 {
        context.0[word] = (context.0[word] & 0xffff_ffff_0000_0000) | value as u64;
    } else {
        context.0[word] = (context.0[word] & 0x0000_0000_ffff_ffff) | ((value as u64) << 32);
    }
}

unsafe fn ep0_get_descriptor(
    controller: &mut XhciController,
    device_id: u8,
    slot_id: u8,
    descriptor_type: u8,
    descriptor_index: u8,
    out: &mut [u8],
) -> Result<(), UsbKbdError> {
    ep0_get_descriptor_recipient(controller,device_id,slot_id,descriptor_type,descriptor_index,None,out)
}
unsafe fn ep0_get_descriptor_recipient(
    controller:&mut XhciController,device_id:u8,slot_id:u8,descriptor_type:u8,descriptor_index:u8,
    interface:Option<u8>,out:&mut[u8]
)->Result<(),UsbKbdError>{
    ep0_control_read(controller,device_id,slot_id,if interface.is_some(){0x81}else{0x80},6,
        u16::from(descriptor_index)|(u16::from(descriptor_type)<<8),u16::from(interface.unwrap_or(0)),out)
}

unsafe fn ep0_control_read(controller:&mut XhciController,device_id:u8,slot_id:u8,
    request_type:u8,request:u8,value:u16,index_value:u16,out:&mut[u8])->Result<(),UsbKbdError>{
    if device_id==0 || device_id as usize>MAX_USB_DEVICES || out.is_empty() || out.len() > 512 {
        return Err(UsbKbdError::InvalidMmio("invalid descriptor buffer"));
    }
    let index = (device_id - 1) as usize;
    let buffer = &mut USB_DESCRIPTOR_BUFFER[controller.bank][index].0;
    buffer.fill(0);
    let buffer_dma = dma_address(buffer.as_mut_ptr() as u64)?;
    let (start,cycle)=reserve_ep0(controller,index,3)?;
    let ring = &mut XHCI_EP0_TRANSFER_RINGS[controller.bank][index].0;
    let setup = u64::from(request_type) | (u64::from(request)<<8)
        | (u64::from(value)<<16) | (u64::from(index_value)<<32) | ((out.len() as u64)<<48);
    ring[start * 2] = setup;
    ring[start * 2 + 1] = 8u64 | (((2u64 << 10) | (1u64 << 6) | (3u64 << 16) | cycle) << 32);
    ring[start * 2 + 2] = buffer_dma;
    ring[start * 2 + 3] = (out.len() as u64) | (((3u64 << 10) | (1u64 << 16) | cycle) << 32);
    ring[start * 2 + 4] = 0;
    ring[start * 2 + 5] = ((4u64 << 10) | (1u64 << 5) | cycle) << 32;
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    mmio_write32(
        (controller.doorbells as *mut u8).add(slot_id as usize * 4),
        0,
        1,
    );
    finish_ep0(controller,index,slot_id,start,3,"USB input control transfer")?;
    let bytes = core::slice::from_raw_parts(buffer.as_ptr() as *const u8, out.len());
    out.copy_from_slice(bytes);
    Ok(())
}

// Endpoint-zero controls execute under the controller lock. A completed
// status-stage TRB is required before ring reuse; unrelated HID completions
// are copied into a bounded per-controller deferred queue, then retired by
// the normal HID handler without acknowledging the event a second time.
unsafe fn reserve_ep0(c:&mut XhciController,index:usize,n:usize)->Result<(usize,u64),UsbKbdError>{
    if index>=MAX_USB_DEVICES || c.ep0_failed&(1u32<<index)!=0 || !(2..=3).contains(&n){
        return Err(UsbKbdError::InvalidMmio("EP0 unavailable"));
    }
    let ring=&mut XHCI_EP0_TRANSFER_RINGS[c.bank][index].0;
    let mut start=XHCI_EP0_DEQUEUE_INDEX[c.bank][index];
    let mut cycle=XHCI_EP0_CYCLE[c.bank][index];
    if start+n>31 {
        // Pad the unused tail with No-op Transfer TRBs; a control TD never
        // straddles the Link. There is no outstanding prior control TD.
        for i in start..31 {ring[i*2]=0;ring[i*2+1]=(8u64<<42)|(u64::from(cycle)<<32);}
        ring[63]=(6u64<<42)|(1<<33)|(u64::from(cycle)<<32);
        start=0;cycle=!cycle;
    }
    if start+n==31 {ring[63]=(6u64<<42)|(1<<33)|(u64::from(cycle)<<32);}
    XHCI_EP0_DEQUEUE_INDEX[c.bank][index]=start;
    XHCI_EP0_CYCLE[c.bank][index]=cycle;
    Ok((start,u64::from(cycle)))
}
unsafe fn finish_ep0(c:&mut XhciController,index:usize,slot:u8,start:usize,n:usize,stage:&'static str)->Result<(),UsbKbdError>{
    let expected=dma_address(core::ptr::addr_of!(XHCI_EP0_TRANSFER_RINGS[c.bank][index].0[(start+n-1)*2]) as u64)?;
    if let Err(e)=wait_transfer_completion(c,slot,expected,stage){
        c.ep0_failed|=1u32<<index;return Err(e);
    }
    let next=start+n;
    XHCI_EP0_DEQUEUE_INDEX[c.bank][index]=next%31;
    if next==31{XHCI_EP0_CYCLE[c.bank][index]=!XHCI_EP0_CYCLE[c.bank][index];}
    Ok(())
}
unsafe fn defer_transfer_event(c:&mut XhciController,word:u64)->Result<(),UsbKbdError>{
    let ep=((word>>48)&31) as u8;
    if c.runtime_events && ep>1 {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let pointer=core::ptr::read_volatile(core::ptr::addr_of!(XHCI_EVENT_RING[c.bank].0[c.event_index*2]));
        let free=c.deferred.iter_mut().find(|p|p.is_none()).ok_or(UsbKbdError::InvalidMmio("xHCI deferred transfer queue full"))?;
        *free=Some((pointer,word));
    }
    acknowledge_event(c)
}
unsafe fn wait_transfer_completion(
    controller: &mut XhciController, slot_id: u8, expected:u64,
    stage: &'static str,
) -> Result<(), UsbKbdError> {
    let first=mmio_read32(controller.runtime as *mut u8,0)&0x3fff;
    for count in 0..CONTROL_POLL_LIMIT {
        let event=core::ptr::addr_of!(XHCI_EVENT_RING[controller.bank].0[controller.event_index*2]);
        let word=event.add(1).read_volatile();
        let control=(word>>32) as u32;
        if control&1!=u32::from(controller.event_cycle){
            if count&127==0 {
                if control_deadline_elapsed(first,mmio_read32(controller.runtime as *mut u8,0)&0x3fff){break;}
                if mmio_read32(controller.op as *mut u8,4)&(USBSTS_HCH|(1<<2)|(1<<12))!=0 {
                    return Err(UsbKbdError::InvalidMmio("xHCI halted during EP0"));
                }
            }
            core::hint::spin_loop();continue;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let typ=(control>>10)&63;
        if background_event(typ){acknowledge_event(controller)?;continue;}
        if typ==32 {
            let slot=(control>>24) as u8;let ep=(control>>16)&31;
            if slot!=slot_id || ep!=1 {defer_transfer_event(controller,word)?;continue;}
            let pointer=event.read_volatile();acknowledge_event(controller)?;
            if pointer==expected && (word as u32)>>24==1 {return Ok(());}
            crate::kprintln!("[usb EP0] bank={} slot={} stage={} cc={} ptr={:#x} expected={:#x}",
                controller.bank,slot_id,stage,(word as u32)>>24,pointer,expected);
            return Err(UsbKbdError::InvalidMmio(stage));
        }
        if typ==33 && controller.command_failed {acknowledge_event(controller)?;continue;}
        return Err(UsbKbdError::InvalidMmio("unexpected xHCI EP0 event"));
    }
    Err(UsbKbdError::Timeout(stage))
}

unsafe fn ep0_control_no_data(
    controller: &mut XhciController,
    device_id: u8,
    slot_id: u8,
    request_type: u8,
    request: u8,
    value: u16,
    index_value: u16,
    stage: &'static str,
) -> Result<(), UsbKbdError> {
    if device_id==0 || device_id as usize>MAX_USB_DEVICES{return Err(UsbKbdError::InvalidMmio("EP0 device ID"));}
    let index = (device_id - 1) as usize;
    let (start,cycle)=reserve_ep0(controller,index,2)?;
    let ring = &mut XHCI_EP0_TRANSFER_RINGS[controller.bank][index].0;
    let setup = (request_type as u64)
        | ((request as u64) << 8)
        | ((value as u64) << 16)
        | ((index_value as u64) << 32);
    ring[start * 2] = setup;
    ring[start * 2 + 1] = 8u64 | (((2u64 << 10) | (1u64 << 6) | cycle) << 32);
    ring[start * 2 + 2] = 0;
    ring[start * 2 + 3] = ((4u64 << 10) | (1u64 << 16) | (1u64 << 5) | cycle) << 32;
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    mmio_write32(
        (controller.doorbells as *mut u8).add(slot_id as usize * 4),
        0,
        1,
    );
    finish_ep0(controller,index,slot_id,start,2,stage)
}

unsafe fn configure_hid_endpoint(controller:&mut XhciController,hid:&mut HidDeviceRecord)
    ->Result<bool,UsbKbdError>{
    if hid.report_descriptor_len!=0 {
        let mut descriptor=[0u8;512];
        let n=usize::from(hid.report_descriptor_len);
        if n>descriptor.len(){return Ok(false);}
        ep0_get_descriptor_recipient(controller,hid.device_id,hid.slot_id,0x22,0,
            Some(hid.interface_number),&mut descriptor[..n])?;
        let Some(layout)=parse_mouse_descriptor(&descriptor[..n]) else{return Ok(false);};
        hid.mouse_layout=Some(layout);
        if usize::from(layout.report_bytes)>hid_report_length(hid) {hid.mouse_layout=None;return Ok(false);}
        crate::kprintln!("[usb] relative report mouse: slot={} iface={} report_id={} bytes={}",
            hid.slot_id,hid.interface_number,layout.report_id,layout.report_bytes);
        // Non-boot HID interfaces do not accept SET_PROTOCOL. They start in
        // report protocol, and the descriptor declares their actual format.
    }else{
        ep0_control_no_data(controller,hid.device_id,hid.slot_id,0x21,11,0,
            u16::from(hid.interface_number),"HID Set Protocol boot")?;
    }
    configure_interrupt_in_endpoint_context(controller,hid)?;
    Ok(true)
}

// xHCI Interval is exponential, unlike USB2 full/low-speed bInterval,
// and interrupt endpoints require Max ESIT Payload in addition to MPS.
fn hid_interrupt_parameters(speed:UsbSpeed,packet:u16,interval:u8,burst:Option<u8>,bytes:Option<u16>,minimum:u16)
    ->Option<(u32,u16)> {
    if packet<minimum || interval==0 {return None;}
    match speed {
        UsbSpeed::Low|UsbSpeed::Full=>{
            if packet>if speed==UsbSpeed::Low{8}else{64} || burst.is_some(){return None;}
            Some(((31-(interval as u32).leading_zeros())+3,packet))
        }
        UsbSpeed::High=>{
            if packet>1024 || interval>16 || burst.is_some(){return None;}
            Some((interval as u32-1,packet))
        }
        UsbSpeed::Super=>{
            // Early boot HID uses one transaction per service interval.
            let bytes=bytes?;
            if packet>1024 || interval>16 || burst!=Some(0) || bytes<minimum || bytes>packet{return None;}
            Some((interval as u32-1,bytes))
        }
        _=>None,
    }
}

unsafe fn configure_interrupt_in_endpoint_context(
    controller: &mut XhciController,
    hid: &HidDeviceRecord,
) -> Result<(), UsbKbdError> {
    let device_index = (hid.device_id - 1) as usize;
    let endpoint_number = (hid.interrupt_in_endpoint & 0x0f) as usize;
    if endpoint_number == 0 || endpoint_number > 15 || hid.interrupt_in_endpoint&0x80==0 {
        return Err(UsbKbdError::InvalidMmio("invalid HID interrupt endpoint"));
    }
    let endpoint_context_index = endpoint_number * 2 + 1;
    // Input context has a control context before the slot and endpoint contexts.
    let input_endpoint_index = endpoint_context_index + 1;
    XHCI_INPUT_CONTEXTS[controller.bank][device_index].0.fill(0);
    let stride = controller.context_size as usize / 8;
    for i in 0..stride {
        XHCI_INPUT_CONTEXTS[controller.bank][device_index].0[stride+i] = core::ptr::read_volatile(core::ptr::addr_of!(XHCI_DEVICE_CONTEXTS[controller.bank][device_index].0[i]));
    }
    let slot_word = XHCI_INPUT_CONTEXTS[controller.bank][device_index].0[stride] as u32;
    write_context_u32(controller, &mut XHCI_INPUT_CONTEXTS[controller.bank][device_index], 1, 0,
        (slot_word & !(31 << 27)) | (((endpoint_context_index as u32).max(slot_word >> 27)) << 27));
    write_context_u32(controller, &mut XHCI_INPUT_CONTEXTS[controller.bank][device_index], 1, 3, 0);
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][device_index],
        0,
        1,
        1 | (1u32 << endpoint_context_index),
    );
    let dma_index=hid.dma_index;
    XHCI_INTERRUPT_IN_RINGS[controller.bank][dma_index].0.fill(0);
    XHCI_INTERRUPT_IN_DEQUEUE_INDEX[controller.bank][dma_index]=0;
    XHCI_INTERRUPT_IN_CYCLE[controller.bank][dma_index]=true;
    USB_INTERRUPT_REPORT_BUFFER[controller.bank][dma_index].0.fill(0);
    let ring_dma =
        dma_address(core::ptr::addr_of_mut!(XHCI_INTERRUPT_IN_RINGS[controller.bank][dma_index].0) as u64)?;
    XHCI_INTERRUPT_IN_RINGS[controller.bank][dma_index].0[62] = ring_dma;
    XHCI_INTERRUPT_IN_RINGS[controller.bank][dma_index].0[63] = ((6u64) << 42) | (1u64 << 33) | (1u64 << 32);
    let (interval,max_esit)=hid_interrupt_parameters(hid.speed_class,hid.max_packet_size,
        hid.interval,hid.max_burst,hid.bytes_per_interval,
        if hid.boot_keyboard{8}else{hid.mouse_layout.map_or(3,|l|u16::from(l.report_bytes))})
        .ok_or(UsbKbdError::InvalidMmio("unsupported USB HID interrupt parameters"))?;
    let ep_type_interrupt_in = 7u32 << 3;
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][device_index],
        input_endpoint_index,
        0,
        interval << 16,
    );
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][device_index],
        input_endpoint_index,
        1,
        ep_type_interrupt_in | (3 << 1) | ((hid.max_packet_size as u32) << 16),
    );
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][device_index],
        input_endpoint_index,
        2,
        (ring_dma as u32) | 1,
    );
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][device_index],
        input_endpoint_index,
        3,
        (ring_dma >> 32) as u32,
    );
    write_context_u32(
        controller,
        &mut XHCI_INPUT_CONTEXTS[controller.bank][device_index],
        input_endpoint_index,
        4,
        ((max_esit as u32)<<16)|(hid_report_length(hid) as u32),
    );
    let input_context =
        dma_address(core::ptr::addr_of_mut!(XHCI_INPUT_CONTEXTS[controller.bank][device_index].0) as u64)?;
    let control =
        ((hid.slot_id as u64) << 24) | ((TRB_TYPE_CONFIGURE_ENDPOINT_COMMAND as u64) << 10) | 1;
    let event=submit_command_and_wait_raw(
        controller,
        input_context,
        0,
        control,
        "xHCI Configure HID Endpoint command",
    )?;
    if event.slot_id!=hid.slot_id{return Err(UsbKbdError::InvalidMmio("HID configure slot mismatch"));}
    Ok(())
}

fn hid_report_length(hid:&HidDeviceRecord)->usize{
    if hid.boot_keyboard {8}
    else if hid.report_descriptor_len!=0 {
        usize::from(hid.max_packet_size.min(hid.bytes_per_interval.unwrap_or(hid.max_packet_size)))
            .min(MAX_REPORT_BYTES)
    } else {usize::from(hid.max_packet_size.min(8))}
}

unsafe fn prime_interrupt_in_transfer(
    controller: &mut XhciController,
    hid: &HidDeviceRecord,
) -> Result<(), UsbKbdError> {
    let index = hid.dma_index;
    let ring = &mut XHCI_INTERRUPT_IN_RINGS[controller.bank][index].0;
    let start = XHCI_INTERRUPT_IN_DEQUEUE_INDEX[controller.bank][index].min(30);
    let cycle = u64::from(XHCI_INTERRUPT_IN_CYCLE[controller.bank][index]);
    let report = &mut USB_INTERRUPT_REPORT_BUFFER[controller.bank][index].0;
    report.fill(0);
    let report_dma = dma_address(report.as_mut_ptr() as u64)?;
    if start == 30 { ring[63] = (6u64 << 42) | (1 << 33) | (cycle << 32); }
    ring[start * 2] = report_dma;
    ring[start * 2 + 1] = (hid_report_length(hid) as u64) | (((1u64 << 10) | (1u64 << 5) | (1u64<<2) | cycle) << 32);
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    mmio_write32(
        (controller.doorbells as *mut u8).add(hid.slot_id as usize * 4),
        0,
        u32::from(hid.interrupt_in_endpoint & 0x0f) * 2 + 1,
    );
    Ok(())
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum AsyncEventRoute { Ignore, Hid(usize), Storage, Unknown }

fn route_async_event(control:u32,command_failed:bool,active_storage:Option<(u8,u8)>,
    hids:&[Option<HidDeviceRecord>])->AsyncEventRoute {
    let typ=(control>>10)&63;
    let slot=(control>>24) as u8;
    let ep=((control>>16)&31) as u8;
    if background_event(typ) || (typ==33 && command_failed){return AsyncEventRoute::Ignore;}
    if typ!=32{return AsyncEventRoute::Unknown;}
    if active_storage==Some((slot,ep)){return AsyncEventRoute::Storage;}
    if let Some(i)=hids.iter().position(|h|h.is_some_and(|h|
        h.polling_live && h.slot_id==slot && (h.interrupt_in_endpoint&15)*2+1==ep)){
        return AsyncEventRoute::Hid(i);
    }
    // No synchronous command/control waiter is active in this path.
    // Unowned completions of abandoned other slots may be retired. Never
    // consume a completion for a different endpoint of the active disk.
    if active_storage.is_none_or(|(s,_)|s!=slot){AsyncEventRoute::Ignore}
    else{AsyncEventRoute::Unknown}
}

/// Single event-ring consumer for the runtime. BOT owns its exact slot/DCI
/// while waiting, HID owns only its interrupt IN endpoint. No polling path
/// can acknowledge a pending storage completion.
unsafe fn service_async_event(c:&mut XhciController,hids:&mut[Option<HidDeviceRecord>],
    active_storage:Option<(u8,u8)>)->Result<bool,UsbKbdError>{
    retire_deferred(c,hids);
    let event=core::ptr::addr_of!(XHCI_EVENT_RING[c.bank].0).cast::<u64>().add(c.event_index*2);
    let word=event.add(1).read_volatile();
    let control=(word>>32) as u32;
    if control&1 != u32::from(c.event_cycle){return Ok(false);}
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    if (control>>10)&63==37 {
        c.last_event_control=control;c.last_event_status=word as u32;c.last_event_pointer=event.read_volatile();
        c.command_failed=true;c.last_command_error=Some(UsbKbdError::InvalidMmio("xHCI host controller event"));
        acknowledge_event(c)?;
        return Err(UsbKbdError::InvalidMmio("xHCI host controller event"));
    }
    match route_async_event(control,c.command_failed,active_storage,hids){
        AsyncEventRoute::Ignore=>{acknowledge_event(c)?;Ok(true)}
        AsyncEventRoute::Hid(i)=>{
            let pointer=event.read_volatile();
            acknowledge_event(c)?;
            if let Some(hid)=hids[i].as_mut(){handle_hid_completion(c,hid,pointer,word)?;}
            Ok(true)
        }
        _=>Ok(false),
    }
}

fn pointer_source(bank:usize,index:usize)->usize{1+bank*MAX_HID_DEVICES+index}

unsafe fn handle_hid_completion(c:&mut XhciController,hid:&mut HidDeviceRecord,pointer:u64,word:u64)->Result<(),UsbKbdError>{
            if !hid.polling_live{return Ok(());}
            let index=hid.dma_index;
            let requested=hid_report_length(hid);
            let head=XHCI_INTERRUPT_IN_DEQUEUE_INDEX[c.bank][index];
            let expected=dma_address(core::ptr::addr_of!(XHCI_INTERRUPT_IN_RINGS[c.bank][index].0[head*2]) as u64);
            let status=word as u32;
            let completion=(status>>24) as u8;
            let residual=(status&0x00ff_ffff) as usize;
            if expected!=Ok(pointer) || residual>requested ||
                !((completion==1 && residual==0) || completion==13){
                // An optional HID failure must never poison the root disk.
                hid.polling_live=false;
                crate::kprintln!("[usb] HID interrupt endpoint stopped: slot={} cc={} residue={}",hid.slot_id,completion,residual);
            }else{
                let bytes=core::slice::from_raw_parts(USB_INTERRUPT_REPORT_BUFFER[c.bank][index].0.as_ptr().cast::<u8>(),requested-residual);
                hid.reports_seen=hid.reports_seen.saturating_add(1);
                if hid.boot_keyboard{
                    if residual==0 {
                        if let Some(report)=decode_boot_keyboard_report(bytes){
                            if !report.keys.iter().any(|&key|matches!(key,1..=3)){
                                for event in diff_hid_boot_reports_with_locks(hid.previous_report,report,&mut hid.keyboard_locks).into_iter().flatten(){
                                    publish_keyboard_event(event);
                                }
                                hid.previous_report=report;
                            }
                        }
                    }
                }else{
                    let decoded=if let Some(layout)=hid.mouse_layout{layout.decode(bytes)}
                        else if hid.report_descriptor_len==0{decode_boot_mouse_report(bytes)}else{None};
                    if let Some(sample)=decoded{crate::kernel::input::publish_pointer(pointer_source(c.bank,index),sample,false);}
                    else{hid.reports_ignored=hid.reports_ignored.saturating_add(1);}
                }
                XHCI_INTERRUPT_IN_DEQUEUE_INDEX[c.bank][index]=(head+1)%31;
                if head==30{XHCI_INTERRUPT_IN_CYCLE[c.bank][index]=!XHCI_INTERRUPT_IN_CYCLE[c.bank][index];}
                if prime_interrupt_in_transfer(c,hid).is_err(){hid.polling_live=false;}
            }
            if !hid.polling_live{
                // Release modifiers and down keys rather than leave the
                // terminal in a stuck-shift or control state.
                for event in diff_hid_boot_reports(hid.previous_report,HidBootKeyboardReport::default()).into_iter().flatten(){
                    publish_keyboard_event(event);
                }
                hid.previous_report=HidBootKeyboardReport::default();
                hid.keyboard_locks=0;
                if !hid.boot_keyboard {crate::kernel::input::mark_pointer_online(pointer_source(c.bank,index),false);}
            }
    Ok(())
}

unsafe fn retire_deferred(c:&mut XhciController,hids:&mut[Option<HidDeviceRecord>]){
    for i in 0..c.deferred.len(){
        let Some((pointer,word))=c.deferred[i].take() else{continue;};
        if let AsyncEventRoute::Hid(index)=route_async_event((word>>32) as u32,c.command_failed,None,hids){
            if let Some(hid)=hids[index].as_mut(){
                let head=XHCI_INTERRUPT_IN_DEQUEUE_INDEX[c.bank][hid.dma_index];
                let expected=dma_address(core::ptr::addr_of!(XHCI_INTERRUPT_IN_RINGS[c.bank][hid.dma_index].0[head*2]) as u64);
                // Deferred events from a disabled slot can never be routed
                // to a newly admitted endpoint using a different DMA ring.
                if expected==Ok(pointer){let _=handle_hid_completion(c,hid,pointer,word);}
            }
        }
    }
}

pub(crate) fn hid_diagnostics(out:&mut impl core::fmt::Write)->core::fmt::Result{
    if let Some(stack)=USB_DRIVER_STACK.try_lock(){
        topology::diagnostics(&stack,out)?;
    }else{writeln!(out,"usb_primary: busy")?;}
    topology::peer_diagnostics(out)
}

pub fn poll_configured_hid_keyboards(){
    if let Some(mut stack)=USB_DRIVER_STACK.try_lock(){topology::poll_stack(&mut stack);}
    topology::poll_peers();
}

fn decode_boot_mouse_report(bytes:&[u8])->Option<crate::kernel::input::RelativePointer>{
    if bytes.len()<3{return None;}
    Some(crate::kernel::input::RelativePointer{buttons:bytes[0]&7,
        dx:i16::from(bytes[1] as i8),dy:i16::from(bytes[2] as i8)})
}

pub fn decode_boot_keyboard_report(bytes: &[u8]) -> Option<HidBootKeyboardReport> {
    if bytes.len() < 8 {
        return None;
    }
    Some(HidBootKeyboardReport {
        modifiers: bytes[0],
        reserved: bytes[1],
        keys: [bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]],
    })
}

unsafe fn validate_root_hub_register_access(controller: XhciController) -> Result<(), UsbKbdError> {
    if controller.max_ports == 0 {
        return Err(UsbKbdError::InvalidMmio("root hub reports zero ports"));
    }
    let last_port = controller.max_ports - 1;
    let _ = mmio_read32(controller.op as *mut u8, portsc_offset(0));
    let _ = mmio_read32(controller.op as *mut u8, portsc_offset(last_port));
    Ok(())
}

unsafe fn port_connected(controller: XhciController, port: u8) -> Result<bool, UsbKbdError> {
    let portsc = mmio_read32(controller.op as *mut u8, portsc_offset(port));
    Ok(portsc & PORTSC_CCS != 0)
}

unsafe fn reset_connected_port(controller: XhciController, port: u8) -> Result<(), UsbKbdError> {
    reset_port(controller,port,controller.protocols[port as usize])
}

unsafe fn read_port_speed(controller: XhciController, port: u8) -> u8 {
    let portsc = mmio_read32(controller.op as *mut u8, portsc_offset(port));
    ((portsc >> 10) & 0x0f) as u8
}

// xHCI 1.2 sections 4.19.5/4.19.5.1: even an enabled SuperSpeed port
// may still contain a configured device after the host controller reset.
// A hot reset (PR) returns it to address zero; a warm reset (WPR) also
// retrains a disabled SS link. WPR itself always reads zero.
fn port_reset_request(portsc:u32,protocol:PortProtocol)->u32 {
    let speed=((portsc>>10)&15) as u8;
    let usb3=protocol.major==3 || protocol.speed(speed)==UsbSpeed::Super;
    if usb3 && portsc&PORTSC_PED==0 {PORTSC_WPR} else {PORTSC_PR}
}
fn port_reset_finished(portsc:u32,warm:bool)->bool {
    portsc&PORTSC_PR==0 && portsc&PORTSC_PRC!=0 &&
        (!warm || portsc&PORTSC_WRC!=0) &&
        portsc&(PORTSC_CCS|PORTSC_PED)==(PORTSC_CCS|PORTSC_PED) &&
        (portsc>>5)&15==0
}

// Use MFINDEX (125 us) for the recovery interval; never spin forever when
// the controller clock stalls. A fresh reset completion is mandatory.
unsafe fn wait_usb_frames(controller:XhciController,frames:u32)->Result<(),UsbKbdError>{
    let first=mmio_read32(controller.runtime as *mut u8,0)&0x3fff;
    for _ in 0..10_000_000 {
        let now=mmio_read32(controller.runtime as *mut u8,0)&0x3fff;
        if now.wrapping_sub(first)&0x3fff>=frames{return Ok(());}
        core::hint::spin_loop();
    }
    Err(UsbKbdError::Timeout("USB port reset recovery clock"))
}
unsafe fn reset_port(controller:XhciController,port:u8,protocol:PortProtocol)->Result<(),UsbKbdError>{
    let op=controller.op as *mut u8;
    let offset=portsc_offset(port);
    let portsc=mmio_read32(op,offset);
    if portsc&PORTSC_CCS==0{return Err(UsbKbdError::InvalidMmio("port reset target disconnected"));}
    // Do not issue a second reset while the first is active.
    if portsc&PORTSC_PR!=0 {
        wait_port_bit(op,offset,PORTSC_PR,false,"port already resetting")?;
    }
    let before=mmio_read32(op,offset);
    let request=port_reset_request(before,protocol);
    let usb3=protocol.major==3 || protocol.speed(((before>>10)&15) as u8)==UsbSpeed::Super;
    let changes=PORTSC_PRC | if usb3 {PORTSC_WRC}else{0};
    // Clear old completion before issuing reset; never echo PED or other W1C bits.
    mmio_write32(op,offset,PORTSC_PP|changes);
    if mmio_read32(op,offset)&changes!=0 {
        return Err(UsbKbdError::InvalidMmio("USB stale port reset completion"));
    }
    mmio_write32(op,offset,PORTSC_PP|request);
    for _ in 0..10_000_000 {
        let status=mmio_read32(op,offset);
        if port_reset_finished(status,request==PORTSC_WPR){
            mmio_write32(op,offset,PORTSC_PP|changes);
            // USB2 requires recovery after reset; the same bounded delay
            // avoids racing address assignment on slower SuperSpeed devices.
            wait_usb_frames(controller,80)?;
            if mmio_read32(op,offset)&(PORTSC_CCS|PORTSC_PED)!=(PORTSC_CCS|PORTSC_PED){
                return Err(UsbKbdError::InvalidMmio("USB port disconnected after reset"));
            }
            return Ok(());
        }
        core::hint::spin_loop();
    }
    crate::kprintln!("[usb scan] port={} reset request={:#x} PORTSC={:#x}",port+1,request,mmio_read32(op,offset));
    Err(UsbKbdError::Timeout("USB port reset completion"))
}

const fn portsc_offset(port: u8) -> usize {
    PORT_REGISTER_BASE + (port as usize * PORT_REGISTER_STRIDE)
}

unsafe fn wait_command_clear(
    op: *mut u8,
    bit: u32,
    stage: &'static str,
) -> Result<(), UsbKbdError> {
    let mut wait = 0usize;
    while wait < WAIT_LIMIT {
        if mmio_read32(op, 0x00) & bit == 0 {
            return Ok(());
        }
        core::hint::spin_loop();
        wait += 1;
    }
    Err(UsbKbdError::Timeout(stage))
}

unsafe fn wait_status(
    op: *mut u8,
    bit: u32,
    set: bool,
    stage: &'static str,
) -> Result<(), UsbKbdError> {
    let mut wait = 0usize;
    while wait < WAIT_LIMIT {
        let present = mmio_read32(op, 0x04) & bit != 0;
        if present == set {
            return Ok(());
        }
        core::hint::spin_loop();
        wait += 1;
    }
    Err(UsbKbdError::Timeout(stage))
}

unsafe fn wait_port_bit(
    op: *mut u8,
    offset: usize,
    bit: u32,
    set: bool,
    stage: &'static str,
) -> Result<(), UsbKbdError> {
    let mut wait = 0usize;
    while wait < WAIT_LIMIT {
        let present = mmio_read32(op, offset) & bit != 0;
        if present == set {
            return Ok(());
        }
        core::hint::spin_loop();
        wait += 1;
    }
    Err(UsbKbdError::Timeout(stage))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XhciTrb {
    pub parameter: u64,
    pub status: u32,
    pub control: u32,
}

impl XhciTrb {
    pub const fn new(parameter: u64, status: u32, trb_type: u8, cycle: bool) -> Self {
        let mut control = (trb_type as u32) << 10;
        if cycle {
            control |= 1;
        }
        Self {
            parameter,
            status,
            control,
        }
    }

    pub const fn trb_type(self) -> u8 {
        ((self.control >> 10) & 0x3f) as u8
    }

    pub const fn cycle(self) -> bool {
        self.control & 1 != 0
    }

    pub const fn words(self) -> [u32; 4] {
        [
            self.parameter as u32,
            (self.parameter >> 32) as u32,
            self.status,
            self.control,
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XhciRingCursor {
    index: usize,
    cycle: bool,
    capacity: usize,
}

impl XhciRingCursor {
    pub const fn new(capacity: usize) -> Self {
        Self {
            index: 0,
            cycle: true,
            capacity,
        }
    }

    pub const fn index(self) -> usize {
        self.index
    }
    pub const fn cycle(self) -> bool {
        self.cycle
    }

    pub fn advance(&mut self) {
        if self.capacity == 0 {
            return;
        }
        self.index += 1;
        if self.index >= self.capacity {
            self.index = 0;
            self.cycle = !self.cycle;
        }
    }
}

pub const TRB_TYPE_NOOP_COMMAND: u8 = 23;
pub const TRB_TYPE_ENABLE_SLOT_COMMAND: u8 = 9;
pub const TRB_TYPE_ADDRESS_DEVICE_COMMAND: u8 = 11;
pub const TRB_TYPE_CONFIGURE_ENDPOINT_COMMAND: u8 = 12;
pub const TRB_TYPE_COMMAND_COMPLETION_EVENT: u8 = 33;
pub const TRB_TYPE_TRANSFER_EVENT: u8 = 32;
pub const TRB_TYPE_PORT_STATUS_CHANGE_EVENT: u8 = 34;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbDeviceDescriptor {
    pub vendor_id: u16,
    pub product_id: u16,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub max_packet_size_ep0: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbInterfaceDescriptor {
    pub number: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbEndpointDescriptor {
    pub address: u8,
    pub attributes: u8,
    pub max_packet_size: u16,
    pub interval: u8,
    /// SuperSpeed Endpoint Companion descriptor bMaxBurst, if present.
    pub max_burst: Option<u8>,
    pub bytes_per_interval:Option<u16>,
}

impl UsbEndpointDescriptor {
    pub const fn is_interrupt_in(self) -> bool {
        self.address & 0x80 != 0 && self.attributes & 0x03 == 0x03
    }

    pub const fn is_bulk_in(self) -> bool {
        self.address & 0x80 != 0 && self.attributes & 0x03 == 0x02
    }

    pub const fn is_bulk_out(self) -> bool {
        self.address & 0x80 == 0 && self.attributes & 0x03 == 0x02
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportHidCandidate {
    interface:UsbInterfaceDescriptor,
    endpoint:Option<UsbEndpointDescriptor>,
    descriptor_len:u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbConfigurationScan {
    pub total_length: u16,
    pub configuration_value: u8,
    pub hid_boot_keyboard: Option<UsbInterfaceDescriptor>,
    pub interrupt_in: Option<UsbEndpointDescriptor>,
    pub hid_boot_mouse: Option<UsbInterfaceDescriptor>,
    pub mouse_interrupt_in: Option<UsbEndpointDescriptor>,
    pub report_hids: [Option<ReportHidCandidate>;MAX_HID_DEVICES],
    pub hub_interface:Option<UsbInterfaceDescriptor>,
    pub mass_storage_bot: Option<UsbInterfaceDescriptor>,
    pub bulk_in: Option<UsbEndpointDescriptor>,
    pub bulk_out: Option<UsbEndpointDescriptor>,
}

pub fn parse_device_descriptor(bytes: &[u8]) -> Result<UsbDeviceDescriptor, DriverError> {
    if bytes.len() < 18 || bytes[0] < 18 || bytes[1] != 1 {
        return Err(DriverError::DescriptorMalformed);
    }
    Ok(UsbDeviceDescriptor {
        vendor_id: u16::from_le_bytes([bytes[8], bytes[9]]),
        product_id: u16::from_le_bytes([bytes[10], bytes[11]]),
        class: bytes[4],
        subclass: bytes[5],
        protocol: bytes[6],
        max_packet_size_ep0: bytes[7],
    })
}

pub fn scan_configuration_descriptor(bytes: &[u8]) -> Result<UsbConfigurationScan, DriverError> {
    if bytes.len() < 9 || bytes[0] < 9 || bytes[1] != 2 {
        return Err(DriverError::DescriptorMalformed);
    }
    let total_length = u16::from_le_bytes([bytes[2], bytes[3]]);
    if total_length as usize > bytes.len() || total_length < 9 {
        return Err(DriverError::DescriptorMalformed);
    }

    let mut scan = UsbConfigurationScan {
        total_length,
        configuration_value: bytes[5],
        hid_boot_keyboard: None,
        interrupt_in: None,
        hid_boot_mouse: None,
        mouse_interrupt_in:None,
        report_hids:[None;MAX_HID_DEVICES],
        hub_interface:None,
        mass_storage_bot: None,
        bulk_in: None,
        bulk_out: None,
    };
    let mut offset = 0usize;
    let mut interface_kind = 0u8;
    let mut report_index=None;
    let mut last_bulk = None;
    let mut last_hid=false;
    while offset < total_length as usize {
        let remaining = total_length as usize - offset;
        if remaining < 2 {
            return Err(DriverError::DescriptorMalformed);
        }
        let length = bytes[offset] as usize;
        let descriptor_type = bytes[offset + 1];
        if length < 2 || length > remaining {
            return Err(DriverError::DescriptorMalformed);
        }
        if descriptor_type != 0x30 { last_bulk = None;last_hid=false; }
        match descriptor_type {
            4 if length >= 9 => {
                interface_kind = 0;
                report_index=None;
                let interface = UsbInterfaceDescriptor {
                    number: bytes[offset + 2],
                    class: bytes[offset + 5],
                    subclass: bytes[offset + 6],
                    protocol: bytes[offset + 7],
                };
                if bytes[offset+3]==0 && interface.class==9 && scan.hub_interface.is_none(){
                    scan.hub_interface=Some(interface);
                }
                if bytes[offset+3] == 0 && scan.hid_boot_keyboard.is_none() && interface.class == 0x03
                    && interface.subclass == 0x01
                    && interface.protocol == 0x01
                {
                    scan.hid_boot_keyboard = Some(interface);
                    interface_kind = 1;
                }
                if bytes[offset+3] == 0 && scan.hid_boot_mouse.is_none() && interface.class==3
                    && interface.subclass==1 && interface.protocol==2 {
                    scan.hid_boot_mouse=Some(interface);
                    interface_kind=3;
                }
                if bytes[offset+3]==0 && interface_kind==0 && interface.class==3
                    && (interface.subclass==0 || (interface.subclass==1 && interface.protocol==0)) {
                    if let Some(index)=scan.report_hids.iter().position(Option::is_none){
                        scan.report_hids[index]=Some(ReportHidCandidate{interface,endpoint:None,descriptor_len:0});
                        report_index=Some(index);interface_kind=4;
                    }
                }
                if bytes[offset+3] == 0 && scan.mass_storage_bot.is_none() && interface.class == 0x08
                    && interface.subclass == 0x06
                    && interface.protocol == 0x50
                {
                    scan.mass_storage_bot = Some(interface);
                    interface_kind = 2;
                }
            }
            0x21 if interface_kind==4 && length>=6=>{
                if let Some(index)=report_index{
                    let count=usize::from(bytes[offset+5]);
                    if 6+count*3>length{return Err(DriverError::DescriptorMalformed);}
                    for i in 0..count{
                        let at=offset+6+i*3;
                        if bytes[at]==0x22{
                            let n=u16::from_le_bytes([bytes[at+1],bytes[at+2]]);
                            if n!=0 && n<=512{
                                if let Some(h)=scan.report_hids[index].as_mut(){h.descriptor_len=n;}
                            }
                            break;
                        }
                    }
                }
            }
            5 if length >= 7 => {
                let endpoint = UsbEndpointDescriptor {
                    address: bytes[offset + 2],
                    attributes: bytes[offset + 3],
                    max_packet_size: u16::from_le_bytes([bytes[offset + 4], bytes[offset + 5]]),
                    interval: bytes[offset + 6],
                    max_burst: None,
                    bytes_per_interval:None,
                };
                if interface_kind == 1 && endpoint.is_interrupt_in() && endpoint.max_packet_size >= 8 {
                    scan.interrupt_in = Some(endpoint);
                    last_hid=true;
                }
                if interface_kind==3 && endpoint.is_interrupt_in() && endpoint.max_packet_size>=3{
                    scan.mouse_interrupt_in=Some(endpoint);last_hid=true;
                }
                if interface_kind==4 && endpoint.is_interrupt_in() && endpoint.max_packet_size>=1{
                    if let Some(index)=report_index{
                        if let Some(h)=scan.report_hids[index].as_mut(){
                            if h.endpoint.is_none(){h.endpoint=Some(endpoint);last_hid=true;}
                        }
                    }
                }
                if interface_kind == 2 && endpoint.is_bulk_in() {
                    scan.bulk_in = Some(endpoint);
                    last_bulk = Some(true);
                }
                if interface_kind == 2 && endpoint.is_bulk_out() {
                    scan.bulk_out = Some(endpoint);
                    last_bulk = Some(false);
                }
            }
            0x30 if matches!(interface_kind,1|3|4) && last_hid=>{
                last_hid=false;
                if length<6 || bytes[offset+2]>15{return Err(DriverError::DescriptorMalformed);}
                let endpoint=match interface_kind{
                    1=>&mut scan.interrupt_in,3=>&mut scan.mouse_interrupt_in,
                    _=>{let index=report_index.ok_or(DriverError::DescriptorMalformed)?;
                        &mut scan.report_hids[index].as_mut().ok_or(DriverError::DescriptorMalformed)?.endpoint}
                };
                if let Some(ep)=endpoint.as_mut(){
                    ep.max_burst=Some(bytes[offset+2]);
                    ep.bytes_per_interval=Some(u16::from_le_bytes([bytes[offset+4],bytes[offset+5]]));
                }
            }
            0x30 if interface_kind == 2 => {
                if let Some(input) = last_bulk.take() {
                    if length < 6 || bytes[offset + 2] > 15 {
                        return Err(DriverError::DescriptorMalformed);
                    }
                    let endpoint = if input { &mut scan.bulk_in } else { &mut scan.bulk_out };
                    if let Some(endpoint) = endpoint { endpoint.max_burst = Some(bytes[offset+2]); }
                }
            }
            _ => {}
        }
        offset += length;
    }
    Ok(scan)
}

pub static USB_HID_KEYBOARD_DRIVER: UsbHidKeyboardDriver = UsbHidKeyboardDriver::new();

pub fn mark_usb_keyboard_online_for_enumeration() {
    mark_source_online(InputRawSource::UsbHid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature="qfs-root-usb")]
    #[test]
    fn root_selection_refuses_multiple_candidates() {
        let mut choice=RootChoice::None;
        assert_eq!(choice,RootChoice::None);
        choice.observe((0u8,7u8));
        assert_eq!(choice,RootChoice::Found((0,7)));
        choice.observe((1,2));
        assert_eq!(choice,RootChoice::Ambiguous);
        choice.observe((2,8));
        assert_eq!(choice,RootChoice::Ambiguous);
    }

    #[test]
    fn control_wait_handles_microframe_wrap_and_background_events(){
        assert!(!control_deadline_elapsed(16000, (16000+3999)&0x3fff));
        assert!(control_deadline_elapsed(16000, (16000+4000)&0x3fff));
        for typ in [34,38,39]{assert!(background_event(typ));}
        for typ in [32,33,37]{assert!(!background_event(typ));}
    }

    #[test]
    fn controller_dma_banks_are_disjoint_and_aligned(){
        unsafe{
            for i in 0..MAX_XHCI_CONTROLLERS{
                let cmd=core::ptr::addr_of!(XHCI_COMMAND_RING[i].0) as usize;
                let evt=core::ptr::addr_of!(XHCI_EVENT_RING[i].0) as usize;
                let ctx=core::ptr::addr_of!(XHCI_DEVICE_CONTEXTS[i][0].0) as usize;
                assert_eq!(cmd%64,0);assert_eq!(evt%4096,0);assert_eq!(ctx%4096,0);
                for j in 0..i{
                    assert_ne!(cmd,core::ptr::addr_of!(XHCI_COMMAND_RING[j].0) as usize);
                    assert_ne!(evt,core::ptr::addr_of!(XHCI_EVENT_RING[j].0) as usize);
                    assert_ne!(ctx,core::ptr::addr_of!(XHCI_DEVICE_CONTEXTS[j][0].0) as usize);
                }
            }
        }
    }
    fn test_hid(slot:u8,ep:u8)->HidDeviceRecord{
        HidDeviceRecord{device_id:slot,dma_index:usize::from(slot-1),port:0,slot_id:slot,interface_number:0,
            interrupt_in_endpoint:ep,max_packet_size:8,interval:10,speed_class:UsbSpeed::Full,
            max_burst:None,bytes_per_interval:None,configuration_value:1,polling_live:true,
            previous_report:HidBootKeyboardReport::default(),keyboard_locks:0,boot_keyboard:true,
            report_descriptor_len:0,mouse_layout:None,reports_seen:0,reports_ignored:0}
    }

    #[test]
    fn runtime_event_routing_isolates_storage_and_hid_slots(){
        let hids=[Some(test_hid(2,0x81)),Some(test_hid(3,0x82)),None,None];
        let control=|typ:u32,slot:u32,dci:u32|1|(typ<<10)|(dci<<16)|(slot<<24);
        let storage=Some((4,5));
        assert_eq!(route_async_event(control(32,4,5),false,storage,&hids),AsyncEventRoute::Storage);
        assert_eq!(route_async_event(control(32,2,3),false,storage,&hids),AsyncEventRoute::Hid(0));
        assert_eq!(route_async_event(control(32,3,5),false,storage,&hids),AsyncEventRoute::Hid(1));
        assert_eq!(route_async_event(control(32,4,1),false,storage,&hids),AsyncEventRoute::Unknown);
        assert_eq!(route_async_event(control(32,2,1),false,storage,&hids),AsyncEventRoute::Ignore);
        assert_eq!(route_async_event(control(34,0,0),false,storage,&hids),AsyncEventRoute::Ignore);
        assert_eq!(route_async_event(control(33,2,0),true,storage,&hids),AsyncEventRoute::Ignore);
        assert_eq!(route_async_event(control(33,2,0),false,storage,&hids),AsyncEventRoute::Unknown);
    }

    #[test]
    fn hid_interval_and_esit_payload_depend_on_protocol_speed(){
        assert_eq!(hid_interrupt_parameters(UsbSpeed::Low,8,10,None,None,8),Some((6,8)));
        assert_eq!(hid_interrupt_parameters(UsbSpeed::Full,8,1,None,None,8),Some((3,8)));
        assert_eq!(hid_interrupt_parameters(UsbSpeed::High,64,4,None,None,8),Some((3,64)));
        assert_eq!(hid_interrupt_parameters(UsbSpeed::Super,64,4,Some(0),Some(8),8),Some((3,8)));
        assert_eq!(hid_interrupt_parameters(UsbSpeed::Low,16,10,None,None,8),None);
        assert_eq!(hid_interrupt_parameters(UsbSpeed::High,0x0808,1,None,None,8),None);
        assert_eq!(hid_interrupt_parameters(UsbSpeed::High,8,17,None,None,8),None);
        assert_eq!(hid_interrupt_parameters(UsbSpeed::Super,64,4,Some(1),Some(8),8),None);
    }
    #[test]
    fn superspeed_hid_companion_supplies_esit_payload(){
        let config=[
            9,2,31,0,1,1,0,0x80,50,
            9,4,0,0,1,3,1,1,0,
            7,5,0x81,3,64,0,4,
            6,0x30,0,0,8,0,
        ];
        let ep=scan_configuration_descriptor(&config).unwrap().interrupt_in.unwrap();
        assert_eq!(ep.max_burst,Some(0));
        assert_eq!(ep.bytes_per_interval,Some(8));
    }

    #[test]
    fn supported_protocol_ports_use_custom_psiv_and_slot_type() {
        let mut mmio=[0u32;128];
        // Legacy capability at 0x20 -> USB2 at 0x28 -> USB3 at 0x3c.
        mmio[8]=1|(2<<8);
        mmio[10]=2|(5<<8)|(2<<24);
        mmio[11]=0x20425355;
        mmio[12]=1|(2<<8)|(1<<28);
        mmio[13]=3;
        mmio[14]=7|(2<<4)|(480<<16); // ID 7, 480 Mbit/s.
        mmio[15]=2|(3<<24);
        mmio[16]=0x20425355;
        mmio[17]=3|(2<<8)|(1<<28);
        mmio[18]=4;
        mmio[19]=9|(3<<4)|(10<<16); // ID 9, 10 Gbit/s.
        let (ports,legacy)=extended_capabilities(512,0x20,4,|o|mmio[o/4]).unwrap();
        assert_eq!(legacy,Some(0x20));
        assert_eq!(ports[0].speed(7),UsbSpeed::High);
        assert_eq!(ports[0].speed(3),UsbSpeed::Unknown);
        assert_eq!(ports[1].slot_type,3);
        assert_eq!(ports[2].speed(9),UsbSpeed::Super);
        assert_eq!(ports[3].slot_type,4);
        mmio[17]=2|(3<<8); // overlapping protocol ranges
        assert!(extended_capabilities(512,0x20,4,|o|mmio[o/4]).is_err());
        assert!(extended_capabilities(32,0x20,4,|_|0).is_err());
    }

    #[test]
    fn reset_enabled_superspeed_port_again_and_wait_for_fresh_completion() {
        let protocol=PortProtocol{major:3,slot_type:0,speeds:[UsbSpeed::Unknown;16]};
        let active=PORTSC_CCS|PORTSC_PED|(4<<10);
        assert_eq!(port_reset_request(active,protocol),PORTSC_PR);
        assert_eq!(port_reset_request(active&!PORTSC_PED,protocol),PORTSC_WPR);
        assert!(!port_reset_finished(active,false));
        assert!(!port_reset_finished(active|PORTSC_PR|PORTSC_PRC,false));
        assert!(port_reset_finished(active|PORTSC_PRC,false));
        assert!(!port_reset_finished(active|PORTSC_PRC,true));
        assert!(port_reset_finished(active|PORTSC_PRC|PORTSC_WRC,true));
        assert!(!port_reset_finished(active|PORTSC_PRC|(3<<5),false));
        assert!(!port_reset_finished((active&!PORTSC_CCS)|PORTSC_PRC,false));
        let usb2=PortProtocol{major:2,..protocol};
        assert_eq!(port_reset_request(PORTSC_CCS,usb2),PORTSC_PR);
    }

    #[test]
    fn supported_protocol_ignores_empty_usb_generation() {
        let mut mmio=[0u32;16];
        // QEMU exposes USB2 at 0x20 and USB3 at 0x30 even if
        // one of its p2/p3 controller properties is zero.
        mmio[8]=0x02000402;
        mmio[9]=0x20425355;
        mmio[12]=0x03000002;
        mmio[13]=0x20425355;
        for (p2,p3,expected) in [(4,0,UsbSpeed::High),(0,4,UsbSpeed::Super)] {
            mmio[10]=(p2<<8)|(p3+1);
            mmio[14]=(p3<<8)|1;
            let (ports,_)=extended_capabilities(64,0x20,4,|o|mmio[o/4]).unwrap();
            for port in &ports[..4] {
                assert_eq!(port.speed(if p2>0 {3}else{4}),expected);
            }
        }
        // Nonempty out-of-bounds ranges must still fail.
        mmio[14]=(5<<8)|1;
        assert!(extended_capabilities(64,0x20,4,|o|mmio[o/4]).is_err());
    }

    #[test]
    fn protocol_defaults_are_separate_by_usb_generation() {
        let mut mmio=[0u32;128];
        mmio[8]=2|(2<<24);
        mmio[9]=0x20425355;
        mmio[10]=1|(1<<8);
        let (ports,_)=extended_capabilities(512,0x20,1,|o|mmio[o/4]).unwrap();
        assert_eq!(ports[0].speed(1),UsbSpeed::Full);
        assert_eq!(ports[0].speed(3),UsbSpeed::High);
        assert_eq!(ports[0].speed(4),UsbSpeed::Unknown);
        mmio[8]=2|(3<<24);
        let (ports,_)=extended_capabilities(512,0x20,1,|o|mmio[o/4]).unwrap();
        assert_eq!(ports[0].speed(3),UsbSpeed::Unknown);
        assert_eq!(ports[0].speed(4),UsbSpeed::Super);
    }

    #[test]
    fn xhci_bar_extent_checks_size_and_alignment() {
        assert_eq!(xhci_bar_extent(0xfeb0_0000, 0xffff_0000, 0, false), Some(65536));
        assert_eq!(xhci_bar_extent(0x1_0000_0000, 0xffff_c000, u32::MAX, true), Some(16384));
        assert_eq!(xhci_bar_extent(0xfeb0_1000, 0xffff_0000, 0, false), None);
        assert_eq!(xhci_bar_extent(0xfeb0_0000, 0, 0, false), None);
        assert_eq!(xhci_bar_extent(0x1_0000_0000, 0, 0, true), None);
    }

    #[test]
    fn xhci_register_layout_cannot_escape_mapped_bar() {
        assert!(valid_xhci_register_layout(0x4000, 0x40, 0x1000, 0x2000, 8, 32));
        assert!(!valid_xhci_register_layout(0x4000, 0x40, 0x3ffc, 0x2000, 8, 32));
        assert!(!valid_xhci_register_layout(0x4000, 0x40, 0x1000, 0x3fe0, 8, 32));
        assert!(!valid_xhci_register_layout(0x400, 0x40, 0x100, 0x200, 8, 32));
        assert!(!valid_xhci_register_layout(0x4000, 0x21, 0x1000, 0x2000, 8, 32));
        assert!(!valid_xhci_register_layout(0x4000, 0x40, 0x1000, 0x2000, 8, 0));
    }

    #[test]
    fn hid_report_diff_generates_press_and_release() {
        let prev = HidBootKeyboardReport {
            modifiers: 0,
            reserved: 0,
            keys: [0x04, 0, 0, 0, 0, 0],
        };
        let curr = HidBootKeyboardReport {
            modifiers: 0,
            reserved: 0,
            keys: [0x29, 0, 0, 0, 0, 0],
        };
        let events = diff_hid_boot_reports(prev, curr);
        assert_eq!(events[0].unwrap().state, KeyState::Released);
        assert_eq!(events[1].unwrap().keycode, KeyCode::Escape);
        assert_eq!(events[1].unwrap().state, KeyState::Pressed);
    }

    #[test]
    fn hid_modifier_translation_supports_shift() {
        let mods = hid_modifiers(1 << 1);
        assert!(mods.left_shift);
        assert_eq!(hid_usage_ascii(0x04, mods), Some(b'A'));
    }

    #[test]
    fn receiver_report_candidate_is_discovered(){
        let config=[
            9,2,50,0,2,1,0,0x80,50,
            9,4,0,0,1,3,1,1,0,7,5,0x81,3,8,0,10,
            9,4,1,0,1,3,0,0,0,
            9,0x21,0x11,0x01,0,1,0x22,80,0,
            7,5,0x82,3,16,0,2,
        ];
        let scan=scan_configuration_descriptor(&config).unwrap();
        let c=scan.report_hids[0].unwrap();
        assert_eq!(c.interface.number,1);assert_eq!(c.descriptor_len,80);assert_eq!(c.endpoint.unwrap().address,0x82);
    }
    #[test]
    fn usb_modifiers_and_caps_lock_edges(){
        let empty=HidBootKeyboardReport::default();
        let a=HidBootKeyboardReport{modifiers:2,keys:[0x04,0,0,0,0,0],..empty};
        let mut locks=0;
        let events=diff_hid_boot_reports_with_locks(empty,a,&mut locks);
        assert_eq!(events[0].unwrap().keycode,KeyCode::LeftShift);
        assert_eq!(events[1].unwrap().ascii,Some(b'A'));
        let events=diff_hid_boot_reports_with_locks(a,empty,&mut locks);
        assert_eq!(events[0].unwrap().state,KeyState::Released);
        let caps=HidBootKeyboardReport{keys:[0x39,0,0,0,0,0],..empty};
        let _=diff_hid_boot_reports_with_locks(empty,caps,&mut locks);
        let _=diff_hid_boot_reports_with_locks(caps,caps,&mut locks);
        let _=diff_hid_boot_reports_with_locks(caps,empty,&mut locks);
        let a=HidBootKeyboardReport{keys:[4,0,0,0,0,0],..empty};
        assert_eq!(diff_hid_boot_reports_with_locks(empty,a,&mut locks)[0].unwrap().ascii,Some(b'A'));
        assert_eq!(locks,1);
    }
    #[test]
    fn boot_mouse_reports_and_composite_descriptor(){
        let config=[
            9,2,41,0,2,1,0,0x80,50,
            9,4,0,0,1,3,1,1,0,7,5,0x81,3,8,0,10,
            9,4,1,0,1,3,1,2,0,7,5,0x82,3,4,0,10,
        ];
        let scan=scan_configuration_descriptor(&config).unwrap();
        assert_eq!(scan.hid_boot_mouse.unwrap().number,1);
        assert_eq!(scan.mouse_interrupt_in.unwrap().address,0x82);
        assert_eq!(scan.interrupt_in.unwrap().address,0x81);
        assert_eq!(hid_interrupt_parameters(UsbSpeed::Low,3,10,None,None,3),Some((6,3)));
        assert_eq!(hid_interrupt_parameters(UsbSpeed::Low,3,10,None,None,8),None);
        assert!(decode_boot_mouse_report(&[1,2]).is_none());
        assert_eq!(decode_boot_mouse_report(&[5,0x80,0x7f]),Some(crate::kernel::input::RelativePointer{buttons:5,dx:-128,dy:127}));
        assert_eq!(decode_boot_mouse_report(&[0,1,0xff,0]).unwrap().dy,-1);
        let mut h=test_hid(2,0x82);h.boot_keyboard=false;h.max_packet_size=3;
        assert_eq!(hid_report_length(&h),3);
        let hids=[Some(test_hid(2,0x81)),Some(h),None,None];
        assert_eq!(route_async_event((2<<24)|(5<<16)|(32<<10),false,None,&hids),AsyncEventRoute::Hid(1));
    }

    #[test]
    fn descriptor_parser_finds_boot_keyboard_interrupt_endpoint() {
        let config = [
            9, 2, 25, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 0x03, 0x01, 0x01, 0, 7, 5, 0x81, 0x03,
            8, 0, 10,
        ];
        let scan = scan_configuration_descriptor(&config).unwrap();
        assert!(scan.hid_boot_keyboard.is_some());
        assert!(scan.interrupt_in.unwrap().is_interrupt_in());
    }

    #[test]
    fn descriptor_parser_finds_mass_storage_bot_bulk_endpoints() {
        let config = [
            9, 2, 32, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 2, 0x08, 0x06, 0x50, 0, 7, 5, 0x81, 0x02,
            64, 0, 0, 7, 5, 0x02, 0x02, 64, 0, 0,
        ];
        let scan = scan_configuration_descriptor(&config).unwrap();
        assert!(scan.mass_storage_bot.is_some());
        assert!(scan.bulk_in.unwrap().is_bulk_in());
        assert!(scan.bulk_out.unwrap().is_bulk_out());
    }

    #[test]
    fn descriptor_parser_reads_superspeed_bot_companions() {
        let mut config = [
            9, 2, 44, 0, 1, 1, 0, 0x80, 50,
            9, 4, 0, 0, 2, 0x08, 0x06, 0x50, 0,
            7, 5, 0x81, 0x02, 0, 4, 0, 6, 0x30, 3, 0, 0, 0,
            7, 5, 0x02, 0x02, 0, 4, 0, 6, 0x30, 7, 0, 0, 0,
        ];
        let scan=scan_configuration_descriptor(&config).unwrap();
        assert_eq!(scan.bulk_in.unwrap().max_packet_size,1024);
        assert_eq!(scan.bulk_in.unwrap().max_burst,Some(3));
        assert_eq!(scan.bulk_out.unwrap().max_burst,Some(7));
        config[27]=16;
        assert_eq!(scan_configuration_descriptor(&config),Err(DriverError::DescriptorMalformed));
    }

    #[test]
    fn descriptor_parser_rejects_non_advancing_descriptor() {
        let malformed = [9, 2, 11, 0, 1, 1, 0, 0x80, 50, 0, 4];
        assert_eq!(
            scan_configuration_descriptor(&malformed),
            Err(DriverError::DescriptorMalformed)
        );
    }

    #[test]
    fn trb_packing_preserves_type_and_cycle() {
        let trb = XhciTrb::new(0x1122_3344_5566_7788, 8, TRB_TYPE_NOOP_COMMAND, true);
        assert_eq!(trb.words()[0], 0x5566_7788);
        assert_eq!(trb.words()[1], 0x1122_3344);
        assert_eq!(trb.trb_type(), TRB_TYPE_NOOP_COMMAND);
        assert!(trb.cycle());
    }

    #[test]
    fn ring_cursor_toggles_cycle_on_wrap() {
        let mut cursor = XhciRingCursor::new(2);
        assert_eq!(cursor.index(), 0);
        assert!(cursor.cycle());
        cursor.advance();
        assert_eq!(cursor.index(), 1);
        assert!(cursor.cycle());
        cursor.advance();
        assert_eq!(cursor.index(), 0);
        assert!(!cursor.cycle());
    }

    #[test]
    fn xhci_class_match_requires_programming_interface() {
        assert!(is_xhci_class(0x0c, 0x03, 0x30));
        assert!(!is_xhci_class(0x0c, 0x03, 0x20));
    }
}
