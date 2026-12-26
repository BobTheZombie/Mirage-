//! Minimal real xHCI Bulk-Only Transport. One directly attached USB 2 high-speed
//! or USB 3 SuperSpeed/SuperSpeedPlus SCSI-transparent disk, LUN 0. Writes and SYNCHRONIZE CACHE are only
//! enabled by the experimental qfs-root-usb boot profile.
//! DMA is identity-mapped and permanently pinned; no hotplug/reset recovery.
use super::*;
use crate::kernel::device::BlockStorageDevice;
use core::sync::atomic::{fence, Ordering};

static mut OUT_RING: XhciAlignedPageU64<64> = XhciAlignedPageU64([0; 64]);
static mut IN_RING: XhciAlignedPageU64<64> = XhciAlignedPageU64([0; 64]);
static mut DATA: XhciPage = XhciPage([0; XHCI_PAGE_SIZE]);
// Storage has longer completion latency than control transfers on real sticks.
const BOT_EVENT_POLL_LIMIT: usize = 10_000_000;
static DISK: crate::kernel::sync::SpinLock<Option<Disk>> = crate::kernel::sync::SpinLock::new(None);

struct Disk {
    slot: u8, in_dci: u8, out_dci: u8,
    head: [usize; 2], cycle: [bool; 2],
    tag: u32, sectors: u64, size: usize, failed: bool,
}

fn error() -> UsbKbdError { UsbKbdError::InvalidMmio("USB BOT transfer/protocol failure") }
fn dci(endpoint: u8) -> u8 { (endpoint & 15) * 2 + u8::from(endpoint & 0x80 != 0) }
fn cbw(tag: u32, len: u32, input: bool, cdb: &[u8]) -> [u8; 31] {
    let mut b = [0; 31];
    b[..4].copy_from_slice(&0x43425355u32.to_le_bytes());
    b[4..8].copy_from_slice(&tag.to_le_bytes());
    b[8..12].copy_from_slice(&len.to_le_bytes());
    b[12] = if input { 0x80 } else { 0 };
    b[14] = cdb.len() as u8;
    b[15..15+cdb.len()].copy_from_slice(cdb);
    b
}
fn csw_status(b: &[u8; 13], tag: u32) -> Result<bool, UsbKbdError> {
    if b[..4] != 0x53425355u32.to_le_bytes() ||
        b[4..8] != tag.to_le_bytes() || b[8..12] != [0; 4] || b[12] > 1 {
        return Err(error());
    }
    Ok(b[12] == 0)
}
fn valid_csw(b: &[u8; 13], tag: u32) -> bool { csw_status(b,tag) == Ok(true) }
fn bulk_packet_supported(speed: u8, packet: u16, burst: Option<u8>) -> bool {
    match speed {
        3 => packet == 512 && burst.is_none(),
        4 | 5 => packet == 1024 && burst.is_some_and(|n| n <= 15),
        _ => false,
    }
}
fn bot_candidate(d: &UsbDeviceRecord) -> bool {
    d.is_mass_storage_bot_candidate && !d.is_hid_boot_keyboard_candidate &&
        bulk_packet_supported(d.port_speed,d.bulk_in_max_packet_size,d.bulk_in_max_burst) &&
        bulk_packet_supported(d.port_speed,d.bulk_out_max_packet_size,d.bulk_out_max_burst) &&
        d.bulk_in_endpoint & 0x80 != 0 && d.bulk_out_endpoint & 0x80 == 0 &&
        d.bulk_in_endpoint & 15 != 0 && d.bulk_out_endpoint & 15 != 0
}
fn read_cdb(lba: u32) -> [u8; 10] {
    let mut cdb = [0; 10]; cdb[0] = 0x28;
    cdb[2..6].copy_from_slice(&lba.to_be_bytes()); cdb[8] = 1; cdb
}
#[cfg(feature="qfs-root-usb")]
fn write_cdb(lba: u32) -> [u8; 10] {
    let mut cdb = read_cdb(lba); cdb[0] = 0x2a; cdb
}

