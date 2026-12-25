use core::cmp::min;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::arch::x86_64::boot::{BootInfo, FramebufferInfo};
use crate::kernel::sync::SpinLock;
use crate::subkernel::{DeviceSecurity, SecurityClass};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceId(u16);

impl DeviceId {
    pub const fn new(id: u16) -> Self {
        Self(id)
    }

    pub const fn raw(&self) -> u16 {
        self.0
    }
}

/// Maximum number of bytes copied into a C-compatible device name.
pub const DEVICE_DESCRIPTOR_NAME_CAPACITY: usize = 32;

pub const MIRAGE_DEVICE_KIND_SERIAL_CONSOLE: u32 = 1;
pub const MIRAGE_DEVICE_KIND_SYSTEM_TIMER: u32 = 2;
pub const MIRAGE_DEVICE_KIND_BLOCK_STORAGE: u32 = 3;
pub const MIRAGE_DEVICE_KIND_FRAMEBUFFER: u32 = 4;
pub const MIRAGE_DEVICE_KIND_GPU_CAPABILITY: u32 = 5;
pub const MIRAGE_DEVICE_KIND_NETWORK_INTERFACE: u32 = 6;
pub const MIRAGE_DEVICE_KIND_INPUT_CONTROLLER: u32 = 7;
pub const MIRAGE_DEVICE_KIND_SUBKERNEL_CONTROL: u32 = 8;

pub const MIRAGE_SECURITY_CLASS_PUBLIC: u32 = 0;
pub const MIRAGE_SECURITY_CLASS_INTERNAL: u32 = 1;
pub const MIRAGE_SECURITY_CLASS_CONFIDENTIAL: u32 = 2;
pub const MIRAGE_SECURITY_CLASS_SYSTEM: u32 = 3;

pub const MIRAGE_DEVICE_FLAG_REQUIRES_KERNEL_MODE: u32 = 0b0001;

/// Stable C ABI representation of a device descriptor.
///
/// This intentionally uses only fixed-width integer fields and an inline,
/// NUL-padded UTF-8 name buffer so user-facing syscall and C wrapper ABIs do
/// not depend on Rust enum layouts or Rust string references.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirageDeviceDescriptor {
    pub id: u16,
    pub kind: u32,
    pub security_class: u32,
    pub flags: u32,
    pub name_len: u16,
    pub reserved: [u8; 6],
    pub name: [u8; DEVICE_DESCRIPTOR_NAME_CAPACITY],
}

impl MirageDeviceDescriptor {
    pub const fn empty() -> Self {
        Self {
            id: 0,
            kind: 0,
            security_class: MIRAGE_SECURITY_CLASS_PUBLIC,
            flags: 0,
            name_len: 0,
            reserved: [0; 6],
            name: [0; DEVICE_DESCRIPTOR_NAME_CAPACITY],
        }
    }

    pub fn from_descriptor(descriptor: DeviceDescriptor) -> Self {
        let mut out = Self::empty();
        out.id = descriptor.id.raw();
        out.kind = encode_device_kind(descriptor.kind);
        out.security_class = encode_security_class(descriptor.class());
        if descriptor.requires_kernel_mode() {
            out.flags |= MIRAGE_DEVICE_FLAG_REQUIRES_KERNEL_MODE;
        }

        let bytes = descriptor.name.as_bytes();
        let copy_len = min(bytes.len(), DEVICE_DESCRIPTOR_NAME_CAPACITY);
        out.name[..copy_len].copy_from_slice(&bytes[..copy_len]);
        out.name_len = copy_len as u16;
        out
    }
}

impl Default for MirageDeviceDescriptor {
    fn default() -> Self {
        Self::empty()
    }
}

fn encode_device_kind(kind: DeviceKind) -> u32 {
    match kind {
        DeviceKind::SerialConsole => MIRAGE_DEVICE_KIND_SERIAL_CONSOLE,
        DeviceKind::SystemTimer => MIRAGE_DEVICE_KIND_SYSTEM_TIMER,
        DeviceKind::BlockStorage => MIRAGE_DEVICE_KIND_BLOCK_STORAGE,
        DeviceKind::Framebuffer => MIRAGE_DEVICE_KIND_FRAMEBUFFER,
        DeviceKind::GpuCapability => MIRAGE_DEVICE_KIND_GPU_CAPABILITY,
        DeviceKind::NetworkInterface => MIRAGE_DEVICE_KIND_NETWORK_INTERFACE,
        DeviceKind::InputController => MIRAGE_DEVICE_KIND_INPUT_CONTROLLER,
        DeviceKind::SubkernelControl => MIRAGE_DEVICE_KIND_SUBKERNEL_CONTROL,
    }
}

fn encode_security_class(class: SecurityClass) -> u32 {
    match class {
        SecurityClass::Public => MIRAGE_SECURITY_CLASS_PUBLIC,
        SecurityClass::Internal => MIRAGE_SECURITY_CLASS_INTERNAL,
        SecurityClass::Confidential => MIRAGE_SECURITY_CLASS_CONFIDENTIAL,
        SecurityClass::System => MIRAGE_SECURITY_CLASS_SYSTEM,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    SerialConsole,
    SystemTimer,
    BlockStorage,
    Framebuffer,
    GpuCapability,
    NetworkInterface,
    InputController,
    SubkernelControl,
}

/// Stable C ABI framebuffer metadata returned by the built-in framebuffer driver.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirageFramebufferDescriptor {
    pub address: u64,
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub bytes: u64,
    pub bits_per_pixel: u16,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
    pub flags: u32,
    pub reserved: [u8; 12],
}

impl MirageFramebufferDescriptor {
    pub const FLAG_PRESENT: u32 = 0b0001;

    pub const fn empty() -> Self {
        Self {
            address: 0,
            width: 0,
            height: 0,
            pitch: 0,
            bytes: 0,
            bits_per_pixel: 0,
            red_mask_size: 0,
            red_mask_shift: 0,
            green_mask_size: 0,
            green_mask_shift: 0,
            blue_mask_size: 0,
            blue_mask_shift: 0,
            flags: 0,
            reserved: [0; 12],
        }
    }

