//! Bounded early xHCI Bulk-Only Transport. Probe directly attached USB 2
//! full/high-speed and USB 3 SuperSpeed/SuperSpeedPlus SCSI disks, LUN 0.
//! Only the validated QFS root is admitted to the runtime block registry. Writes and SYNCHRONIZE CACHE are only
//! enabled by the experimental qfs-root-usb boot profile.
//! DMA is identity-mapped and permanently pinned; bounded probe STALL recovery, no hotplug.
use super::*;
use crate::kernel::device::BlockStorageDevice;
use core::sync::atomic::{fence, Ordering};

// A rejected disk may still own DMA until the controller is stopped.
// Never recycle its rings/data for a different slot during the same scan.
static mut OUT_RING: [XhciAlignedPageU64<64>; MAX_USB_DEVICES] =
    [const { XhciAlignedPageU64([0; 64]) }; MAX_USB_DEVICES];
static mut IN_RING: [XhciAlignedPageU64<64>; MAX_USB_DEVICES] =
    [const { XhciAlignedPageU64([0; 64]) }; MAX_USB_DEVICES];
static mut DATA: [XhciPage; MAX_USB_DEVICES] =
    [const { XhciPage([0; XHCI_PAGE_SIZE]) }; MAX_USB_DEVICES];
// Storage has longer completion latency than control transfers on real sticks.
const BOT_EVENT_POLL_LIMIT: usize = 10_000_000;
static DISK: crate::kernel::sync::SpinLock<Option<Disk>> = crate::kernel::sync::SpinLock::new(None);

struct Disk {
    device_id: u8, slot: u8, in_dci: u8, out_dci: u8,
    head: [usize; 2], cycle: [bool; 2],
    tag: u32, sectors: u64, size: usize, failed: bool,
    probe_recovery: bool,
    #[cfg(feature="qfs-root-usb")]
    cache: CachePolicy,
}

#[cfg(feature="qfs-root-usb")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CachePolicy { ReadOnly, Sync10, Sync16, WriteThrough, Fua }

#[cfg(feature="qfs-root-usb")]
impl CachePolicy {
    fn writable(self)->bool { self!=Self::ReadOnly }
}

#[cfg(feature="qfs-root-usb")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CacheAttempt { Full, Mode6, Mode10, ReadOnly }

#[cfg(feature="qfs-root-usb")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RootAdmission { Ready, Retry(CacheAttempt), Unavailable, Reject }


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
fn csw_status_with_residue(b: &[u8; 13], tag: u32,residue:u32) -> Result<bool, UsbKbdError> {
    if b[..4] != 0x53425355u32.to_le_bytes() ||
        b[4..8] != tag.to_le_bytes() || b[8..12] != residue.to_le_bytes() || b[12] > 1 {
        return Err(error());
    }
    Ok(b[12] == 0)
}
#[cfg(test)]
fn csw_status(b:&[u8;13],tag:u32)->Result<bool,UsbKbdError>{csw_status_with_residue(b,tag,0)}
#[cfg(test)]
fn valid_csw(b: &[u8; 13], tag: u32) -> bool { csw_status(b,tag) == Ok(true) }
fn bulk_packet_supported(speed: UsbSpeed, packet: u16, burst: Option<u8>) -> bool {
    match speed {
        UsbSpeed::Full => matches!(packet,8|16|32|64) && burst.is_none(),
        UsbSpeed::High => packet == 512 && burst.is_none(),
        UsbSpeed::Super => packet == 1024 && burst.is_some_and(|n| n <= 15),
        _ => false,
    }
}
fn bot_candidate(d: &UsbDeviceRecord) -> bool {
    d.active && d.parent_slot==0 && d.hub_interface.is_none() && d.is_mass_storage_bot_candidate && !d.is_hid_boot_keyboard_candidate && d.mouse_interrupt_in.is_none() && d.report_hids.iter().all(Option::is_none) &&
        bulk_packet_supported(d.speed_class,d.bulk_in_max_packet_size,d.bulk_in_max_burst) &&
        bulk_packet_supported(d.speed_class,d.bulk_out_max_packet_size,d.bulk_out_max_burst) &&
        d.bulk_in_endpoint & 0x80 != 0 && d.bulk_out_endpoint & 0x80 == 0 &&
        d.bulk_in_endpoint & 15 != 0 && d.bulk_out_endpoint & 15 != 0
}
fn read_cdb(lba: u32, count: u16) -> [u8; 10] {
    let mut cdb = [0; 10]; cdb[0] = 0x28;
    cdb[2..6].copy_from_slice(&lba.to_be_bytes());
    cdb[7..9].copy_from_slice(&count.to_be_bytes()); cdb
}
#[cfg(feature="qfs-root-usb")]
fn write_cdb(lba: u32, count: u16, fua: bool) -> [u8; 10] {
    let mut cdb = read_cdb(lba,count); cdb[0] = 0x2a;
    if fua { cdb[1] |= 1<<3; }
    cdb
}
#[cfg(feature="qfs-root-usb")]
const SYNC10: [u8;10]=[0x35,0,0,0,0,0,0,0,0,0];
#[cfg(feature="qfs-root-usb")]
const SYNC16: [u8;16]=[0x91,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0];


#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum BulkCompletion { Complete(usize), Stalled(usize) }

// A STALL is only recoverable when the event names the submitted TRB,
// with a sane residual. Only the explicitly read-only probe path opts in.
fn classify_bulk_completion(pointer:u64,expected:u64,completion:u32,residual:usize,
    length:usize,allow_short:bool,allow_stall:bool)->Result<BulkCompletion,UsbKbdError>{
    if pointer!=expected{return Err(UsbKbdError::InvalidMmio("USB BOT wrong transfer TRB"));}
    if residual>length{return Err(UsbKbdError::InvalidMmio("USB BOT invalid transfer residue"));}
    let transferred=length-residual;
    match completion {
        1 if residual==0=>Ok(BulkCompletion::Complete(transferred)),
        13 if allow_short=>Ok(BulkCompletion::Complete(transferred)),
        6 if allow_stall=>Ok(BulkCompletion::Stalled(transferred)),
        6=>Err(UsbKbdError::InvalidMmio("USB BOT endpoint stalled")),
        13=>Err(UsbKbdError::InvalidMmio("USB BOT unexpected short transfer")),
        _=>Err(error()),
    }
}