unsafe fn transfer(c: &mut XhciController, hids: &mut [Option<HidDeviceRecord>], disk: &mut Disk,
                   input: bool, bytes: &mut [u8]) -> Result<(), UsbKbdError> {
    if bytes.is_empty() || bytes.len() > XHCI_PAGE_SIZE { return Err(error()); }
    let i = usize::from(input);
    let ring = if input { core::ptr::addr_of_mut!(IN_RING.0) } else { core::ptr::addr_of_mut!(OUT_RING.0) } as *mut u64;
    let data = core::ptr::addr_of_mut!(DATA.0) as *mut u8;
    let phys = dma_address(data as u64)?;
    let ring_phys = dma_address(ring as u64)?;
    if !input { core::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()); }
    let head = disk.head[i]; let cycle = u64::from(disk.cycle[i]);
    if head == 30 {
        core::ptr::write_volatile(ring.add(62), ring_phys);
        core::ptr::write_volatile(ring.add(63), (6u64 << 42) | (1 << 33) | (cycle << 32));
    }
    core::ptr::write_volatile(ring.add(head*2), phys);
    fence(Ordering::SeqCst);
    core::ptr::write_volatile(ring.add(head*2+1), bytes.len() as u64 | ((1u64 << 10 | 1 << 5 | cycle) << 32));
    fence(Ordering::SeqCst);
    let endpoint = if input { disk.in_dci } else { disk.out_dci };
    mmio_write32((c.doorbells as *mut u8).add(disk.slot as usize * 4), 0, endpoint as u32);
    for _ in 0..BOT_EVENT_POLL_LIMIT {
        let event = core::ptr::addr_of!(XHCI_EVENT_RING.0) .cast::<u64>().add(c.event_index*2);
        let word = core::ptr::read_volatile(event.add(1));
        let control = (word >> 32) as u32;
        if control & 1 != u32::from(c.event_cycle) { core::hint::spin_loop(); continue; }
        fence(Ordering::SeqCst);
        let typ = (control >> 10) & 63;
        if typ == 34 { acknowledge_event(c)?; continue; }
        let slot = (control >> 24) as u8;
        let ep = ((control >> 16) & 31) as u8;
        if typ == 32 && slot == disk.slot && ep == endpoint {
            let pointer = core::ptr::read_volatile(event);
            acknowledge_event(c)?;
            if pointer != ring_phys + (head*16) as u64 || (word as u32 >> 24) != 1 ||
                word as u32 & 0x00ff_ffff != 0 { return Err(error()); }
            disk.head[i] += 1;
            if disk.head[i] == 31 { disk.head[i] = 0; disk.cycle[i] = !disk.cycle[i]; }
            if input { core::ptr::copy_nonoverlapping(data, bytes.as_mut_ptr(), bytes.len()); }
            return Ok(());
        }
        if typ == 32 {
            if let Some(hid) = hids.iter_mut().flatten().find(|h| h.polling_live && h.slot_id == slot && dci(h.interrupt_in_endpoint) == ep) {
                poll_hid_keyboard_once(c, hid)?;
                continue;
            }
            // Failed enumeration may leave a completion for another slot.
            // Its DMA context is never reused during this boot.
            if slot != disk.slot { acknowledge_event(c)?; continue; }
        }
        return Err(error());
    }
    Err(UsbKbdError::Timeout("USB BOT transfer"))
}

unsafe fn command(c: &mut XhciController, hids: &mut [Option<HidDeviceRecord>], disk: &mut Disk,
                  cdb: &[u8], data: &mut [u8]) -> Result<(), UsbKbdError> {
    transaction(c,hids,disk,cdb,data,true)
}

unsafe fn transaction(c: &mut XhciController, hids: &mut [Option<HidDeviceRecord>], disk: &mut Disk,
                      cdb: &[u8], data: &mut [u8], input: bool) -> Result<(), UsbKbdError> {
    if transaction_status(c,hids,disk,cdb,data,input)? { Ok(()) }
    else { Err(UsbKbdError::InvalidMmio("USB BOT SCSI command failed")) }
}