    pub const fn from_boot_framebuffer(framebuffer: FramebufferInfo) -> Self {
        Self {
            address: framebuffer.address.0,
            width: framebuffer.width,
            height: framebuffer.height,
            pitch: framebuffer.pitch,
            bytes: framebuffer.pitch.saturating_mul(framebuffer.height),
            bits_per_pixel: framebuffer.bits_per_pixel,
            red_mask_size: framebuffer.red_mask_size,
            red_mask_shift: framebuffer.red_mask_shift,
            green_mask_size: framebuffer.green_mask_size,
            green_mask_shift: framebuffer.green_mask_shift,
            blue_mask_size: framebuffer.blue_mask_size,
            blue_mask_shift: framebuffer.blue_mask_shift,
            flags: Self::FLAG_PRESENT,
            reserved: [0; 12],
        }
    }
}

/// Stable C ABI GPU capability metadata used by display-facing L2 daemons.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirageGpuCapabilityDescriptor {
    pub flags: u32,
    pub framebuffer_count: u32,
    pub max_width: u64,
    pub max_height: u64,
    pub preferred_width: u64,
    pub preferred_height: u64,
    pub preferred_bits_per_pixel: u16,
    pub reserved: [u8; 14],
}

impl MirageGpuCapabilityDescriptor {
    pub const FLAG_LINEAR_FRAMEBUFFER: u32 = 0b0001;

    pub const fn empty() -> Self {
        Self {
            flags: 0,
            framebuffer_count: 0,
            max_width: 0,
            max_height: 0,
            preferred_width: 0,
            preferred_height: 0,
            preferred_bits_per_pixel: 0,
            reserved: [0; 14],
        }
    }

    pub const fn from_framebuffer(framebuffer: MirageFramebufferDescriptor) -> Self {
        if framebuffer.flags & MirageFramebufferDescriptor::FLAG_PRESENT == 0 {
            return Self::empty();
        }
        Self {
            flags: Self::FLAG_LINEAR_FRAMEBUFFER,
            framebuffer_count: 1,
            max_width: framebuffer.width,
            max_height: framebuffer.height,
            preferred_width: framebuffer.width,
            preferred_height: framebuffer.height,
            preferred_bits_per_pixel: framebuffer.bits_per_pixel,
            reserved: [0; 14],
        }
    }
}

/// Stable C ABI network interface metadata for the built-in loopback/null NIC.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirageNetworkInterfaceDescriptor {
    pub mtu: u32,
    pub flags: u32,
    pub mac: [u8; 6],
    pub reserved: [u8; 10],
}

impl MirageNetworkInterfaceDescriptor {
    pub const FLAG_UP: u32 = 0b0001;
    pub const FLAG_LOOPBACK: u32 = 0b0010;
    pub const FLAG_NULL_BACKEND: u32 = 0b0100;

    pub const fn loopback() -> Self {
        Self {
            mtu: 65_536,
            flags: Self::FLAG_UP | Self::FLAG_LOOPBACK | Self::FLAG_NULL_BACKEND,
            mac: [0, 0, 0, 0, 0, 0],
            reserved: [0; 10],
        }
    }
}

/// Stable C ABI input controller metadata for the built-in empty input queue.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirageInputControllerDescriptor {
    pub event_size: u16,
    pub queue_capacity: u16,
    pub flags: u32,
    pub pending_events: u32,
    pub reserved: [u8; 20],
}

impl MirageInputControllerDescriptor {
    pub const FLAG_EMPTY_QUEUE: u32 = 0b0001;

    pub const fn empty_queue() -> Self {
        Self {
            event_size: core::mem::size_of::<MirageInputEvent>() as u16,
            queue_capacity: 0,
            flags: Self::FLAG_EMPTY_QUEUE,
            pending_events: 0,
            reserved: [0; 20],
        }
    }
}

/// Stable C ABI input event payload. The built-in driver currently has no events.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirageInputEvent {
    pub event_type: u16,
    pub code: u16,
    pub value: i32,
    pub timestamp_ns: u64,
}

pub(crate) fn copy_c_abi_metadata<T>(
    metadata: &T,
    buffer: &mut [u8],
) -> Result<usize, DeviceError> {
    let len = core::mem::size_of::<T>();
    if buffer.len() < len {
        return Err(DeviceError::BufferTooSmall);
    }
    let bytes = unsafe { core::slice::from_raw_parts(metadata as *const T as *const u8, len) };
    buffer[..len].copy_from_slice(bytes);
    Ok(len)
}