// USB BOT 1.0 §6.7: clear a stalled bulk-IN pipe and receive the CSW.
// xHCI §4.10.2.1: Reset Endpoint, ClearFeature(ENDPOINT_HALT), then
// Set TR Dequeue Pointer at the next unused TRB/DCS. All calls are
// bounded and the endpoint is never rearmed if any step fails.
// This is deliberately restricted to probe commands before HID is armed
// or the QFS partition is published. Runtime I/O retains fail-closed behavior.
unsafe fn recover_probe_in(c:&mut XhciController,disk:&Disk)->Result<(),UsbKbdError>{
    let index=(disk.device_id-1) as usize;
    let control=(u64::from(disk.slot)<<24)|(u64::from(disk.in_dci)<<16);
    let reset=submit_command_and_wait_raw(c,0,0,control|(14<<10),"USB BOT Reset Endpoint")?;
    if reset.slot_id!=disk.slot{return Err(error());}
    let addr=0x80|u16::from(disk.in_dci/2);
    ep0_control_no_data(c,disk.device_id,disk.slot,0x02,1,0,addr,"USB BOT ClearFeature HALT")?;
    let next=dma_address(core::ptr::addr_of!(IN_RING[index].0[disk.head[1]*2]) as u64)?
        |u64::from(disk.cycle[1]);
    let dequeue=submit_command_and_wait_raw(c,next,0,control|(16<<10),"USB BOT Set TR Dequeue")?;
    if dequeue.slot_id!=disk.slot{return Err(error());}
    crate::boot_trace_substep!("[usb bot]", "probe bulk-IN stall recovered");
    Ok(())
}