unsafe fn transaction_status(c: &mut XhciController, hids: &mut [Option<HidDeviceRecord>], disk: &mut Disk,
                      cdb: &[u8], data: &mut [u8], input: bool) -> Result<bool, UsbKbdError> {
    disk.tag = disk.tag.wrapping_add(1);
    let tag = disk.tag;
    let mut request = cbw(tag, data.len() as u32, input, cdb);
    transfer(c,hids,disk,false,&mut request)?;
    if !data.is_empty() { transfer(c,hids,disk,input,data)?; }
    let mut status = [0; 13];
    transfer(c,hids,disk,true,&mut status)?;
    csw_status(&status,tag)
}

// Real removable devices may report Unit Attention or Not Ready on the
// first command after USB reset. Only retry a well-formed SCSI failure;
// never retry a transport/phase error using potentially live DMA rings.
unsafe fn make_ready(c: &mut XhciController, hids: &mut [Option<HidDeviceRecord>], disk: &mut Disk) -> Result<(), UsbKbdError> {
    for _ in 0..4 {
        if transaction_status(c,hids,disk,&[0;6],&mut [],false)? { return Ok(()); }
        let mut sense=[0u8;18];
        command(c,hids,disk,&[3,0,0,0,18,0],&mut sense)?;
        let key=match sense[0]&0x7f { 0x70|0x71=>sense[2]&15, 0x72|0x73=>sense[1]&15, _=>return Err(error()) };
        crate::kprintln!("[usb bot] TEST UNIT READY sense key={}",key);
        if !matches!(key,2|6) { return Err(UsbKbdError::InvalidMmio("USB SCSI device not ready")); }
    }
    Err(UsbKbdError::Timeout("USB SCSI TEST UNIT READY"))
}

unsafe fn configure(c: &mut XhciController, dev: UsbDeviceRecord, disk: &Disk) -> Result<(), UsbKbdError> {
    ep0_control_no_data(c,dev.id,dev.slot_id,0,9,dev.configuration_value as u16,0,"USB BOT SET_CONFIGURATION")?;
    let index = (dev.id-1) as usize;
    let context = &mut XHCI_INPUT_CONTEXTS[index];
    context.0.fill(0);
    let stride = c.context_size as usize / 8;
    for i in 0..stride {
        context.0[stride+i] = core::ptr::read_volatile(core::ptr::addr_of!(XHCI_DEVICE_CONTEXTS[index].0[i]));
    }
    let entries = disk.in_dci.max(disk.out_dci);
    let slot_word = context.0[stride] as u32;
    write_context_u32(c,context,1,0,(slot_word & !(31 << 27)) | ((entries as u32) << 27));
    write_context_u32(c,context,1,3,0);
    write_context_u32(c,context,0,1,1 | (1u32 << disk.in_dci) | (1u32 << disk.out_dci));
    for (endpoint,typ,ring,packet,burst) in [
        (disk.out_dci,2u32,core::ptr::addr_of_mut!(OUT_RING.0),dev.bulk_out_max_packet_size,dev.bulk_out_max_burst.unwrap_or(0)),
        (disk.in_dci,6u32,core::ptr::addr_of_mut!(IN_RING.0),dev.bulk_in_max_packet_size,dev.bulk_in_max_burst.unwrap_or(0)),
    ] {
        (*ring).fill(0);
        let phys = dma_address(ring as u64)?;
        (*ring)[62] = phys;
        (*ring)[63] = (6u64 << 42) | (1 << 33) | (1 << 32);
        let ctx = endpoint as usize+1;
        write_context_u32(c,context,ctx,1,(3<<1)|(typ<<3)|((burst as u32)<<8)|((packet as u32)<<16));
        write_context_u32(c,context,ctx,2,(phys as u32)|1);
        write_context_u32(c,context,ctx,3,(phys>>32) as u32);
        write_context_u32(c,context,ctx,4,packet as u32);
    }
    let phys = dma_address(context.0.as_ptr() as u64)?;
    let event = submit_command_and_wait_raw(c,phys,0,(12<<10)|((dev.slot_id as u64)<<24),"USB BOT Configure Endpoint")?;
    if event.slot_id != dev.slot_id { return Err(error()); }
    Ok(())
}