pub(crate) fn copy_input_event_to_bytes(
    event: &MirageInputEvent,
    buffer: &mut [u8],
) -> Result<usize, DeviceError> {
    copy_c_abi_metadata(event, buffer)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceDescriptor {
    pub id: DeviceId,
    pub kind: DeviceKind,
    pub name: &'static str,
    pub security: DeviceSecurity,
}

impl DeviceDescriptor {
    pub const fn new(
        id: DeviceId,
        kind: DeviceKind,
        name: &'static str,
        security: DeviceSecurity,
    ) -> Self {
        Self {
            id,
            kind,
            name,
            security,
        }
    }

    pub const fn class(&self) -> SecurityClass {
        self.security.class()
    }

    pub const fn requires_kernel_mode(&self) -> bool {
        self.security.requires_kernel_mode()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceError {
    NotFound,
    RegistryFull,
    BufferTooSmall,
    Unsupported,
    Busy,
}

impl DeviceError {
    /// Classify whether a core-device installation error must stop the
    /// BootInfoApplied path. Capacity/ABI failures are fatal because they mean
    /// the kernel cannot truthfully publish its required logical device table;
    /// transient discovery/configuration failures may be degraded so PID1 can
    /// proceed when the affected device is optional or already unavailable.
    pub const fn is_fatal_during_boot_info_applied(self) -> bool {
        matches!(self, Self::RegistryFull | Self::BufferTooSmall)
    }
}

fn device_bootflow(marker: &str) {
    crate::arch::x86_64::uart16550::early_print(format_args!("{}\n", marker));
}

fn device_bootdiag(args: fmt::Arguments<'_>) {
    crate::arch::x86_64::uart16550::early_print(format_args!("[bootdiag] "));
    crate::arch::x86_64::uart16550::early_print(args);
    crate::arch::x86_64::uart16550::early_print(format_args!("\n"));
}

fn device_bootdiag_start(operation: &str) {
    device_bootdiag(format_args!("device-manager {} starting", operation));
}

fn device_bootdiag_ok(operation: &str) {
    device_bootdiag(format_args!("device-manager {} completed", operation));
}

fn device_bootdiag_error(operation: &str, error: DeviceError) {
    device_bootdiag(format_args!(
        "device-manager {} failed with DeviceError::{:?}",
        operation, error
    ));
}

fn device_bootdiag_degraded(operation: &str, error: DeviceError) {
    device_bootdiag(format_args!(
        "device-manager {} degraded with DeviceError::{:?}; continuing without ONLINE status",
        operation, error
    ));
}

fn device_bootdiag_fatal(operation: &str, error: DeviceError) {
    device_bootdiag(format_args!(
        "device-manager {} fatal during BootInfoApplied with DeviceError::{:?}",
        operation, error
    ));
}

pub trait DeviceDriver {
    fn kind(&self) -> DeviceKind;
    fn name(&self) -> &'static str;
    fn security(&self) -> DeviceSecurity;
    fn read(&self, _buffer: &mut [u8]) -> Result<usize, DeviceError> {
        Err(DeviceError::Unsupported)
    }
    fn write(&self, _data: &[u8]) -> Result<usize, DeviceError> {
        Err(DeviceError::Unsupported)
    }
    fn as_block_storage(&self) -> Option<&dyn BlockStorageDevice> {
        None
    }
}

/// One physical run in a packed I/O buffer. Runs are in buffer order,
/// independent of the order in which a device completes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockExtent {
    pub first_sector: u64,
    pub bytes: usize,
}

impl BlockExtent {
    /// Check the entire batch before issuing any I/O. Concurrent writes to
    /// overlapping sectors would make the resulting contents ambiguous.
    pub(crate) fn validate(
        runs: &[Self], len: usize, sector: usize, capacity: u64, write: bool,
    ) -> Result<(), DeviceError> {
        if sector == 0 || runs.is_empty() || runs.len() > 16 {
            return Err(DeviceError::Unsupported);
        }
        let mut total = 0usize;
        for (i, run) in runs.iter().enumerate() {
            if run.bytes == 0 || run.bytes % sector != 0 {
                return Err(DeviceError::BufferTooSmall);
            }
            let end = run.first_sector.checked_add((run.bytes / sector) as u64)
                .filter(|end| *end <= capacity).ok_or(DeviceError::Unsupported)?;
            if write && runs[..i].iter().any(|prev| {
                prev.first_sector < end &&
                    run.first_sector < prev.first_sector + (prev.bytes / sector) as u64
            }) {
                return Err(DeviceError::Unsupported);
            }
            total = total.checked_add(run.bytes).ok_or(DeviceError::BufferTooSmall)?;
        }
        if total != len { return Err(DeviceError::BufferTooSmall); }
        Ok(())
    }
}

/// Sector-addressed interface implemented by block storage devices.
///
/// Block filesystems should use these operations instead of treating storage as
/// a byte stream: every read or write starts at a logical sector and transfers
/// whole sectors whose byte length is `sector_size() * sector_count`.
pub trait BlockStorageDevice {
    /// Explicit cross-core admission. Legacy and host adapters stay local
    /// unless their complete implementation is safe to call from APs.
    fn smp_view(&self) -> Option<&(dyn BlockStorageDevice + Sync)> { None }
    fn sector_size(&self) -> usize;
    fn sector_count(&self) -> u64;
    fn read_sectors(&self, first_sector: u64, buffer: &mut [u8]) -> Result<usize, DeviceError>;
    fn write_sectors(&self, first_sector: u64, data: &[u8]) -> Result<usize, DeviceError>;
    /// Join a batch before returning. Simple devices service runs serially.
    fn read_extents(&self, runs: &[BlockExtent], buffer: &mut [u8]) -> Result<usize, DeviceError> {
        BlockExtent::validate(runs, buffer.len(), self.sector_size(), self.sector_count(), false)?;
        let mut offset = 0;
        for run in runs {
            let end = offset + run.bytes;
            if self.read_sectors(run.first_sector, &mut buffer[offset..end])? != run.bytes {
                return Err(DeviceError::BufferTooSmall);
            }
            offset = end;
        }
        Ok(offset)
    }
    fn write_extents(&self, runs: &[BlockExtent], data: &[u8]) -> Result<usize, DeviceError> {
        BlockExtent::validate(runs, data.len(), self.sector_size(), self.sector_count(), true)?;
        let mut offset = 0;
        for run in runs {
            let end = offset + run.bytes;
            if self.write_sectors(run.first_sector, &data[offset..end])? != run.bytes {
                return Err(DeviceError::BufferTooSmall);
            }
            offset = end;
        }
        Ok(offset)
    }
    fn flush(&self) -> Result<(), DeviceError>;
    fn discard(&self, first_sector: u64, sector_count: u64) -> Result<(), DeviceError>;
    fn write_zeroes(&self, first_sector: u64, sector_count: u64) -> Result<(), DeviceError> {
        self.discard(first_sector, sector_count)
    }
}

#[derive(Clone, Copy)]
struct DeviceEntry {
    id: DeviceId,
    driver: &'static dyn DeviceDriver,
}

impl DeviceEntry {
    fn descriptor(&self) -> DeviceDescriptor {
        DeviceDescriptor::new(
            self.id,
            self.driver.kind(),
            self.driver.name(),
            self.driver.security(),
        )
    }
}

pub struct DeviceManager<const MAX: usize> {
    devices: [Option<DeviceEntry>; MAX],
    next_id: u16,
}

impl<const MAX: usize> DeviceManager<MAX> {
    pub const fn new() -> Self {
        Self {
            devices: [None; MAX],
            next_id: 1,
        }
    }

    pub fn reset(&mut self) {
        self.next_id = 1;
        let mut idx = 0;
        while idx < MAX {
            self.devices[idx] = None;
            idx += 1;
        }
    }

    pub fn install_core_devices(&mut self) -> Result<(), DeviceError> {
        self.install_core_devices_with_boot_info(None)
    }

    pub fn install_core_devices_with_framebuffer(
        &mut self,
        framebuffer: Option<FramebufferInfo>,
    ) -> Result<(), DeviceError> {
        match configure_graphics_devices(framebuffer) {
            Ok(()) => {}
            Err(error) if error.is_fatal_during_boot_info_applied() => {
                device_bootdiag_fatal(
                    "install_core_devices_with_framebuffer.configure_graphics_devices",
                    error,
                );
                return Err(error);
            }
            Err(error) => {
                device_bootdiag_degraded(
                    "install_core_devices_with_framebuffer.configure_graphics_devices",
                    error,
                );
            }
        }
        self.install_core_devices_after_graphics(None)
    }

    pub fn install_core_devices_with_boot_info(
        &mut self,
        boot_info: Option<&BootInfo>,
    ) -> Result<(), DeviceError> {
        device_bootflow("[bootflow 3.1] device-manager: install_core_devices_with_boot_info enter");
        device_bootdiag_start("install_core_devices_with_boot_info");
        device_bootflow("[bootflow 3.2] device-manager: configure_graphics_devices enter");
        match configure_graphics_devices(boot_info.and_then(|info| info.framebuffer)) {
            Ok(()) => {
                device_bootflow("[bootflow 3.5] device-manager: configure_graphics_devices ok");
                device_bootdiag_ok("install_core_devices_with_boot_info.configure_graphics_devices")
            }
            Err(error) if error.is_fatal_during_boot_info_applied() => {
                device_bootflow("[bootflow 3.5] device-manager: configure_graphics_devices failed: fatal device error");
                device_bootdiag_fatal(
                    "install_core_devices_with_boot_info.configure_graphics_devices",
                    error,
                );
                return Err(error);
            }
            Err(error) => {
                device_bootflow("[bootflow 3.5] device-manager: configure_graphics_devices skipped: degraded optional device error");
                device_bootdiag_degraded(
                    "install_core_devices_with_boot_info.configure_graphics_devices",
                    error,
                );
            }
        }
        device_bootflow("[bootflow 3.6] device-manager: configure_storage_devices enter");
        device_bootflow("[bootflow 3.7] device-manager: configure_input_devices enter");
        match self.install_core_devices_after_graphics(boot_info) {
            Ok(()) => {
                device_bootflow("[bootflow 3.6] device-manager: configure_storage_devices ok");
                device_bootflow("[bootflow 3.7] device-manager: configure_input_devices ok");
                device_bootflow(
                    "[bootflow 3.8] device-manager: install_core_devices_with_boot_info ok",
                );
                device_bootdiag_ok("install_core_devices_with_boot_info");
                Ok(())
            }
            Err(error) if error.is_fatal_during_boot_info_applied() => {
                device_bootflow("[bootflow 3.6] device-manager: configure_storage_devices failed: fatal device error");
                device_bootflow("[bootflow 3.7] device-manager: configure_input_devices skipped: storage/device registration failed");
                device_bootflow("[bootflow 3.8] device-manager: install_core_devices_with_boot_info failed: fatal device error");
                device_bootdiag_fatal("install_core_devices_with_boot_info", error);
                Err(error)
            }
            Err(error) => {
                device_bootflow("[bootflow 3.6] device-manager: configure_storage_devices skipped: degraded optional device error");
                device_bootflow("[bootflow 3.7] device-manager: configure_input_devices skipped: degraded optional device error");
                device_bootflow("[bootflow 3.8] device-manager: install_core_devices_with_boot_info skipped: degraded optional device error");
                device_bootdiag_degraded("install_core_devices_with_boot_info", error);
                Ok(())
            }
        }
    }

    fn install_core_devices_after_graphics(
        &mut self,
        boot_info: Option<&BootInfo>,
    ) -> Result<(), DeviceError> {
        // This logical table rebuild must only re-register driver objects whose
        // hardware state was already discovered by architecture bring-up. In
        // particular, AHCI/ATAPI registration below is lookup-only and must not
        // probe ports or wait on media/input state from the boot-info apply path.
        device_bootdiag_start("register_real_drivers");
        match crate::arch::x86_64::device::register_real_drivers(self, boot_info) {
            Ok(()) => device_bootdiag_ok("register_real_drivers"),
            Err(error) if error.is_fatal_during_boot_info_applied() => {
                device_bootdiag_fatal("register_real_drivers", error);
                return Err(error);
            }
            Err(error) => device_bootdiag_degraded("register_real_drivers", error),
        }
        self.register_core_driver(&SYSTEM_TIMER_DRIVER)?;
        self.register_core_driver(&FRAMEBUFFER_DRIVER)?;
        self.register_core_driver(&GPU_CAPABILITY_DRIVER)?;
        self.register_core_driver(&LOOPBACK_NETWORK_DRIVER)?;
        self.register_core_driver(&BLOCK_STORAGE_DRIVER)?;
        self.register_core_driver(&SERIAL_CONSOLE_DRIVER)?;
        self.register_core_driver(&INPUT_CONTROLLER_DRIVER)?;
        Ok(())
    }

    fn register_core_driver(
        &mut self,
        driver: &'static dyn DeviceDriver,
    ) -> Result<Option<DeviceDescriptor>, DeviceError> {
        match self.register_driver(driver) {
            Ok(descriptor) => Ok(Some(descriptor)),
            Err(error) if error.is_fatal_during_boot_info_applied() => {
                device_bootdiag_fatal("register_core_driver", error);
                Err(error)
            }
            Err(error) => {
                device_bootdiag_degraded("register_core_driver", error);
                Ok(None)
            }
        }
    }

    pub fn register_driver(
        &mut self,
        driver: &'static dyn DeviceDriver,
    ) -> Result<DeviceDescriptor, DeviceError> {
        device_bootdiag(format_args!(
            "device-manager register_driver({}) starting",
            driver.name()
        ));
        let slot = match self.find_free_slot() {
            Some(slot) => slot,
            None => {
                device_bootdiag(format_args!(
                    "device-manager register_driver({}) failed with DeviceError::{:?}",
                    driver.name(),
                    DeviceError::RegistryFull
                ));
                return Err(DeviceError::RegistryFull);
            }
        };
        let id = DeviceId::new(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        self.devices[slot] = Some(DeviceEntry { id, driver });
        let descriptor = self.devices[slot].unwrap().descriptor();
        device_bootdiag(format_args!(
            "device-manager register_driver({}) completed with id {}",
            descriptor.name,
            descriptor.id.raw()
        ));
        Ok(descriptor)
    }

    pub fn descriptor(&self, id: DeviceId) -> Option<DeviceDescriptor> {
        self.find_device(id).map(|entry| entry.descriptor())
    }

    pub fn enumerate(&self, out: &mut [DeviceDescriptor]) -> usize {
        let mut count = 0usize;
        let mut idx = 0usize;
        while idx < MAX {
            if let Some(entry) = self.devices[idx] {
                if count < out.len() {
                    out[count] = entry.descriptor();
                    count += 1;
                } else {
                    break;
                }
            }
            idx += 1;
        }
        count
    }

    pub fn read(&self, id: DeviceId, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        let entry = self.find_device(id).ok_or(DeviceError::NotFound)?;
        entry.driver.read(buffer)
    }

    pub fn write(&self, id: DeviceId, data: &[u8]) -> Result<usize, DeviceError> {
        let entry = self.find_device(id).ok_or(DeviceError::NotFound)?;
        entry.driver.write(data)
    }

    pub fn block_storage(&self, id: DeviceId) -> Result<&dyn BlockStorageDevice, DeviceError> {
        self.block_storage_static(id)
    }

    pub fn block_storage_static(
        &self,
        id: DeviceId,
    ) -> Result<&'static dyn BlockStorageDevice, DeviceError> {
        let entry = self.find_device(id).ok_or(DeviceError::NotFound)?;
        if entry.driver.kind() != DeviceKind::BlockStorage {
            return Err(DeviceError::Unsupported);
        }
        entry
            .driver
            .as_block_storage()
            .ok_or(DeviceError::Unsupported)
    }

    pub fn sector_size(&self, id: DeviceId) -> Result<usize, DeviceError> {
        Ok(self.block_storage(id)?.sector_size())
    }

    pub fn sector_count(&self, id: DeviceId) -> Result<u64, DeviceError> {
        Ok(self.block_storage(id)?.sector_count())
    }

    pub fn read_sectors(
        &self,
        id: DeviceId,
        first_sector: u64,
        buffer: &mut [u8],
    ) -> Result<usize, DeviceError> {
        self.block_storage(id)?.read_sectors(first_sector, buffer)
    }

    pub fn write_sectors(
        &self,
        id: DeviceId,
        first_sector: u64,
        data: &[u8],
    ) -> Result<usize, DeviceError> {
        self.block_storage(id)?.write_sectors(first_sector, data)
    }

    pub fn flush_block_storage(&self, id: DeviceId) -> Result<(), DeviceError> {
        self.block_storage(id)?.flush()
    }

    pub fn discard_sectors(
        &self,
        id: DeviceId,
        first_sector: u64,
        sector_count: u64,
    ) -> Result<(), DeviceError> {
        self.block_storage(id)?.discard(first_sector, sector_count)
    }

    pub fn write_zeroes(
        &self,
        id: DeviceId,
        first_sector: u64,
        sector_count: u64,
    ) -> Result<(), DeviceError> {
        self.block_storage(id)?
            .write_zeroes(first_sector, sector_count)
    }

    fn find_free_slot(&self) -> Option<usize> {
        let mut idx = 0usize;
        while idx < MAX {
            if self.devices[idx].is_none() {
                return Some(idx);
            }
            idx += 1;
        }
        None
    }

    fn find_device(&self, id: DeviceId) -> Option<DeviceEntry> {
        let mut idx = 0usize;
        while idx < MAX {
            if let Some(entry) = self.devices[idx] {
                if entry.id.raw() == id.raw() {
                    return Some(entry);
                }
            }
            idx += 1;
        }
        None
    }
}

struct SerialBuffer {
    data: [u8; SerialConsoleDriver::CAPACITY],
    len: usize,
}

impl SerialBuffer {
    const fn new() -> Self {
        Self {
            data: [0; SerialConsoleDriver::CAPACITY],
            len: 0,
        }
    }

    fn push(&mut self, payload: &[u8]) -> usize {
        let space = SerialConsoleDriver::CAPACITY - self.len;
        let to_copy = min(space, payload.len());
        if to_copy == 0 {
            return 0;
        }
        self.data[self.len..self.len + to_copy].copy_from_slice(&payload[..to_copy]);
        self.len += to_copy;
        to_copy
    }

    fn pop(&mut self, buffer: &mut [u8]) -> usize {
        let to_copy = min(self.len, buffer.len());
        if to_copy == 0 {
            return 0;
        }
        buffer[..to_copy].copy_from_slice(&self.data[..to_copy]);
        let remaining = self.len - to_copy;
        let mut idx = 0usize;
        while idx < remaining {
            self.data[idx] = self.data[idx + to_copy];
            idx += 1;
        }
        self.len = remaining;
        to_copy
    }
}

pub struct SerialConsoleDriver {
    buffer: SpinLock<SerialBuffer>,
}

impl SerialConsoleDriver {
    const CAPACITY: usize = 256;

    pub const fn new() -> Self {
        Self {
            buffer: SpinLock::new(SerialBuffer::new()),
        }
    }
}

impl DeviceDriver for SerialConsoleDriver {
    fn kind(&self) -> DeviceKind {
        DeviceKind::SerialConsole
    }

    fn name(&self) -> &'static str {
        "serial-buffer-fallback"
    }

    fn security(&self) -> DeviceSecurity {
        DeviceSecurity::new(SecurityClass::Internal, false)
    }

    fn read(&self, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        let mut state = self.buffer.lock();
        Ok(state.pop(buffer))
    }

    fn write(&self, data: &[u8]) -> Result<usize, DeviceError> {
        let mut state = self.buffer.lock();
        Ok(state.push(data))
    }
}

pub struct SystemTimerDriver {
    ticks: AtomicU64,
}

impl SystemTimerDriver {
    pub const fn new() -> Self {
        Self {
            ticks: AtomicU64::new(0),
        }
    }

    pub fn tick(&self) { self.advance_ticks(1); }
    pub fn advance_ticks(&self,count:u64){ self.ticks.fetch_add(count,Ordering::Relaxed); }
}

impl DeviceDriver for SystemTimerDriver {
    fn kind(&self) -> DeviceKind {
        DeviceKind::SystemTimer
    }

    fn name(&self) -> &'static str {
        "system-timer"
    }

    fn security(&self) -> DeviceSecurity {
        DeviceSecurity::new(SecurityClass::System, true)
    }

    fn read(&self, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        if buffer.len() < core::mem::size_of::<u64>() {
            return Err(DeviceError::BufferTooSmall);
        }
        let value = self.ticks.load(Ordering::Relaxed);
        let bytes = value.to_le_bytes();
        buffer[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

struct BlockStorageState {
    sectors: [[u8; BlockStorageDriver::SECTOR_SIZE]; BlockStorageDriver::SECTOR_COUNT],
}

impl BlockStorageState {
    const fn new() -> Self {
        Self {
            sectors: [[0; BlockStorageDriver::SECTOR_SIZE]; BlockStorageDriver::SECTOR_COUNT],
        }
    }
}

/// Built-in RAM-backed block device used until platform storage drivers register
/// their own block devices with [`DeviceManager`].
pub struct BlockStorageDriver {
    state: SpinLock<BlockStorageState>,
}

impl BlockStorageDriver {
    pub const SECTOR_SIZE: usize = 512;
    pub const SECTOR_COUNT: usize = 160;

    pub const fn new() -> Self {
        Self {
            state: SpinLock::new(BlockStorageState::new()),
        }
    }

    fn validate_transfer(&self, first_sector: u64, byte_len: usize) -> Result<usize, DeviceError> {
        let sector_size = Self::SECTOR_SIZE;
        if byte_len % sector_size != 0 {
            return Err(DeviceError::BufferTooSmall);
        }
        let sectors = byte_len / sector_size;
        let last_sector = first_sector
            .checked_add(sectors as u64)
            .ok_or(DeviceError::Unsupported)?;
        if first_sector > Self::SECTOR_COUNT as u64 || last_sector > Self::SECTOR_COUNT as u64 {
            return Err(DeviceError::NotFound);
        }
        Ok(sectors)
    }
}

impl DeviceDriver for BlockStorageDriver {
    fn kind(&self) -> DeviceKind {
        DeviceKind::BlockStorage
    }

    fn name(&self) -> &'static str {
        "ram-block0"
    }

    fn security(&self) -> DeviceSecurity {
        DeviceSecurity::new(SecurityClass::Confidential, false)
    }

    fn read(&self, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        self.read_sectors(0, buffer)
    }

    fn write(&self, data: &[u8]) -> Result<usize, DeviceError> {
        self.write_sectors(0, data)
    }

    fn as_block_storage(&self) -> Option<&dyn BlockStorageDevice> {
        Some(self)
    }
}

impl BlockStorageDevice for BlockStorageDriver {
    fn sector_size(&self) -> usize {
        Self::SECTOR_SIZE
    }

    fn sector_count(&self) -> u64 {
        Self::SECTOR_COUNT as u64
    }

    fn read_sectors(&self, first_sector: u64, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        let sectors = self.validate_transfer(first_sector, buffer.len())?;
        let state = self.state.lock();
        let mut idx = 0usize;
        while idx < sectors {
            let sector = first_sector as usize + idx;
            let start = idx * Self::SECTOR_SIZE;
            let end = start + Self::SECTOR_SIZE;
            buffer[start..end].copy_from_slice(&state.sectors[sector]);
            idx += 1;
        }
        Ok(buffer.len())
    }

    fn write_sectors(&self, first_sector: u64, data: &[u8]) -> Result<usize, DeviceError> {
        let sectors = self.validate_transfer(first_sector, data.len())?;
        let mut state = self.state.lock();
        let mut idx = 0usize;
        while idx < sectors {
            let sector = first_sector as usize + idx;
            let start = idx * Self::SECTOR_SIZE;
            let end = start + Self::SECTOR_SIZE;
            state.sectors[sector].copy_from_slice(&data[start..end]);
            idx += 1;
        }
        Ok(data.len())
    }

    fn flush(&self) -> Result<(), DeviceError> {
        Ok(())
    }

    fn discard(&self, first_sector: u64, sector_count: u64) -> Result<(), DeviceError> {
        let byte_len = (sector_count as usize)
            .checked_mul(Self::SECTOR_SIZE)
            .ok_or(DeviceError::Unsupported)?;
        let sectors = self.validate_transfer(first_sector, byte_len)?;
        let mut state = self.state.lock();
        let mut idx = 0usize;
        while idx < sectors {
            state.sectors[first_sector as usize + idx].fill(0);
            idx += 1;
        }
        Ok(())
    }

    fn write_zeroes(&self, first_sector: u64, sector_count: u64) -> Result<(), DeviceError> {
        self.discard(first_sector, sector_count)
    }
}

pub struct FramebufferDriver {
    descriptor: SpinLock<MirageFramebufferDescriptor>,
    configured: AtomicBool,
    online: AtomicBool,
}

impl FramebufferDriver {
    pub const fn new() -> Self {
        Self {
            descriptor: SpinLock::new(MirageFramebufferDescriptor::empty()),
            configured: AtomicBool::new(false),
            online: AtomicBool::new(false),
        }
    }

    fn configure(&self, framebuffer: Option<FramebufferInfo>) -> Result<(), DeviceError> {
        let next = framebuffer
            .map(MirageFramebufferDescriptor::from_boot_framebuffer)
            .unwrap_or(MirageFramebufferDescriptor::empty());
        let mut descriptor = match self.descriptor.try_lock() {
            Some(descriptor) => descriptor,
            None if self.configured.load(Ordering::Acquire) => return Ok(()),
            None => return Err(DeviceError::Busy),
        };
        *descriptor = next;
        self.online.store(
            next.flags & MirageFramebufferDescriptor::FLAG_PRESENT != 0,
            Ordering::Release,
        );
        self.configured.store(true, Ordering::Release);
        Ok(())
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }
}

impl DeviceDriver for FramebufferDriver {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Framebuffer
    }

    fn name(&self) -> &'static str {
        "limine-framebuffer0"
    }

    fn security(&self) -> DeviceSecurity {
        DeviceSecurity::new(SecurityClass::Internal, false)
    }

    fn read(&self, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        let descriptor = self.descriptor.lock();
        copy_c_abi_metadata(&*descriptor, buffer)
    }
}