unsafe fn transfer(c: &mut XhciController, hids: &mut [Option<HidDeviceRecord>], disk: &mut Disk,
                   input: bool, bytes: &mut [u8],allow_short:bool,long_wait:bool,allow_stall:bool) -> Result<BulkCompletion, UsbKbdError> {
    if bytes.is_empty() || bytes.len() > XHCI_PAGE_SIZE { return Err(error()); }
    let i = usize::from(input);
    let index=(disk.device_id-1) as usize;
    let ring = if input { core::ptr::addr_of_mut!(IN_RING[index].0) } else { core::ptr::addr_of_mut!(OUT_RING[index].0) } as *mut u64;
    let data = core::ptr::addr_of_mut!(DATA[index].0) as *mut u8;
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
    core::ptr::write_volatile(ring.add(head*2+1), bytes.len() as u64 | ((1u64 << 10 | 1 << 5 | (if input {1<<2}else{0}) | cycle) << 32));
    fence(Ordering::SeqCst);
    let endpoint = if input { disk.in_dci } else { disk.out_dci };
    mmio_write32((c.doorbells as *mut u8).add(disk.slot as usize * 4), 0, endpoint as u32);
    // SYNCHRONIZE CACHE is allowed to take seconds on removable media.
    // MFINDEX wraps every 2.048 s, so accumulate bounded deltas; also
    // cap polling with no clock progress so a dead controller cannot hang.
    let mut frame=if long_wait {mmio_read32(c.runtime as *mut u8,0)&0x3fff}else{0};
    let mut elapsed=0u32;
    let mut no_progress=0usize;
    let limit=if long_wait {1_000_000_000}else{BOT_EVENT_POLL_LIMIT};
    for poll in 0..limit {
        if long_wait && poll%1024==0 {
            let now=mmio_read32(c.runtime as *mut u8,0)&0x3fff;
            let delta=now.wrapping_sub(frame)&0x3fff;
            frame=now; elapsed=elapsed.saturating_add(delta);
            no_progress=if delta==0 {no_progress+1024}else{0};
            if elapsed>=80_000 || no_progress>=BOT_EVENT_POLL_LIMIT {break;}
        }
        let event = core::ptr::addr_of!(XHCI_EVENT_RING[c.bank].0) .cast::<u64>().add(c.event_index*2);
        let word = core::ptr::read_volatile(event.add(1));
        let control = (word >> 32) as u32;
        if control & 1 != u32::from(c.event_cycle) { core::hint::spin_loop(); continue; }
        fence(Ordering::SeqCst);
        let typ = (control >> 10) & 63;
        let slot = (control >> 24) as u8;
        let ep = ((control >> 16) & 31) as u8;
        if typ == 32 && slot == disk.slot && ep == endpoint {
            let pointer = core::ptr::read_volatile(event);
            acknowledge_event(c)?;
            let completion=word as u32>>24;
            let residual=(word as u32&0x00ff_ffff) as usize;
            let result=classify_bulk_completion(pointer,ring_phys+(head*16) as u64,
                completion,residual,bytes.len(),input&&allow_short,input&&allow_stall)
                .map_err(|error|{
                    crate::kprintln!("[usb bot] transfer error slot={} dci={} cc={} residue={} length={}",
                        disk.slot,endpoint,completion,residual,bytes.len());
                    error
                })?;
            let transferred=match result {BulkCompletion::Complete(n)|BulkCompletion::Stalled(n)=>n};
            disk.head[i] += 1;
            if disk.head[i] == 31 { disk.head[i] = 0; disk.cycle[i] = !disk.cycle[i]; }
            if input { core::ptr::copy_nonoverlapping(data, bytes.as_mut_ptr(), transferred);bytes[transferred..].fill(0); }
            return Ok(result);
        }
        if service_async_event(c,hids,Some((disk.slot,endpoint)))? {continue;}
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
    if transaction_status(c,hids,disk,cdb,data,input,false)?.0 { Ok(()) }
    else { Err(UsbKbdError::InvalidMmio("USB BOT SCSI command failed")) }
}

fn probe_relevant_bytes(requested:usize,transferred:usize,residue:usize)->Result<usize,UsbKbdError>{
    let invalid=UsbKbdError::InvalidMmio("USB BOT CSW residue inconsistent with probe data");
    let n=requested.checked_sub(residue).ok_or(invalid)?;
    if n>transferred || transferred>requested {return Err(invalid);}
    Ok(n)
}

unsafe fn transaction_status(c: &mut XhciController, hids: &mut [Option<HidDeviceRecord>], disk: &mut Disk,
                      cdb: &[u8], data: &mut [u8], input: bool,allow_short:bool) -> Result<(bool,usize), UsbKbdError> {
    disk.tag = disk.tag.wrapping_add(1);
    let tag = disk.tag;
    let mut request = cbw(tag, data.len() as u32, input, cdb);
    let long_wait=matches!(cdb[0],0x2a|0x35|0x91);
    // Recovery is only for boot-time capability/inquiry commands that
    // cannot write media. Never resend the CBW, and never recover a write
    // or a runtime flush using this path.
    let probe=disk.probe_recovery && !hids.iter().flatten().any(|h|h.polling_live)
        && matches!(cdb[0],0|0x03|0x12|0x1a|0x5a|0x35|0x91);
    transfer(c,hids,disk,false,&mut request,false,long_wait,false)?;
    let transferred=if data.is_empty(){0}else{
        match transfer(c,hids,disk,input,data,allow_short,long_wait,probe&&allow_short)? {
            BulkCompletion::Complete(n)=>n,
            BulkCompletion::Stalled(n)=>{recover_probe_in(c,disk)?;n}
        }
    };
    let mut status = [0; 13];
    if let BulkCompletion::Stalled(_)=transfer(c,hids,disk,true,&mut status,false,long_wait,probe)? {
        recover_probe_in(c,disk)?;
        // BOT permits a single CSW retry after clearing BULK-IN. A second
        // stall/invalid CSW requires a transport restart, not fake success.
        transfer(c,hids,disk,true,&mut status,false,long_wait,false)?;
    }
    let residue=u32::from_le_bytes(status[8..12].try_into().unwrap()) as usize;
    // Probe responses may contain padding (BOT §6.7.2). Trust only the
    // relevant bytes declared by a valid CSW, never data not transferred.
    let relevant=if probe&&allow_short {
        probe_relevant_bytes(data.len(),transferred,residue)?
    }else{transferred};
    let passed=csw_status_with_residue(&status,tag,(data.len()-relevant) as u32)
        .map_err(|e|{
            crate::kprintln!("[usb bot] invalid CSW opcode={:02x} tag={} residue={} status={}",
                cdb[0],tag,u32::from_le_bytes(status[8..12].try_into().unwrap()),status[12]);
            e
        })?;
    Ok((passed,relevant))
}

// Real removable devices may report Unit Attention or Not Ready on the
// first command after USB reset. Only retry a well-formed SCSI failure;
// never retry a transport/phase error using potentially live DMA rings.
unsafe fn make_ready(c: &mut XhciController, hids: &mut [Option<HidDeviceRecord>], disk: &mut Disk) -> Result<(), UsbKbdError> {
    for _ in 0..4 {
        if transaction_status(c,hids,disk,&[0;6],&mut [],false,false)?.0 { return Ok(()); }
        let mut sense=[0u8;18];
        let (passed,n)=transaction_status(c,hids,disk,&[3,0,0,0,18,0],&mut sense,true,true)?;
        if !passed || n<3 {return Err(error());}
        let key=match sense[0]&0x7f { 0x70|0x71=>sense[2]&15, 0x72|0x73=>sense[1]&15, _=>return Err(error()) };
        crate::kprintln!("[usb bot] TEST UNIT READY sense key={}",key);
        if !matches!(key,2|6) { return Err(UsbKbdError::InvalidMmio("USB SCSI device not ready")); }
    }
    Err(UsbKbdError::Timeout("USB SCSI TEST UNIT READY"))
}

// Cache negotiation never assumes write-through from a rejected SCSI
// command. Use only a successful flush, an explicit WCE=0 caching page,
// or FUA advertised by the device. Unverifiable clean media remain read-only.
#[cfg(feature="qfs-root-usb")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sense { key:u8, asc:u8, ascq:u8, current:bool }
#[cfg(feature="qfs-root-usb")]
fn parse_sense(bytes:&[u8])->Option<Sense> {
    match bytes.first().copied()?&0x7f {
        code @ (0x70|0x71) if bytes.len()>=14 && bytes[7]>=6 =>
            Some(Sense{key:bytes[2]&15,asc:bytes[12],ascq:bytes[13],current:code==0x70}),
        code @ (0x72|0x73) if bytes.len()>=4 =>
            Some(Sense{key:bytes[1]&15,asc:bytes[2],ascq:bytes[3],current:code==0x72}),
        _=>None,
    }
}
#[cfg(feature="qfs-root-usb")]
impl Sense {
    fn unsupported(self)->bool {
        self.current && self.key==5 && self.ascq==0 && matches!(self.asc,0x20|0x24)
    }
}
#[cfg(feature="qfs-root-usb")]
unsafe fn request_sense(c:&mut XhciController,hids:&mut[Option<HidDeviceRecord>],disk:&mut Disk)
    ->Result<Option<Sense>,UsbKbdError> {
    let mut bytes=[0;18];
    let (passed,n)=transaction_status(c,hids,disk,&[3,0,0,0,18,0],&mut bytes,true,true)?;
    let sense=if passed {parse_sense(&bytes[..n])}else{None};
    if let Some(s)=sense {
        crate::kprintln!("[usb cache] SCSI sense key={:02x} ASC={:02x} ASCQ={:02x} current={}",s.key,s.asc,s.ascq,s.current);
        if s.unsupported(){
            crate::boot_trace_substep!("[usb cache]", "SCSI command or field unsupported");
        }
    } else {
        crate::boot_trace_substep!("[usb cache]", "no valid SCSI sense details");
    }
    Ok(sense)
}

#[cfg(feature="qfs-root-usb")]
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum SyncResult { Passed, Unsupported, Rejected }
#[cfg(feature="qfs-root-usb")]
unsafe fn try_sync(c:&mut XhciController,hids:&mut[Option<HidDeviceRecord>],disk:&mut Disk,cdb:&[u8])
    ->Result<SyncResult,UsbKbdError> {
    for _ in 0..3 {
        if transaction_status(c,hids,disk,cdb,&mut [],false,false)?.0 {return Ok(SyncResult::Passed);}
        match request_sense(c,hids,disk)? {
            Some(s) if s.unsupported()=>return Ok(SyncResult::Unsupported),
            // A current Unit Attention can be cleared by REQUEST SENSE.
            Some(s) if s.current && s.key==6=>continue,
            _=>return Ok(SyncResult::Rejected),
        }
    }
    Ok(SyncResult::Rejected)
}

#[cfg(feature="qfs-root-usb")]
fn parse_cache_mode(bytes:&[u8],ten:bool)->Option<CachePolicy> {
    let (header,advertised,device,desc_len)=if ten {
        if bytes.len()<8{return None;}
        (8,usize::from(u16::from_be_bytes([bytes[0],bytes[1]]))+2,
            bytes[3],usize::from(u16::from_be_bytes([bytes[6],bytes[7]])))
    } else {
        if bytes.len()<4{return None;}
        (4,usize::from(bytes[0])+1,bytes[2],usize::from(bytes[3]))
    };
    if advertised<header || advertised>bytes.len(){return None;}
    // Require a complete standard caching mode page. The WP and DPOFUA
    // bits belong to the mode parameter header, WCE to page 08h.
    let pos=header+desc_len;
    if pos+3>advertised || bytes[pos]&0x7f!=8 ||
        bytes[pos+1]<10 || pos+2+usize::from(bytes[pos+1])>advertised {return None;}
    Some(if device&0x80!=0 {CachePolicy::ReadOnly}
         else if bytes[pos+2]&4==0 {CachePolicy::WriteThrough}
         else if device&0x10!=0 {CachePolicy::Fua}
         else {CachePolicy::ReadOnly})
}

#[cfg(feature="qfs-root-usb")]
unsafe fn mode_cache(c:&mut XhciController,hids:&mut[Option<HidDeviceRecord>],disk:&mut Disk,ten:bool)
    ->Result<Option<CachePolicy>,UsbKbdError> {
    let mut data=[0u8;64];
    // Request current caching page with block descriptors permitted;
    // parse the actual descriptor length rather than requiring DBD.
    let six=[0x1a,0,8,0,64,0];
    let ten_cdb=[0x5a,0,8,0,0,0,0,0,64,0];
    let cdb:&[u8]=if ten {&ten_cdb}else{&six};
    crate::boot_trace_substep!("[usb cache]",if ten {"MODE SENSE(10) caching page"}else{"MODE SENSE(6) caching page"});
    let (passed,n)=transaction_status(c,hids,disk,cdb,&mut data,true,true)?;
    if passed {return Ok(parse_cache_mode(&data[..n],ten));}
    let _=request_sense(c,hids,disk)?;
    Ok(None)
}

#[cfg(feature="qfs-root-usb")]
unsafe fn negotiate_cache(c:&mut XhciController,hids:&mut[Option<HidDeviceRecord>],disk:&mut Disk,attempt:CacheAttempt)
    ->Result<CachePolicy,(UsbKbdError,CacheAttempt)> {
    if attempt==CacheAttempt::ReadOnly {return Ok(CachePolicy::ReadOnly);}
    if attempt==CacheAttempt::Full {
        crate::boot_trace_substep!("[usb cache]", "probe SYNCHRONIZE CACHE(10)");
        match try_sync(c,hids,disk,&SYNC10).map_err(|e|(e,CacheAttempt::Mode6))? {
            SyncResult::Passed=>return Ok(CachePolicy::Sync10),
            SyncResult::Rejected=>return Ok(CachePolicy::ReadOnly),
            SyncResult::Unsupported=>{}
        }
        crate::boot_trace_substep!("[usb cache]", "probe SYNCHRONIZE CACHE(16)");
        match try_sync(c,hids,disk,&SYNC16).map_err(|e|(e,CacheAttempt::Mode6))? {
            SyncResult::Passed=>return Ok(CachePolicy::Sync16),
            SyncResult::Rejected=>return Ok(CachePolicy::ReadOnly),
            SyncResult::Unsupported=>{}
        }
    }
    if attempt!=CacheAttempt::Mode10 {
        if let Some(policy)=mode_cache(c,hids,disk,false).map_err(|e|(e,CacheAttempt::Mode10))? {return Ok(policy);}
    }
    Ok(mode_cache(c,hids,disk,true).map_err(|e|(e,CacheAttempt::ReadOnly))?.unwrap_or(CachePolicy::ReadOnly))
}

unsafe fn configure(c: &mut XhciController, dev: UsbDeviceRecord, disk: &Disk) -> Result<(), UsbKbdError> {
    if c.bank!=0 {return Err(error());}
    ep0_control_no_data(c,dev.id,dev.slot_id,0,9,dev.configuration_value as u16,0,"USB BOT SET_CONFIGURATION")?;
    let index = (dev.id-1) as usize;
    let context = &mut XHCI_INPUT_CONTEXTS[c.bank][index];
    context.0.fill(0);
    let stride = c.context_size as usize / 8;
    for i in 0..stride {
        context.0[stride+i] = core::ptr::read_volatile(core::ptr::addr_of!(XHCI_DEVICE_CONTEXTS[c.bank][index].0[i]));
    }
    let entries = disk.in_dci.max(disk.out_dci);
    let slot_word = context.0[stride] as u32;
    write_context_u32(c,context,1,0,(slot_word & !(31 << 27)) | ((entries as u32) << 27));
    write_context_u32(c,context,1,3,0);
    write_context_u32(c,context,0,1,1 | (1u32 << disk.in_dci) | (1u32 << disk.out_dci));
    for (endpoint,typ,ring,packet,burst) in [
        (disk.out_dci,2u32,core::ptr::addr_of_mut!(OUT_RING[index].0),dev.bulk_out_max_packet_size,dev.bulk_out_max_burst.unwrap_or(0)),
        (disk.in_dci,6u32,core::ptr::addr_of_mut!(IN_RING[index].0),dev.bulk_in_max_packet_size,dev.bulk_in_max_burst.unwrap_or(0)),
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
    let devices=USB_DRIVER_STACK.lock().devices;
    if let Some(dev)=devices.iter().flatten().copied().find(bot_candidate) {
        probe_device(dev);
    } else {
        crate::boot_trace_substep!("[usb bot]", "no supported direct BOT storage");
    }
}

fn probe_device(dev: UsbDeviceRecord) -> bool {
    let mut stack = USB_DRIVER_STACK.lock();
    let mut state = DISK.lock();
    if state.is_some() { return false; }
    crate::boot_trace_substep!("[usb bot 01]", "storage interface selected");
    crate::kprintln!("[usb bot] port={} speed={} packet={}/{} burst={:?}/{:?}",
        dev.port+1,dev.port_speed,dev.bulk_in_max_packet_size,dev.bulk_out_max_packet_size,
        dev.bulk_in_max_burst,dev.bulk_out_max_burst);
    let Some(mut controller) = stack.xhci else { return false; };
    if controller.command_failed { return false; }
    let mut disk = Disk {device_id:dev.id,slot:dev.slot_id,in_dci:dci(dev.bulk_in_endpoint),out_dci:dci(dev.bulk_out_endpoint),
        head:[0;2],cycle:[true;2],tag:0,sectors:0,size:0,failed:false,probe_recovery:true,
        #[cfg(feature="qfs-root-usb")]
        cache:CachePolicy::ReadOnly};
    let result = (|| unsafe {
        crate::boot_trace_substep!("[usb bot 02]", "configure bulk endpoints");
        configure(&mut controller,dev,&disk)?;
        let mut inquiry=[0u8;36];
        let (passed,n)=transaction_status(&mut controller,&mut stack.hids,&mut disk,&[0x12,0,0,0,36,0],&mut inquiry,true,true)?;
        if !passed || n<5 || inquiry[0]&0xe0 != 0 || inquiry[0]&0x1f != 0 {
            return Err(UsbKbdError::InvalidMmio("USB BOT LUN0 is not a direct-access disk"));
        }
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
        command(&mut controller,&mut stack.hids,&mut disk,&read_cdb(0,1),&mut sample[..size])?;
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
    // Rejected slots keep their distinct DMA buffers reserved until halt.
    let ready=!disk.failed;
    if ready { *state = Some(disk); }
    ready
}

#[cfg(feature="qfs-root-usb")]
pub(super) fn clear_root_probe() {
    *DISK.lock()=None;
    qfs_root::clear_partition();
}

#[cfg(feature="qfs-root-usb")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RootMatch {
    pub port: u8,
    signature: qfs_root::RootSignature,
}

#[cfg(feature="qfs-root-usb")]
pub(super) type RootScan=RootChoice<RootMatch>;

#[cfg(feature="qfs-root-usb")]
pub(super) fn scan_roots() -> RootScan {
    let devices=USB_DRIVER_STACK.lock().devices;
    let mut found=RootScan::None;
    for dev in devices.iter().flatten().copied() {
        if !bot_candidate(&dev) {
            if dev.is_mass_storage_bot_candidate {
                crate::kprintln!("[usb root] unsupported BOT port={} speed={} packets={}/{}",
                    dev.port+1,dev.port_speed,dev.bulk_in_max_packet_size,dev.bulk_out_max_packet_size);
            }
            continue;
        }
        if probe_device(dev) {
            match qfs_root::inspect(&USB_BOT_DRIVER) {
                Ok(signature)=>{
                    crate::kprintln!("[usb root] QFS candidate on root port {}",dev.port+1);
                    found.observe(RootMatch{port:dev.port,signature});
                }
                Err(reason)=>{
                    crate::kernel::boot_diagnostics::log(crate::kernel::boot_diagnostics::BootLogLevel::Warn,"USB QFS",reason);
                    crate::kprintln!("[usb root] rejected port {}: {}",dev.port+1,reason);
                }
            }
        }
        clear_root_probe();
        if found==RootScan::Ambiguous { break; }
    }
    if found==RootScan::None {
        crate::boot_trace_substep!("[usb discovery]", "no valid QFS disk on this controller");
    }
    found
}

#[cfg(feature="qfs-root-usb")]
pub(super) fn admit_root(expected: RootMatch, attempt: CacheAttempt) -> RootAdmission {
    let devices=USB_DRIVER_STACK.lock().devices;
    let Some(dev)=devices.iter().flatten().copied().find(|d| d.port==expected.port && bot_candidate(d))
    else {
        crate::boot_trace_substep!("[usb root]", "selected storage port not enumerated");
        return RootAdmission::Unavailable;
    };
    if !probe_device(dev) { return RootAdmission::Unavailable; }
    if qfs_root::inspect(&USB_BOT_DRIVER)!=Ok(expected.signature) {
        crate::boot_trace_substep!("[usb root]", "selected disk identity changed or no longer valid");
        clear_root_probe();
        return RootAdmission::Reject;
    }
    qfs_root::admit(expected.signature,attempt)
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
        let mut lba=first;
        for chunk in buffer.chunks_mut(XHCI_PAGE_SIZE) {
            let count=(chunk.len()/size) as u16;
            if unsafe { command(&mut c,&mut stack.hids,disk,&read_cdb(lba as u32,count),chunk) }.is_err() {
                stack.xhci=Some(c); disk.failed=true; return Err(DeviceError::Unsupported);
            }
            lba+=count as u64;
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
    #[test] fn probe_stall_requires_exact_trb_and_sane_residual() {
        let c=|ptr,cc,res,short,stall|classify_bulk_completion(ptr,0x1400,cc,res,64,short,stall);
        assert_eq!(c(0x1400,6,64,true,true),Ok(BulkCompletion::Stalled(0)));
        assert_eq!(c(0x1400,6,40,true,true),Ok(BulkCompletion::Stalled(24)));
        assert_eq!(c(0x1400,13,40,true,false),Ok(BulkCompletion::Complete(24)));
        assert!(c(0x1400,6,64,true,false).is_err());
        assert!(c(0x1410,6,64,true,true).is_err());
        assert!(c(0x1400,6,65,true,true).is_err());
        assert!(c(0x1400,4,64,true,true).is_err());
    }
    #[test] fn probe_csw_residue_allows_padding_not_missing_data() {
        assert_eq!(probe_relevant_bytes(64,64,40),Ok(24));
        assert_eq!(probe_relevant_bytes(64,24,40),Ok(24));
        assert_eq!(probe_relevant_bytes(64,0,64),Ok(0));
        assert!(probe_relevant_bytes(64,0,0).is_err());
        assert!(probe_relevant_bytes(64,24,39).is_err());
        assert!(probe_relevant_bytes(64,24,65).is_err());
    }
    #[test] fn bulk_speed_and_companion_validation() {
        assert!(bulk_packet_supported(UsbSpeed::Full,64,None));
        assert!(!bulk_packet_supported(UsbSpeed::Full,512,None));
        assert!(bulk_packet_supported(UsbSpeed::High,512,None));
        assert!(bulk_packet_supported(UsbSpeed::Super,1024,Some(15)));
        assert!(bulk_packet_supported(UsbSpeed::Super,1024,Some(0)));
        assert!(!bulk_packet_supported(UsbSpeed::Super,1024,None));
        assert!(!bulk_packet_supported(UsbSpeed::Super,512,Some(0)));
        assert!(!bulk_packet_supported(UsbSpeed::Super,1024,Some(16)));
        assert!(!bulk_packet_supported(UsbSpeed::High,512,Some(0)));
    }
    #[cfg(feature="qfs-root-usb")]
    #[test] fn scsi_sense_requires_current_unsupported_command() {
        let mut fixed=[0u8;18];
        fixed[0]=0x70;fixed[2]=5;fixed[7]=10;fixed[12]=0x20;
        assert!(parse_sense(&fixed).unwrap().unsupported());
        fixed[12]=0x24;
        assert!(parse_sense(&fixed).unwrap().unsupported());
        assert!(parse_sense(&fixed[..13]).is_none());
        fixed[7]=0;assert!(parse_sense(&fixed).is_none());
        assert!(parse_sense(&[0x72,5,0x20,0]).unwrap().unsupported());
        assert!(!parse_sense(&[0x73,5,0x20,0]).unwrap().unsupported());
        assert!(!parse_sense(&[0x72,3,0x11,0]).unwrap().unsupported());
        assert!(!parse_sense(&[0x72,5,0x20,1]).unwrap().unsupported());
    }
    #[cfg(feature="qfs-root-usb")]
    #[test] fn mode_sense_six_respects_cache_and_write_protection() {
        let mut data=[0u8;24];
        data[0]=23;data[4]=8;data[5]=18;
        assert_eq!(parse_cache_mode(&data,false),Some(CachePolicy::WriteThrough));
        data[6]=4;
        assert_eq!(parse_cache_mode(&data,false),Some(CachePolicy::ReadOnly));
        data[2]=0x10;
        assert_eq!(parse_cache_mode(&data,false),Some(CachePolicy::Fua));
        data[2]=0x90;
        assert_eq!(parse_cache_mode(&data,false),Some(CachePolicy::ReadOnly));
        assert!(!CachePolicy::ReadOnly.writable());
        assert!(CachePolicy::Fua.writable());
    }
    #[cfg(feature="qfs-root-usb")]
    #[test] fn mode_sense_ten_skips_block_descriptors_and_rejects_malformed_pages() {
        let mut data=[0u8;36];
        data[1]=34;data[7]=8;data[16]=0x88;data[17]=18;
        assert_eq!(parse_cache_mode(&data,true),Some(CachePolicy::WriteThrough));
        assert_eq!(parse_cache_mode(&data[..35],true),None);
        data[16]=0x48;assert_eq!(parse_cache_mode(&data,true),None);
        data[16]=8;data[17]=1;assert_eq!(parse_cache_mode(&data,true),None);
        data[17]=18;data[7]=40;assert_eq!(parse_cache_mode(&data,true),None);
    }
    #[cfg(feature="qfs-root-usb")]
    #[test] fn fua_and_sync_cdbs_preserve_data_and_cache_flags() {
        let normal=write_cdb(0x1234,8,false);
        let fua=write_cdb(0x1234,8,true);
        assert_eq!(normal[1],0);
        assert_eq!(fua[1],8);
        assert_eq!(&normal[2..],&fua[2..]);
        let sync=cbw(99,0,false,&SYNC16);
        assert_eq!(sync[14],16);
        assert_eq!(sync[15],0x91);
        assert_eq!(&sync[8..13],&[0;5]);
        assert_eq!(&SYNC10[1..],&[0;9]);
    }
    #[test] fn bot_wire_layout() {
        let c=read_cdb(0x12345678,1); assert_eq!(&c[2..6],&[0x12,0x34,0x56,0x78]); assert_eq!(c[8],1);
        assert_eq!(&read_cdb(7,8)[7..9], &[0,8]);
        let b=cbw(7,512,true,&c); assert_eq!(&b[..4],b"USBC"); assert_eq!(b[12],0x80); assert_eq!(b[14],10);
        let write=cbw(8,512,false,&[0x2a,0,0,0,0,1,0,0,1,0]);
        assert_eq!(write[12],0); assert_eq!(write[15],0x2a);
        let flush=cbw(9,0,false,&[0x35,0,0,0,0,0,0,0,0,0]);
        assert_eq!(&flush[8..13],&[0;5]); assert_eq!(flush[15],0x35);
        let mut s=[0;13]; s[..4].copy_from_slice(b"USBS"); s[4]=7;
        assert!(valid_csw(&s,7)); s[12]=1; assert_eq!(csw_status(&s,7),Ok(false));
        s[12]=2; assert!(csw_status(&s,7).is_err());
        s[12]=0; s[8]=1; assert!(!valid_csw(&s,7));
        assert_eq!(csw_status_with_residue(&s,7,1),Ok(true));
        assert!(csw_status_with_residue(&s,7,2).is_err());
    }
}