pub(super) fn probe() {
    let mut stack = USB_DRIVER_STACK.lock();
    let mut state = DISK.lock();
    if state.is_some() { return; }
    let Some(dev) = stack.devices.iter().flatten().copied().find(bot_candidate) else {
        if stack.devices.iter().flatten().any(|d| d.is_mass_storage_bot_candidate) {
            crate::boot_trace_substep!("[usb bot]", "BOT found but unsupported endpoint/speed");
            for d in stack.devices.iter().flatten().filter(|d| d.is_mass_storage_bot_candidate) {
                crate::kprintln!("[usb bot] rejected port={} speed={} packets={}/{} bursts={:?}/{:?}",
                    d.port+1,d.port_speed,d.bulk_in_max_packet_size,d.bulk_out_max_packet_size,
                    d.bulk_in_max_burst,d.bulk_out_max_burst);
            }
        } else {
            crate::boot_trace_substep!("[usb bot]", "no direct BOT storage interface enumerated");
        }
        return;
    };
    crate::boot_trace_substep!("[usb bot 01]", "storage interface selected");
    crate::kprintln!("[usb bot] port={} speed={} packet={}/{} burst={:?}/{:?}",
        dev.port+1,dev.port_speed,dev.bulk_in_max_packet_size,dev.bulk_out_max_packet_size,
        dev.bulk_in_max_burst,dev.bulk_out_max_burst);
    let Some(mut controller) = stack.xhci else { return; };
    let mut disk = Disk {slot:dev.slot_id,in_dci:dci(dev.bulk_in_endpoint),out_dci:dci(dev.bulk_out_endpoint),
        head:[0;2],cycle:[true;2],tag:0,sectors:0,size:0,failed:false};
    let result = (|| unsafe {
        crate::boot_trace_substep!("[usb bot 02]", "configure bulk endpoints");
        configure(&mut controller,dev,&disk)?;
        crate::boot_trace_substep!("[usb bot 03]", "SCSI TEST UNIT READY");
        make_ready(&mut controller,&mut stack.hids,&mut disk)?;
        crate::boot_trace_substep!("[usb bot 04]", "SCSI READ CAPACITY");
        let mut capacity = [0u8;8];
        command(&mut controller,&mut stack.hids,&mut disk,&[0x25,0,0,0,0,0,0,0,0,0],&mut capacity)?;
        let last = u32::from_be_bytes(capacity[..4].try_into().map_err(|_|error())?);
        let size = u32::from_be_bytes(capacity[4..].try_into().map_err(|_|error())?) as usize;
        if last == u32::MAX || !matches!(size,512|4096) { return Err(error()); }
        disk.sectors = last as u64 + 1; disk.size = size;
        crate::boot_trace_substep!("[usb bot 05]", "read sector zero");
        let mut sample = [0u8;4096];
        command(&mut controller,&mut stack.hids,&mut disk,&read_cdb(0),&mut sample[..size])?;
        Ok::<(),UsbKbdError>(())
    })();
    stack.xhci = Some(controller);
    if result.is_ok() {
        crate::boot_trace_substep!("[usb bot 06]", "raw storage online");
        for record in stack.storage_devices.iter_mut().flatten() {
            if record.slot_id == dev.slot_id { record.bot_ready = true; }
        }
        crate::kprintln!("USB STORAGE [ONLINE] usb0 blocks={} block_size={}",disk.sectors,disk.size);
    } else {
        disk.failed = true;
        if let Err(error) = result {
            crate::kernel::boot_diagnostics::log(crate::kernel::boot_diagnostics::BootLogLevel::Error,
                "USB BOT", error.message());
            crate::kprintln!("USB STORAGE [FAILED: {}]",error.message());
        }
    }
    // Even on failure do not re-use DMA rings without a controller reset.
    *state = Some(disk);
}