pub struct GpuCapabilityDriver {
    descriptor: SpinLock<MirageGpuCapabilityDescriptor>,
    configured: AtomicBool,
}

impl GpuCapabilityDriver {
    pub const fn new() -> Self {
        Self {
            descriptor: SpinLock::new(MirageGpuCapabilityDescriptor::empty()),
            configured: AtomicBool::new(false),
        }
    }

    fn configure(&self, framebuffer: Option<FramebufferInfo>) -> Result<(), DeviceError> {
        let framebuffer = framebuffer
            .map(MirageFramebufferDescriptor::from_boot_framebuffer)
            .unwrap_or(MirageFramebufferDescriptor::empty());
        let mut descriptor = match self.descriptor.try_lock() {
            Some(descriptor) => descriptor,
            None if self.configured.load(Ordering::Acquire) => return Ok(()),
            None => return Err(DeviceError::Busy),
        };
        *descriptor = MirageGpuCapabilityDescriptor::from_framebuffer(framebuffer);
        self.configured.store(true, Ordering::Release);
        Ok(())
    }
}

impl DeviceDriver for GpuCapabilityDriver {
    fn kind(&self) -> DeviceKind {
        DeviceKind::GpuCapability
    }

    fn name(&self) -> &'static str {
        "gpu-capability0"
    }

    fn security(&self) -> DeviceSecurity {
        DeviceSecurity::new(SecurityClass::Internal, false)
    }

    fn read(&self, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        let descriptor = self.descriptor.lock();
        copy_c_abi_metadata(&*descriptor, buffer)
    }
}

