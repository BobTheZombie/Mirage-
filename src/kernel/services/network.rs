//! Fixed-size network service IPC ABI.
//!
//! These request messages are intentionally plain `repr(C)` values with no
//! borrowed data, allocation, or architecture-dependent padding requirements.
//! L1 validates descriptor ownership and user pointer ranges, then forwards one
//! of these messages to the registered network service endpoint.

use crate::kernel::process::ProcessId;

pub const NETWORK_SERVICE_ABI_VERSION: u16 = 1;

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkOpcode {
    Socket = 1,
    Bind = 2,
    Listen = 3,
    Accept = 4,
    Connect = 5,
    Sendmsg = 6,
    Recvmsg = 7,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkRequestHeader {
    pub abi_version: u16,
    pub opcode: u16,
    pub flags: u32,
    pub client_pid: u64,
    pub request_id: u64,
}

impl NetworkRequestHeader {
    pub const fn new(
        opcode: NetworkOpcode,
        client: ProcessId,
        request_id: u64,
        flags: u32,
    ) -> Self {
        Self {
            abi_version: NETWORK_SERVICE_ABI_VERSION,
            opcode: opcode as u16,
            flags,
            client_pid: client.raw(),
            request_id,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkSocketRequest {
    pub header: NetworkRequestHeader,
    pub socket_handle: u64,
    pub domain: i32,
    pub socket_type: i32,
    pub protocol: i32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkSockaddrRequest {
    pub header: NetworkRequestHeader,
    pub socket_handle: u64,
    pub addr_ptr: u64,
    pub addr_len: u32,
    pub value: i32,
    pub result_addr_len_ptr: u64,
    pub accepted_socket_handle: u64,
}

pub type NetworkBindRequest = NetworkSockaddrRequest;
pub type NetworkListenRequest = NetworkSockaddrRequest;
pub type NetworkAcceptRequest = NetworkSockaddrRequest;
pub type NetworkConnectRequest = NetworkSockaddrRequest;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkSendmsgRequest {
    pub header: NetworkRequestHeader,
    pub socket_handle: u64,
    pub message_ptr: u64,
    pub flags: u64,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkRecvmsgRequest {
    pub header: NetworkRequestHeader,
    pub socket_handle: u64,
    pub message_ptr: u64,
    pub flags: u64,
    pub reserved: u64,
}

pub trait NetworkIpcRequest {
    fn as_bytes(&self) -> &[u8];
}

macro_rules! impl_network_ipc_request {
    ($type:ty) => {
        impl NetworkIpcRequest for $type {
            fn as_bytes(&self) -> &[u8] {
                unsafe {
                    core::slice::from_raw_parts(
                        (self as *const Self).cast::<u8>(),
                        core::mem::size_of::<Self>(),
                    )
                }
            }
        }
    };
}

impl_network_ipc_request!(NetworkSocketRequest);
impl_network_ipc_request!(NetworkSockaddrRequest);
impl_network_ipc_request!(NetworkSendmsgRequest);
impl_network_ipc_request!(NetworkRecvmsgRequest);

const _: () = assert!(core::mem::size_of::<NetworkSocketRequest>() <= 64);
const _: () = assert!(core::mem::size_of::<NetworkSockaddrRequest>() <= 64);
const _: () = assert!(core::mem::size_of::<NetworkSendmsgRequest>() <= 64);
const _: () = assert!(core::mem::size_of::<NetworkRecvmsgRequest>() <= 64);

// Portable packet codec and firmware preparation; no hardware authority.
pub mod wire;
pub mod intel_wifi;
pub(crate) mod ax200_context;
pub(crate) mod ax200_hcmd;
pub(crate) mod ax200_scan;
pub(crate) mod ax200_peer;
pub(crate) mod ax200_connect;


// Boot-time read-only PCI inventory. Reuse the validated registry, never
// scan PCI configuration on a procfs read or enable bus mastering here.
use mirage_platform::{PlatformDevice,PlatformRegistry};
use crate::kernel::sync::SpinLock;
static NETWORK_PCI:SpinLock<[Option<PlatformDevice>;8]>=SpinLock::new([None;8]);
static DISCOVERED:core::sync::atomic::AtomicBool=core::sync::atomic::AtomicBool::new(false);
pub(crate) fn discover<const N:usize>(registry:&PlatformRegistry<N>){
    let mut devices=NETWORK_PCI.lock();*devices=[None;8];
    registry.platform_iter_pci(|d|{
        if d.class_code==Some(2){
            if let Some(slot)=devices.iter_mut().find(|v|v.is_none()){*slot=Some(d);}
        }
    });
    DISCOVERED.store(true,core::sync::atomic::Ordering::Release);
}
pub(crate) fn diagnostics(out:&mut impl core::fmt::Write,registered:bool)->core::fmt::Result{
    let devices=NETWORK_PCI.lock();
    let ax200=devices.iter().flatten().any(|d|d.vendor_id==Some(intel_wifi::AX200_VENDOR)
        &&d.device_id==Some(intel_wifi::AX200_DEVICE)&&d.subclass==Some(0x80));
    writeln!(out,"interface: mirage-network-v1\npci_inventory_available: {}\nax200_detected: {ax200}\nintel_wifi_feature: {}\nnetworkd_registered: {registered}",
        DISCOVERED.load(core::sync::atomic::Ordering::Acquire),cfg!(feature="hw-intel-wifi"))?;
    #[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
    let live=crate::arch::x86_64::ax200::is_live();
    #[cfg(not(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot"))))]
    let live=false;
    #[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
    let associated=crate::arch::x86_64::ax200::association_ready();
    #[cfg(not(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot"))))]
    let associated=false;
    writeln!(out,"wifi_transport: {}\nassociation: {}\nnetwork_sockets: unavailable\nwpa: {}",if live{"host-command-ready"}else{"not-initialized"},
        if associated{"ap-response-verified"}else{"not-associated"},if associated{"userspace-eapol-ready"}else{"not-bound"})?;
    #[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
    crate::arch::x86_64::ax200::diagnostics(out)?;
    #[cfg(not(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot"))))]
    writeln!(out,"firmware_upload: not-supported")?;
    crate::kernel::dma::ax200_status(out)?;
    #[cfg(not(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot"))))]
    writeln!(out,"access_point_scan: unavailable")?;
    writeln!(out,"wifi_dma: {}\ninterface_link: {}\ndhcp_client: not-bound\ndns_resolver: not-bound\ntls_transport: not-bound",if live{"identity-active-untranslated"}else{"not-active"},if associated{"associated-wpa-userspace"}else{"down"})?;
    for d in devices.iter().flatten(){
        writeln!(out,"device: {} {:?} {:04x}:{:04x} subclass={:02x}",
            d.name,d.location,d.vendor_id.unwrap_or(0),d.device_id.unwrap_or(0),d.subclass.unwrap_or(0))?;
        // PCI BAR inventory only: not a sized, exclusive, or mapped range.
        if d.vendor_id==Some(intel_wifi::AX200_VENDOR)&&d.device_id==Some(intel_wifi::AX200_DEVICE){
            for b in d.bars.iter().flatten().filter(|b|b.is_present()){
                writeln!(out,"ax200_bar{}: base={:#x} mmio={} width={} (inventory only)",b.index,b.base,b.is_mmio,if b.is_64bit{64}else{32})?;
            }
        }
    }
    Ok(())
}