pub fn usb_storage_ready() -> bool { DISK.lock().as_ref().is_some_and(|d| !d.failed) }
pub struct UsbBotDriver;
pub static USB_BOT_DRIVER: UsbBotDriver = UsbBotDriver;
impl DeviceDriver for UsbBotDriver {
    fn kind(&self)->DeviceKind { DeviceKind::BlockStorage }
    fn name(&self)->&'static str { "usb0" }
    fn security(&self)->DeviceSecurity { DeviceSecurity::new(SecurityClass::Confidential,true) }
    fn as_block_storage(&self)->Option<&dyn BlockStorageDevice> { Some(self) }
}
impl BlockStorageDevice for UsbBotDriver {
    fn sector_size(&self)->usize { DISK.lock().as_ref().filter(|d|!d.failed).map(|d|d.size).unwrap_or(512) }
    fn sector_count(&self)->u64 { DISK.lock().as_ref().filter(|d|!d.failed).map(|d|d.sectors).unwrap_or(0) }
    fn read_sectors(&self, first:u64, buffer:&mut [u8])->Result<usize,DeviceError> {
        let mut stack=USB_DRIVER_STACK.lock();
        let mut state=DISK.lock();
        let disk=state.as_mut().filter(|d|!d.failed).ok_or(DeviceError::NotFound)?;
        if buffer.is_empty() || buffer.len()%disk.size!=0 { return Err(DeviceError::BufferTooSmall); }
        if first.checked_add((buffer.len()/disk.size) as u64).map_or(true,|end|end>disk.sectors) { return Err(DeviceError::Unsupported); }
        let mut c=stack.xhci.ok_or(DeviceError::NotFound)?;
        let size=disk.size;
        for (i,chunk) in buffer.chunks_exact_mut(size).enumerate() {
            if unsafe { command(&mut c,&mut stack.hids,disk,&read_cdb((first+i as u64) as u32),chunk) }.is_err() {
                stack.xhci=Some(c); disk.failed=true; return Err(DeviceError::Unsupported);
            }
        }
        stack.xhci=Some(c); Ok(buffer.len())
    }
    // The whole-disk interface remains read-only: only the explicitly
    // identified QFS partition below can issue WRITE or flush commands.
    fn write_sectors(&self,_:u64,_:&[u8])->Result<usize,DeviceError> { Err(DeviceError::Unsupported) }
    fn flush(&self)->Result<(),DeviceError> { Ok(()) }
    fn discard(&self,_:u64,_:u64)->Result<(),DeviceError> { Err(DeviceError::Unsupported) }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn bulk_speed_and_companion_validation() {
        assert!(bulk_packet_supported(3,512,None));
        assert!(bulk_packet_supported(4,1024,Some(15)));
        assert!(bulk_packet_supported(5,1024,Some(0)));
        assert!(!bulk_packet_supported(4,1024,None));
        assert!(!bulk_packet_supported(4,512,Some(0)));
        assert!(!bulk_packet_supported(5,1024,Some(16)));
        assert!(!bulk_packet_supported(3,512,Some(0)));
    }
    #[test] fn bot_wire_layout() {
        let c=read_cdb(0x12345678); assert_eq!(&c[2..6],&[0x12,0x34,0x56,0x78]); assert_eq!(c[8],1);
        let b=cbw(7,512,true,&c); assert_eq!(&b[..4],b"USBC"); assert_eq!(b[12],0x80); assert_eq!(b[14],10);
        let write=cbw(8,512,false,&[0x2a,0,0,0,0,1,0,0,1,0]);
        assert_eq!(write[12],0); assert_eq!(write[15],0x2a);
        let flush=cbw(9,0,false,&[0x35,0,0,0,0,0,0,0,0,0]);
        assert_eq!(&flush[8..13],&[0;5]); assert_eq!(flush[15],0x35);
        let mut s=[0;13]; s[..4].copy_from_slice(b"USBS"); s[4]=7;
        assert!(valid_csw(&s,7)); s[12]=1; assert_eq!(csw_status(&s,7),Ok(false));
        s[12]=2; assert!(csw_status(&s,7).is_err());
        s[12]=0; s[8]=1; assert!(!valid_csw(&s,7));
    }
}