pub struct LoopbackNetworkDriver;

impl LoopbackNetworkDriver {
    pub const fn new() -> Self {
        Self
    }
}

impl DeviceDriver for LoopbackNetworkDriver {
    fn kind(&self) -> DeviceKind {
        DeviceKind::NetworkInterface
    }

    fn name(&self) -> &'static str {
        "loopback-net0"
    }

    fn security(&self) -> DeviceSecurity {
        DeviceSecurity::new(SecurityClass::Internal, false)
    }

    fn read(&self, buffer: &mut [u8]) -> Result<usize, DeviceError> {
        copy_c_abi_metadata(&MirageNetworkInterfaceDescriptor::loopback(), buffer)
    }

    fn write(&self, data: &[u8]) -> Result<usize, DeviceError> {
        Ok(data.len())
    }
}

pub struct InputControllerDriver;

impl InputControllerDriver {
    pub const fn new() -> Self {
        Self
    }
}

impl DeviceDriver for InputControllerDriver {
    fn kind(&self) -> DeviceKind {
        DeviceKind::InputController
    }

    fn name(&self) -> &'static str {
        "empty-input-fallback"
    }

    fn security(&self) -> DeviceSecurity {
        DeviceSecurity::new(SecurityClass::Internal, false)
    }

    fn read(&self, _buffer: &mut [u8]) -> Result<usize, DeviceError> {
        Ok(0)
    }
}