#[cfg(feature="qfs-root-usb")]
mod qfs_root {
    use super::*;
    use crate::kernel::block::{BlockDevice, BlockDeviceInfo, BlockDeviceKind, BlockError, validate_transfer};
    use crate::kernel::partition::{crc32,crc32_extend};
    // 4d495251-4653-4d52-8952-4f4f54000001, same as the image builder.
    const QFS_TYPE: [u8;16] = [0x51,0x52,0x49,0x4d,0x53,0x46,0x52,0x4d,0x89,0x52,0x4f,0x4f,0x54,0,0,1];
    const ESP_TYPE: [u8;16] = [0x28,0x73,0x2a,0xc1,0x1f,0xf8,0xd2,0x11,0xba,0x4b,0x00,0xa0,0xc9,0x3e,0xc9,0x3b];
    const QFS_NAME: &[u8] = b"Mirage QFS root";
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct RootSignature {
        disk_guid: [u8;16], partition_guid: [u8;16],
        capacity: u64, first:u64, count:u64,
    }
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

    fn le32(b:&[u8], i:usize)->u32 {u32::from_le_bytes(b[i..i+4].try_into().unwrap())}
    fn le64(b:&[u8], i:usize)->u64 {u64::from_le_bytes(b[i..i+8].try_into().unwrap())}
    fn read(device:&dyn BlockDevice,lba:u64,buf:&mut [u8])->Result<(), &'static str> {
        device.read_blocks(lba,(buf.len()/512) as u32,buf).map_err(|_|"USB sector read failed")
    }
    fn header(h:&[u8;512],here:u64,other:u64,entries:u64,last:u64)->Result<(), &'static str> {
        if &h[..8]!=b"EFI PART" || le32(h,8)!=0x10000 || le32(h,12)!=92 ||
            le64(h,24)!=here || le64(h,32)!=other || le64(h,40)!=34 ||
            le64(h,48)!=last-33 || le64(h,72)!=entries ||
            le32(h,80)!=128 || le32(h,84)!=128 {return Err("invalid GPT header geometry");}
        let mut bytes=*h; bytes[16..20].fill(0);
        if crc32(&bytes[..92])!=le32(h,16) {return Err("GPT header CRC mismatch");}
        Ok(())
    }
    fn named(b:&[u8],name:&[u8])->bool {
        b.chunks_exact(2).enumerate().all(|(i,c)| c[0]==name.get(i).copied().unwrap_or(0) && c[1]==0)
    }
    // Strictly recognize the two-partition qfsflash layout. Validate both
    // GPT copies and the entire table, not just its first 16 entries. This
    // is read-only; no writable device is published during discovery.
    pub(super) fn inspect(device:&dyn BlockDevice)->Result<RootSignature,&'static str> {
        let info=device.info();
        if info.block_size!=512 || info.block_count<4096 || info.block_count>u32::MAX as u64 {
            return Err("unsupported USB disk geometry");
        }
        let last=info.block_count-1;
        let mut mbr=[0;512]; read(device,0,&mut mbr)?;
        if mbr[510..512]!=[0x55,0xaa] || mbr[450]!=0xee ||
           le32(&mbr,454)!=1 || le32(&mbr,458) as u64!=last ||
           mbr[462..510].iter().any(|&v|v!=0) {return Err("invalid protective MBR");}
        crate::boot_trace_substep!("[usb qfs 01]", "validate primary and backup GPT");
        let mut primary=[0;512]; let mut backup=[0;512];
        read(device,1,&mut primary)?; read(device,last,&mut backup)?;
        header(&primary,1,last,2,last)?;
        header(&backup,last,1,last-32,last)?;
        if primary[56..72]!=backup[56..72] || primary[56..72]==[0;16] ||
           le32(&primary,88)!=le32(&backup,88) {return Err("GPT copies disagree");}
        // Stream both full entry tables in bounded chunks instead of
        // putting a 16 KiB table on the early kernel stack.
        let mut entries=[0;256];
        let mut chunk=[0;4096];
        let mut compare=[0;4096];
        let mut crc=0;
        let mut extra_entries=false;
        for i in 0..4u64 {
            read(device,2+i*8,&mut chunk)?;
            read(device,last-32+i*8,&mut compare)?;
            if chunk!=compare {return Err("backup GPT entry table differs");}
            crc=crc32_extend(crc,&chunk);
            if i==0 {
                entries.copy_from_slice(&chunk[..256]);
                extra_entries|=chunk[256..].iter().any(|&v|v!=0);
            } else {
                extra_entries|=chunk.iter().any(|&v|v!=0);
            }
        }
        if crc!=le32(&primary,88) {return Err("GPT entry CRC mismatch");}
        if entries[..16]!=ESP_TYPE || entries[128..144]!=QFS_TYPE ||
            !named(&entries[56..128],b"Mirage EFI") || !named(&entries[184..256],QFS_NAME) ||
            extra_entries ||
            entries[16..32]==[0;16] || entries[144..160]==[0;16] ||
            entries[16..32]==entries[144..160] {
            return Err("not the two-partition Mirage USB layout");
        }
        let es=le64(&entries,32); let ee=le64(&entries,40);
        let first=le64(&entries,160); let end=le64(&entries,168);
        if es<34 || es>ee || ee>=first || first>end || end>last-33 {
            return Err("GPT partition overlaps or exceeds device");
        }
        let count=end-first+1;
        let mut efi=[0;512];read(device,es,&mut efi)?;
        if efi[510..512]!=[0x55,0xaa] || &efi[82..90]!=b"FAT32   " {return Err("invalid Mirage EFI boot sector");}
        crate::boot_trace_substep!("[usb qfs 02]", "validate QFS superblock and extent");
        let mut sector=[0;512]; read(device,first,&mut sector)?;
        let sb=crate::kernel::fs::qfs_format::QfsSuperblock::parse_sector(&sector)
            .map_err(|_|"invalid QFS superblock")?;
        if sb.total_sectors==0 || sb.total_sectors>count {return Err("invalid QFS volume geometry");}
        Ok(RootSignature{disk_guid:primary[56..72].try_into().unwrap(),
            partition_guid:entries[144..160].try_into().unwrap(),
            capacity:info.block_count,first,count})
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        const SECTORS: usize = 4096;
        const LAST: u64 = (SECTORS - 1) as u64;
        const ROOT: usize = 512;
        struct MemDisk(std::vec::Vec<u8>);
        impl BlockDevice for MemDisk {
            fn info(&self) -> BlockDeviceInfo {
                BlockDeviceInfo { id:0, name:"test", kind:BlockDeviceKind::UsbDisk,
                    block_size:512, block_count:SECTORS as u64, readonly:true }
            }
            fn read_blocks(&self,lba:u64,count:u32,buf:&mut[u8])->Result<(),BlockError> {
                validate_transfer(self.info(),lba,count,buf.len())?;
                let offset=lba as usize*512;
                buf.copy_from_slice(&self.0[offset..offset+buf.len()]);
                Ok(())
            }
            fn write_blocks(&self,_:u64,_:u32,_:&[u8])->Result<(),BlockError> {
                panic!("root discovery must never write")
            }
            fn flush(&self)->Result<(),BlockError> { panic!("root discovery must never flush") }
        }
        fn n32(b:&mut[u8],i:usize,n:u32){b[i..i+4].copy_from_slice(&n.to_le_bytes());}
        fn n64(b:&mut[u8],i:usize,n:u64){b[i..i+8].copy_from_slice(&n.to_le_bytes());}
        fn gpt_header(here:u64,other:u64,table:u64,crc:u32,guid:u8)->[u8;512] {
            let mut h=[0;512];h[..8].copy_from_slice(b"EFI PART");
            n32(&mut h,8,0x10000);n32(&mut h,12,92);
            n64(&mut h,24,here);n64(&mut h,32,other);n64(&mut h,40,34);
            n64(&mut h,48,LAST-33);h[56..72].fill(guid);n64(&mut h,72,table);
            n32(&mut h,80,128);n32(&mut h,84,128);n32(&mut h,88,crc);
            let crc=crc32(&h[..92]);n32(&mut h,16,crc);h
        }
        fn refresh(d:&mut MemDisk,guid:u8) {
            let table=d.0[1024..1024+16384].to_vec();
            let crc=crc32(&table);
            let backup=(LAST as usize-32)*512;
            d.0[backup..backup+16384].copy_from_slice(&table);
            d.0[512..1024].copy_from_slice(&gpt_header(1,LAST,2,crc,guid));
            d.0[LAST as usize*512..].copy_from_slice(&gpt_header(LAST,1,LAST-32,crc,guid));
        }
        fn entry(b:&mut[u8],kind:[u8;16],id:u8,first:u64,last:u64,name:&[u8]) {
            b[..16].copy_from_slice(&kind);b[16..32].fill(id);
            n64(b,32,first);n64(b,40,last);
            for (i,&c) in name.iter().enumerate(){b[56+i*2]=c;}
        }
        fn disk()->MemDisk {
            let mut d=MemDisk(std::vec![0;SECTORS*512]);
            d.0[450]=0xee;n32(&mut d.0,454,1);n32(&mut d.0,458,LAST as u32);
            d.0[510..512].copy_from_slice(&[0x55,0xaa]);
            entry(&mut d.0[1024..1152],ESP_TYPE,1,34,511,b"Mirage EFI");
            entry(&mut d.0[1152..1280],QFS_TYPE,2,ROOT as u64,LAST-33,QFS_NAME);
            d.0[34*512+82..34*512+90].copy_from_slice(b"FAT32   ");
            d.0[35*512-2..35*512].copy_from_slice(&[0x55,0xaa]);
            let mut sb=crate::kernel::fs::qfs_format::QfsSuperblock::empty();
            sb.total_sectors=LAST-33-ROOT as u64+1;
            let mut sector=[0;512];sb.write_sector(&mut sector).unwrap();
            d.0[ROOT*512..(ROOT+1)*512].copy_from_slice(&sector);
            refresh(&mut d,3);d
        }
        #[test]
        fn recognizes_exact_mirage_layout_read_only() {
            let d=disk();let root=inspect(&d).unwrap();
            assert_eq!(root.first,ROOT as u64);
            assert_eq!(root.count,LAST-33-ROOT as u64+1);
        }
        #[test]
        fn rejects_bad_backup_header_or_table() {
            let mut d=disk();d.0[LAST as usize*512+16]^=1;
            assert_eq!(inspect(&d),Err("GPT header CRC mismatch"));
            let mut d=disk();d.0[(LAST as usize-32)*512+9000]^=1;
            assert_eq!(inspect(&d),Err("backup GPT entry table differs"));
        }
        #[test]
        fn rejects_hidden_additional_partition() {
            let mut d=disk();d.0[1024+40*128]=1;refresh(&mut d,3);
            assert_eq!(inspect(&d),Err("not the two-partition Mirage USB layout"));
        }
        #[test]
        fn rejects_overlapping_partitions_and_bad_qfs() {
            let mut d=disk();n64(&mut d.0,1024+40,ROOT as u64);refresh(&mut d,3);
            assert_eq!(inspect(&d),Err("GPT partition overlaps or exceeds device"));
            let mut d=disk();d.0[ROOT*512]^=1;
            assert_eq!(inspect(&d),Err("invalid QFS superblock"));
        }
        #[test]
        fn selected_identity_detects_disk_swap() {
            let mut d=disk();let expected=inspect(&d).unwrap();
            refresh(&mut d,4);assert_ne!(inspect(&d).unwrap(),expected);
            let mut d=disk();d.0[1152+16]=7;refresh(&mut d,3);
            assert_ne!(inspect(&d).unwrap(),expected);
        }
    }

    pub(super) fn clear_partition() { *PARTITION.lock()=None; }
    pub(super) fn admit(signature:RootSignature,attempt:CacheAttempt) -> RootAdmission {
        crate::boot_trace_substep!("[usb qfs 03]", "negotiate cache durability");
        let mut stack=USB_DRIVER_STACK.lock();
        let mut state=DISK.lock();
        let Some(disk)=state.as_mut().filter(|d|!d.failed) else{return RootAdmission::Reject;};
        let Some(mut c)=stack.xhci else{return RootAdmission::Reject;};
        let result=unsafe{negotiate_cache(&mut c,&mut stack.hids,disk,attempt)};
        stack.xhci=Some(c);
        let policy=match result {
            Ok(policy)=>policy,
            Err((error,next))=>{
                disk.failed=true;
                crate::kernel::boot_diagnostics::log(crate::kernel::boot_diagnostics::BootLogLevel::Warn,
                    "USB cache",error.message());
                return RootAdmission::Retry(next);
            }
        };
        disk.cache=policy;
        disk.probe_recovery=false;
        *PARTITION.lock()=Some((signature.first,signature.count));
        let message=match policy {
            CachePolicy::ReadOnly=>"read-only usb0p2: cache durability unverified or write protected",
            CachePolicy::Sync10=>"writable usb0p2: SYNCHRONIZE CACHE(10)",
            CachePolicy::Sync16=>"writable usb0p2: SYNCHRONIZE CACHE(16)",
            CachePolicy::WriteThrough=>"writable usb0p2: reported write-through cache",
            CachePolicy::Fua=>"writable usb0p2: FUA on every write",
        };
        crate::boot_trace_substep!("[usb qfs 04]",message);
        RootAdmission::Ready
    }

    pub fn configure_qfs_root() -> bool {
        PARTITION.lock().is_some() && usb_storage_ready()
    }

    pub fn qfs_root_read_only() -> bool {
        DISK.lock().as_ref().is_none_or(|d|d.failed || !d.cache.writable())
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
        let cdb:&[u8]=match disk.cache {
            // No writes are admitted for ReadOnly; FUA and explicitly
            // reported write-through require no volatile-cache flush.
            CachePolicy::ReadOnly|CachePolicy::WriteThrough|CachePolicy::Fua=>return Ok(()),
            CachePolicy::Sync10=>&SYNC10,
            CachePolicy::Sync16=>&SYNC16,
        };
        let mut c=stack.xhci.ok_or(DeviceError::NotFound)?;
        // A Unit Attention after runtime writes may mean a device reset
        // lost unflushed data. Unlike read-only boot probing, never retry
        // it and report success for a later barrier.
        let result=unsafe {
            let result=transaction_status(&mut c,&mut stack.hids,disk,cdb,&mut [],false,false);
            if matches!(result,Ok((false,_))) {
                let _=request_sense(&mut c,&mut stack.hids,disk);
            }
            result
        };
        stack.xhci=Some(c);
        if !matches!(result,Ok((true,0))){
            // Never silently relax a previously negotiated durability policy
            // after writes have been issued.
            disk.failed=true;
            crate::kernel::boot_diagnostics::log(crate::kernel::boot_diagnostics::BootLogLevel::Error,
                "USB cache","runtime cache flush failed; disk disabled");
            return Err(DeviceError::Unsupported);
        }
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
            if !disk.cache.writable(){return Err(DeviceError::Unsupported);}
            let fua=disk.cache==CachePolicy::Fua;
            let mut c=stack.xhci.ok_or(DeviceError::NotFound)?;
            let mut lba=start;
            for chunk in buf.chunks(XHCI_PAGE_SIZE){
                let mut bytes=[0;XHCI_PAGE_SIZE];bytes[..chunk.len()].copy_from_slice(chunk);
                let count=(chunk.len()/512) as u16;
                if unsafe{transaction(&mut c,&mut stack.hids,disk,&write_cdb(lba as u32,count,fua),&mut bytes[..chunk.len()],false)}.is_err(){
                    stack.xhci=Some(c);disk.failed=true;return Err(DeviceError::Unsupported);
                }
                lba+=count as u64;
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
pub use qfs_root::{configure_qfs_root, qfs_root_read_only, USB_QFS_ROOT_DRIVER};