#[cfg(feature="qfs-root-usb")]
mod qfs_root {
    use super::*;
    use crate::kernel::block::{BlockDevice, BlockDeviceInfo, BlockDeviceKind, BlockError, validate_transfer};
    use crate::kernel::partition::parse_gpt;
    // 4d495251-4653-4d52-8952-4f4f54000001, same as the image builder.
    const QFS_TYPE: [u8;16] = [0x51,0x52,0x49,0x4d,0x53,0x46,0x52,0x4d,0x89,0x52,0x4f,0x4f,0x54,0,0,1];
    const QFS_NAME: &[u8] = b"Mirage QFS root";
    static PARTITION: crate::kernel::sync::SpinLock<Option<(u64,u64)>> = crate::kernel::sync::SpinLock::new(None);
    pub struct UsbRootPartition;
    pub static USB_QFS_ROOT_DRIVER: UsbRootPartition = UsbRootPartition;

    // Adapter for the existing CRC-checked GPT parser. The raw disk is read-only.
    impl BlockDevice for UsbBotDriver {
        fn info(&self) -> BlockDeviceInfo {
            BlockDeviceInfo { id:0,name:"usb0",kind:BlockDeviceKind::UsbDisk,
                block_size:self.sector_size() as u32,block_count:self.sector_count(),readonly:true }
        }
        fn read_blocks(&self,lba:u64,count:u32,buf:&mut [u8])->Result<(),BlockError> {
            validate_transfer(self.info(),lba,count,buf.len())?;
            if self.read_sectors(lba,buf).map_err(|_|BlockError::Io)? != buf.len() {return Err(BlockError::Io);}
            Ok(())
        }
        fn write_blocks(&self,_:u64,_:u32,_:&[u8])->Result<(),BlockError>{Err(BlockError::ReadOnly)}
        fn flush(&self)->Result<(),BlockError>{Ok(())}
    }

    fn root_error(reason: &'static str) -> bool {
        crate::kernel::boot_diagnostics::log(crate::kernel::boot_diagnostics::BootLogLevel::Error,
            "USB QFS", reason);
        false
    }
    pub fn configure_qfs_root() -> bool {
        if USB_BOT_DRIVER.sector_size()!=512 {return root_error("unsupported logical sector size");}
        crate::boot_trace_substep!("[usb qfs 01]", "read and validate GPT");
        let table=match parse_gpt(&USB_BOT_DRIVER) {
            Ok(t)=>t, Err(e)=>{crate::kprintln!("[USB QFS] GPT error: {:?}",e);return root_error("GPT parse/read failed");}
        };
        let mut candidates=table.partitions.iter().flatten().filter(|p|
            p.index==2 && p.type_guid==QFS_TYPE && p.name.starts_with(QFS_NAME) && p.name[QFS_NAME.len()..].iter().all(|&b|b==0));
        let Some(p)=candidates.next() else {return root_error("Mirage QFS partition not found");};
        let Some(end)=p.first_lba.checked_add(p.block_count) else {return root_error("partition extent overflow");};
        if candidates.next().is_some() || end>USB_BOT_DRIVER.sector_count() || table.partitions.iter().flatten().any(|other|
            other.index!=p.index && other.first_lba<end && p.first_lba<other.first_lba.saturating_add(other.block_count)) {
            return root_error("partition bounds or overlap invalid");
        }
        crate::boot_trace_substep!("[usb qfs 02]", "read QFS superblock");
        let mut sector=[0;512];
        if USB_BOT_DRIVER.read_sectors(p.first_lba,&mut sector).ok()!=Some(512) {return root_error("QFS superblock read failed");}
        let Ok(sb)=crate::kernel::fs::qfs_format::QfsSuperblock::parse_sector(&sector) else {return root_error("invalid QFS superblock");};
        if sb.total_sectors==0 || sb.total_sectors>p.block_count {return root_error("invalid QFS volume geometry");}
        // Require a real cache synchronization before exposing a writable root.
        crate::boot_trace_substep!("[usb qfs 03]", "verify cache synchronization");
        if sync_cache().is_err() {return root_error("SYNCHRONIZE CACHE failed");}
        *PARTITION.lock()=Some((p.first_lba,p.block_count));
        crate::boot_trace_substep!("[usb qfs 04]", "writable partition usb0p2 ready");
        true
    }