const GRAPHICS_CONFIGURE_BUSY_RETRIES: usize = 8;

fn configure_framebuffer_with_retry(
    framebuffer: Option<FramebufferInfo>,
) -> Result<(), DeviceError> {
    let mut attempt = 0;
    loop {
        match FRAMEBUFFER_DRIVER.configure(framebuffer) {
            Err(DeviceError::Busy) if attempt < GRAPHICS_CONFIGURE_BUSY_RETRIES => {
                attempt += 1;
                crate::arch::x86_64::cpu_relax();
            }
            result => return result,
        }
    }
}

fn configure_gpu_capability_with_retry(
    framebuffer: Option<FramebufferInfo>,
) -> Result<(), DeviceError> {
    let mut attempt = 0;
    loop {
        match GPU_CAPABILITY_DRIVER.configure(framebuffer) {
            Err(DeviceError::Busy) if attempt < GRAPHICS_CONFIGURE_BUSY_RETRIES => {
                attempt += 1;
                crate::arch::x86_64::cpu_relax();
            }
            result => return result,
        }
    }
}

pub fn configure_graphics_devices(framebuffer: Option<FramebufferInfo>) -> Result<(), DeviceError> {
    device_bootdiag_start("configure_graphics_devices");
    device_bootflow("[bootflow 3.3] device-manager: framebuffer configure enter");
    device_bootdiag_start("FRAMEBUFFER_DRIVER.configure");
    match configure_framebuffer_with_retry(framebuffer) {
        Ok(()) => {
            device_bootflow("[bootflow 3.3] device-manager: framebuffer configure ok");
            device_bootdiag_ok("FRAMEBUFFER_DRIVER.configure")
        }
        Err(DeviceError::Busy) if FRAMEBUFFER_DRIVER.is_online() => {
            device_bootflow(
                "[bootflow 3.3] device-manager: framebuffer configure skipped: already online",
            );
            device_bootdiag_degraded("FRAMEBUFFER_DRIVER.configure", DeviceError::Busy);
        }
        Err(error) => {
            device_bootflow(
                "[bootflow 3.3] device-manager: framebuffer configure failed: device error",
            );
            device_bootdiag_error("FRAMEBUFFER_DRIVER.configure", error);
            return Err(error);
        }
    }

    device_bootflow("[bootflow 3.4] device-manager: gpu capability configure enter");
    device_bootdiag_start("GPU_CAPABILITY_DRIVER.configure");
    match configure_gpu_capability_with_retry(framebuffer) {
        Ok(()) => {
            device_bootflow("[bootflow 3.4] device-manager: gpu capability configure ok");
            device_bootdiag_ok("GPU_CAPABILITY_DRIVER.configure")
        }
        Err(DeviceError::Busy) if FRAMEBUFFER_DRIVER.is_online() => {
            device_bootflow("[bootflow 3.4] device-manager: gpu capability configure skipped: framebuffer already online");
            device_bootdiag_degraded("GPU_CAPABILITY_DRIVER.configure", DeviceError::Busy);
        }
        Err(error) => {
            device_bootflow(
                "[bootflow 3.4] device-manager: gpu capability configure failed: device error",
            );
            device_bootdiag_error("GPU_CAPABILITY_DRIVER.configure", error);
            return Err(error);
        }
    }
    device_bootdiag_ok("configure_graphics_devices");
    Ok(())
}

static SERIAL_CONSOLE_DRIVER: SerialConsoleDriver = SerialConsoleDriver::new();
static SYSTEM_TIMER_DRIVER: SystemTimerDriver = SystemTimerDriver::new();
static BLOCK_STORAGE_DRIVER: BlockStorageDriver = BlockStorageDriver::new();
static FRAMEBUFFER_DRIVER: FramebufferDriver = FramebufferDriver::new();
static GPU_CAPABILITY_DRIVER: GpuCapabilityDriver = GpuCapabilityDriver::new();
static LOOPBACK_NETWORK_DRIVER: LoopbackNetworkDriver = LoopbackNetworkDriver::new();
static INPUT_CONTROLLER_DRIVER: InputControllerDriver = InputControllerDriver::new();

pub fn system_timer() -> &'static SystemTimerDriver {
    &SYSTEM_TIMER_DRIVER
}

pub const fn built_in_block_storage() -> &'static BlockStorageDriver {
    &BLOCK_STORAGE_DRIVER
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::x86_64::boot::VirtualAddress;

    fn boot_framebuffer() -> FramebufferInfo {
        FramebufferInfo {
            address: VirtualAddress(0xffff_8000_000b_8000),
            width: 80,
            height: 25,
            pitch: 160,
            bits_per_pixel: 16,
            red_mask_size: 5,
            red_mask_shift: 11,
            green_mask_size: 6,
            green_mask_shift: 5,
            blue_mask_size: 5,
            blue_mask_shift: 0,
        }
    }

    fn test_framebuffer() -> FramebufferInfo {
        FramebufferInfo {
            address: VirtualAddress(0xffff_8000_fd00_0000),
            width: 1024,
            height: 768,
            pitch: 4096,
            bits_per_pixel: 32,
            red_mask_size: 8,
            red_mask_shift: 16,
            green_mask_size: 8,
            green_mask_shift: 8,
            blue_mask_size: 8,
            blue_mask_shift: 0,
        }
    }

    fn read_framebuffer_descriptor() -> MirageFramebufferDescriptor {
        let mut bytes = [0u8; core::mem::size_of::<MirageFramebufferDescriptor>()];
        FRAMEBUFFER_DRIVER.read(&mut bytes).unwrap();
        unsafe { core::ptr::read_unaligned(bytes.as_ptr() as *const MirageFramebufferDescriptor) }
    }

    fn read_gpu_capability_descriptor() -> MirageGpuCapabilityDescriptor {
        let mut bytes = [0u8; core::mem::size_of::<MirageGpuCapabilityDescriptor>()];
        GPU_CAPABILITY_DRIVER.read(&mut bytes).unwrap();
        unsafe { core::ptr::read_unaligned(bytes.as_ptr() as *const MirageGpuCapabilityDescriptor) }
    }

    #[test]
    fn configure_graphics_devices_accepts_normal_boot_framebuffer_and_can_clear_it() {
        let framebuffer = boot_framebuffer();

        configure_graphics_devices(Some(framebuffer)).unwrap();

        let fb = read_framebuffer_descriptor();
        assert_eq!(fb.address, framebuffer.address.0);
        assert_eq!(fb.width, framebuffer.width);
        assert_eq!(fb.height, framebuffer.height);
        assert_eq!(fb.pitch, framebuffer.pitch);
        assert_eq!(fb.bytes, framebuffer.pitch * framebuffer.height);
        assert_eq!(fb.bits_per_pixel, framebuffer.bits_per_pixel);
        assert_eq!(fb.flags, MirageFramebufferDescriptor::FLAG_PRESENT);

        let gpu = read_gpu_capability_descriptor();
        assert_eq!(
            gpu.flags,
            MirageGpuCapabilityDescriptor::FLAG_LINEAR_FRAMEBUFFER
        );
        assert_eq!(gpu.framebuffer_count, 1);
        assert_eq!(gpu.preferred_width, framebuffer.width);
        assert_eq!(gpu.preferred_height, framebuffer.height);
        assert_eq!(gpu.preferred_bits_per_pixel, framebuffer.bits_per_pixel);

        configure_graphics_devices(None).unwrap();

        let fb = read_framebuffer_descriptor();
        assert_eq!(fb.flags & MirageFramebufferDescriptor::FLAG_PRESENT, 0);
        assert_eq!(fb.width, 0);
        assert_eq!(fb.height, 0);

        let gpu = read_gpu_capability_descriptor();
        assert_eq!(gpu.flags, 0);
        assert_eq!(gpu.framebuffer_count, 0);
    }

    #[test]
    fn framebuffer_reconfigure_is_nonblocking_after_initial_success() {
        let driver = FramebufferDriver::new();
        assert_eq!(driver.configure(Some(test_framebuffer())), Ok(()));
        assert!(driver.is_online());

        let _held_descriptor = driver.descriptor.lock();
        assert_eq!(driver.configure(Some(test_framebuffer())), Ok(()));
        assert!(driver.is_online());
    }

    #[test]
    fn framebuffer_first_configure_reports_busy_if_descriptor_is_held() {
        let driver = FramebufferDriver::new();
        let _held_descriptor = driver.descriptor.lock();

        assert_eq!(
            driver.configure(Some(test_framebuffer())),
            Err(DeviceError::Busy)
        );
        assert!(!driver.is_online());
    }

    #[test]
    fn gpu_capability_reconfigure_is_nonblocking_after_initial_success() {
        let driver = GpuCapabilityDriver::new();
        assert_eq!(driver.configure(Some(test_framebuffer())), Ok(()));

        let _held_descriptor = driver.descriptor.lock();
        assert_eq!(driver.configure(Some(test_framebuffer())), Ok(()));
    }
}