    fn translated(first:u64,bytes:usize)->Result<u64,DeviceError>{
        let (base,count)=(*PARTITION.lock()).ok_or(DeviceError::NotFound)?;
        if bytes==0 || bytes%512!=0 {return Err(DeviceError::BufferTooSmall);}
        if first.checked_add((bytes/512) as u64).is_none_or(|end|end>count) {return Err(DeviceError::Unsupported);}
        base.checked_add(first).ok_or(DeviceError::Unsupported)
    }
    fn sync_cache()->Result<(),DeviceError>{
        let mut stack=USB_DRIVER_STACK.lock();
        let mut state=DISK.lock();
        let disk=state.as_mut().filter(|d|!d.failed).ok_or(DeviceError::NotFound)?;
        let mut c=stack.xhci.ok_or(DeviceError::NotFound)?;
        let result=unsafe {transaction(&mut c,&mut stack.hids,disk,&[0x35,0,0,0,0,0,0,0,0,0],&mut [],false)};
        stack.xhci=Some(c);
        if result.is_err(){disk.failed=true;return Err(DeviceError::Unsupported);}
        Ok(())
    }
    impl DeviceDriver for UsbRootPartition {
        fn kind(&self)->DeviceKind{DeviceKind::BlockStorage}
        fn name(&self)->&'static str{"usb0p2"}
        fn security(&self)->DeviceSecurity{DeviceSecurity::new(SecurityClass::Confidential,true)}
        fn as_block_storage(&self)->Option<&dyn BlockStorageDevice>{Some(self)}
    }
    impl BlockStorageDevice for UsbRootPartition {
        fn sector_size(&self)->usize{512}
        fn sector_count(&self)->u64{(*PARTITION.lock()).map(|(_,count)|count).unwrap_or(0)}
        fn read_sectors(&self,first:u64,buf:&mut[u8])->Result<usize,DeviceError>{USB_BOT_DRIVER.read_sectors(translated(first,buf.len())?,buf)}
        fn write_sectors(&self,first:u64,buf:&[u8])->Result<usize,DeviceError>{
            let start=translated(first,buf.len())?;
            let mut stack=USB_DRIVER_STACK.lock();
            let mut state=DISK.lock();
            let disk=state.as_mut().filter(|d|!d.failed && d.size==512).ok_or(DeviceError::NotFound)?;
            let mut c=stack.xhci.ok_or(DeviceError::NotFound)?;
            for (i,chunk) in buf.chunks_exact(512).enumerate(){
                let mut bytes=[0;512];bytes.copy_from_slice(chunk);
                if unsafe{transaction(&mut c,&mut stack.hids,disk,&write_cdb((start+i as u64) as u32),&mut bytes,false)}.is_err(){
                    stack.xhci=Some(c);disk.failed=true;return Err(DeviceError::Unsupported);
                }
            }
            stack.xhci=Some(c);Ok(buf.len())
        }
        fn flush(&self)->Result<(),DeviceError>{sync_cache()}
        fn discard(&self,_:u64,_:u64)->Result<(),DeviceError>{Err(DeviceError::Unsupported)}
        fn write_zeroes(&self,first:u64,count:u64)->Result<(),DeviceError>{
            let bytes=usize::try_from(count.checked_mul(512).ok_or(DeviceError::Unsupported)?).map_err(|_|DeviceError::Unsupported)?;
            translated(first,bytes)?;
            for i in 0..count {self.write_sectors(first+i,&[0;512])?;}
            Ok(())
        }
    }
}
#[cfg(feature="qfs-root-usb")]
pub use qfs_root::{configure_qfs_root, USB_QFS_ROOT_DRIVER};
