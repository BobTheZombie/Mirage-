//! Bounded, controller-local USB topology for the early built-in host driver.
//! The existing BOT root transport stays exclusively on bank zero. Peers
//! admit USB devices and HID only; they never register writable disks.
//! DMA banks, including failed ones, remain pinned for this boot.
use super::*;
use crate::kernel::sync::SpinLock;

const HUBS:usize=4;
const CSC:u32=1<<17;
const DEBOUNCE_FRAMES:u32=800; // 100 ms at 125 us per microframe

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Hub {
    device:u8,slot:u8,root:u8,ports:u8,speed:UsbSpeed,
    multi_tt:bool,connected:u16,pending:u16,active:bool,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(super) struct Topology {
    started:bool,
    admission_blocked:bool,
    connected:u32,pending:u32,protected:u32,disconnect_pending:u32,
    recovery_attempts:u8,recovery_error:Option<UsbKbdError>,
    recovery_stage:&'static str,
    last_hid_iface:u8,last_hid_error:Option<UsbKbdError>,
    last_detach_port:u8,last_detach_status:u32,
    frame:u32,elapsed:u32,
    next_hid:usize,hub_cursor:usize,
    hubs:[Option<Hub>;HUBS],
    attaches:u64,detaches:u64,failures:u64,
}
impl Topology {
    pub(super) const fn new()->Self{
        Self{started:false,admission_blocked:false,connected:0,pending:0,protected:0,disconnect_pending:0,
            recovery_attempts:0,recovery_error:None,recovery_stage:"none",
            last_hid_iface:u8::MAX,last_hid_error:None,last_detach_port:0,last_detach_status:0,frame:0,elapsed:0,
            next_hid:0,hub_cursor:0,hubs:[None;HUBS],attaches:0,detaches:0,failures:0}
    }
}
static PEERS:SpinLock<[UsbDriverStackState;MAX_XHCI_CONTROLLERS-1]>=
    SpinLock::new([UsbDriverStackState::new();MAX_XHCI_CONTROLLERS-1]);

pub(super) fn start_primary_and_peers(platform:&PlatformRegistry<MAX_PLATFORM_DEVICE_EVENTS>){
    let primary=selected_xhci_function();
    {
        let mut stack=USB_DRIVER_STACK.lock();
        if let Some(mut c)=stack.xhci{
            // Primary may already have live HID rings from the boot path.
            start_runtime(&mut stack,&mut c,true);
            stack.xhci=Some(c);
        }
    }
    let mut peers=PEERS.lock();
    let mut bank=1;
    let mut assigned=[None;MAX_XHCI_CONTROLLERS-1];
    for amd in [true,false] {
        platform.platform_iter_pci(|device|{
            if bank>=MAX_XHCI_CONTROLLERS || (device.vendor_id==Some(0x1022))!=amd ||
                !matches!((device.class_code,device.subclass,device.prog_if),(Some(0x0c),Some(0x03),Some(0x30))){return;}
            let Some(function)=pci_function_from_platform_device(device) else{return;};
            if Some(function)==primary || assigned.contains(&Some(function)){return;}
            assigned[bank-1]=Some(function);
            // Consume a bank even on failure. A partially initialized
            // controller may still own that physical DMA reservation.
            let index=bank;bank+=1;
            let stack=&mut peers[index-1];
            let result=(||{
                let bar=device.mmio_bar(0).map(|b|b.base).or_else(||pci_mmio_bar_base(function,0x10))
                    .ok_or(DriverError::InvalidMmio("peer xHCI BAR0 missing"))?;
                let len=probe_xhci_bar_extent(function,bar)?;
                let region=map_mmio(PhysAddr(bar),len,MmioFlags::DEVICE)
                    .map_err(|_|DriverError::InvalidMmio("peer xHCI MMIO mapping"))?;
                enable_pci_command(function);
                let mut c=unsafe{bring_up_xhci(region.virt.0 as *mut u8,function,bar as usize,len,index)}
                    .map_err(|_|DriverError::InvalidMmio("peer xHCI bring-up"))?;
                if unsafe{submit_noop_command_and_wait(&mut c)}.is_err(){
                    let _=unsafe{halt_and_disable_dma(c.op as *mut u8,c.function)};
                    return Err(DriverError::InvalidMmio("peer xHCI No-Op failed"));
                }
                c.runtime_events=true;
                // Each root port has its controller's protocol/speed table.
                // All transfers below use c.bank, never bank zero.
                for port in 0..c.max_ports{
                    if unsafe{port_connected(c,port)}==Ok(true){
                        attach_root(stack,&mut c,port);
                    }
                }
                start_runtime(stack,&mut c,false);
                stack.xhci=Some(c);
                Ok::<(),DriverError>(())
            })();
            if let Err(e)=result{
                stack.topology.failures=stack.topology.failures.saturating_add(1);
                crate::kprintln!("[xhci peer] bank={} {:02x}:{:02x}.{} failed: {}",index,function.bus,function.device,function.function,e.message());
            }else{
                crate::kprintln!("[xhci peer] bank={} {:02x}:{:02x}.{} command/event online",index,function.bus,function.device,function.function);
            }
        });
    }
}

fn root_bit(port:u8)->u32{1u32<<port}
fn hub_bit(port:u8)->u16{1u16<<port}
fn connection_edge(previous:bool,connected:bool,changed:bool)->(bool,bool){
    // A latched connect-status change identifies a rapid unplug/replug even
    // when both snapshots show a connected device.
    (previous&&(!connected||changed),connected&&(!previous||changed))
}
unsafe fn root_status(c:&XhciController,port:u8)->u32{
    mmio_read32(c.op as *mut u8,portsc_offset(port))
}
unsafe fn clear_root_change(c:&XhciController,port:u8,status:u32){
    if status&CSC!=0{
        mmio_write32(c.op as *mut u8,portsc_offset(port),(status&PORTSC_PP)|CSC);
    }
}
fn start_runtime(stack:&mut UsbDriverStackState,c:&mut XhciController,primary:bool){
    stack.topology.next_hid=stack.hids.iter().flatten().map(|h|h.dma_index+1).max()
        .unwrap_or(0).max(stack.topology.next_hid);
    // Preserve any BOT-capable primary port, including the admitted QFS
    // root. Hotplug never resets or reassigns these ports.
    if primary{
        for d in stack.devices.iter().flatten(){
            if d.is_mass_storage_bot_candidate{stack.topology.protected|=root_bit(d.port);}
        }
    }
    c.runtime_events=true;
    // Primary root selection has finished. Only now initialize external
    // hubs, since their control requests must not interfere with BOT probes.
    for i in 0..stack.devices.len(){
        if let Some(d)=stack.devices[i]{
            if d.active && d.parent_slot==0 && d.hub_interface.is_some(){
                attach_hub(stack,c,d);
            }
        }
    }
    for port in 0..c.max_ports{
        let status=unsafe{root_status(c,port)};
        let bit=root_bit(port);
        let admitted=stack.devices.iter().flatten().any(|d|d.active&&d.port==port);
        if admitted || status&PORTSC_CCS!=0{stack.topology.connected|=bit;}
        // A device may have arrived between the initial scan and baseline.
        // Don't suppress its first deferred attach solely because CCS is set.
        if !admitted && status&PORTSC_CCS!=0 && stack.topology.protected&bit==0{
            stack.topology.pending|=bit;
        }
        unsafe{clear_root_change(c,port,status);}
    }
    stack.topology.frame=unsafe{mmio_read32(c.runtime as *mut u8,0)}&0x3fff;
    stack.topology.started=true;
    unsafe{retire_deferred(c,&mut stack.hids);}
}
fn attach_root(stack:&mut UsbDriverStackState,c:&mut XhciController,port:u8){
    if stack.topology.admission_blocked || c.command_failed || c.attempted as usize>=MAX_USB_DEVICES {return;}
    if unsafe{reset_connected_port(*c,port)}.is_err(){
        stack.topology.failures=stack.topology.failures.saturating_add(1);return;
    }
    c.attempted+=1;
    let id=c.attempted;
    match unsafe{enumerate_usb_device(c,id,port)}{
        Ok(d)=>{
            if stack.add_device(d){
                stack.topology.attaches=stack.topology.attaches.saturating_add(1);
                // Primary root admission has already run or this is an
                // independent HID-only peer. No late storage admission.
                if d.hub_interface.is_none(){admit_hids(stack,c,d);}
                else if stack.topology.started{attach_hub(stack,c,d);}
            }
        }
        Err(_)=>{stack.topology.failures=stack.topology.failures.saturating_add(1);
            crate::kprintln!("[usb topology] bank={} root={} enumeration failed",c.bank,port+1);}
    }
}
fn admit_hids(stack:&mut UsbDriverStackState,c:&mut XhciController,d:UsbDeviceRecord){
    if d.is_mass_storage_bot_candidate{return;}
    let mut candidates=[None;MAX_HID_DEVICES+2];
    // A composite wireless receiver must not lose its mouse because a
    // separate optional keyboard interface failed. Boot mouse takes priority;
    // when there is no boot mouse, probe relative report interfaces first.
    let keyboard_index=if d.mouse_interrupt_in.is_some(){1}else{MAX_HID_DEVICES+1};
    if d.is_hid_boot_keyboard_candidate{
        candidates[keyboard_index]=Some((d.hid_interface_number,UsbEndpointDescriptor{
            address:d.interrupt_in_endpoint,attributes:3,max_packet_size:d.interrupt_in_max_packet_size,
            interval:d.interrupt_in_interval,max_burst:d.interrupt_in_max_burst,
            bytes_per_interval:d.interrupt_in_bytes_per_interval},true,0));
    }
    if let (Some(iface),Some(ep))=(d.mouse_interface,d.mouse_interrupt_in){
        candidates[0]=Some((iface.number,ep,false,0));
    }
    for (i,h) in d.report_hids.iter().enumerate(){
        if let Some(h)=h{
            if let Some(ep)=h.endpoint{
                if h.descriptor_len!=0{
                    let index=if keyboard_index==1{i+2}else{i};
                    candidates[index]=Some((h.interface.number,ep,false,h.descriptor_len));
                }
            }
        }
    }
    if candidates.iter().all(Option::is_none) || stack.topology.next_hid>=MAX_HID_DEVICES{return;}
    if let Err(error)=unsafe{ep0_control_no_data(c,d.id,d.slot_id,0,9,u16::from(d.configuration_value),0,"USB HID Set Configuration")}{
        stack.topology.last_hid_error=Some(error);
        stack.topology.failures=stack.topology.failures.saturating_add(1);
        crate::kprintln!("[usb HID] bank={} slot={} SetConfiguration failed: {}",c.bank,d.slot_id,error.message());
        return;
    }
    let mut ready=[false;MAX_HID_DEVICES];
    for (iface,ep,keyboard,descriptor_len) in candidates.into_iter().flatten(){
        let index=stack.topology.next_hid;
        if index>=MAX_HID_DEVICES || c.command_failed{break;}
        if stack.hids.iter().flatten().any(|h|h.slot_id==d.slot_id &&
            (h.interrupt_in_endpoint==ep.address || h.interface_number==iface)){continue;}
        // Never recycle a partially configured endpoint's DMA ring.
        stack.topology.next_hid+=1;
        let mut h=HidDeviceRecord{device_id:d.id,dma_index:index,port:d.port,slot_id:d.slot_id,
            interface_number:iface,interrupt_in_endpoint:ep.address,max_packet_size:ep.max_packet_size,
            interval:ep.interval,speed_class:d.speed_class,max_burst:ep.max_burst,
            bytes_per_interval:ep.bytes_per_interval,configuration_value:d.configuration_value,
            polling_live:false,previous_report:HidBootKeyboardReport::default(),keyboard_locks:0,
            boot_keyboard:keyboard,report_descriptor_len:descriptor_len,mouse_layout:None,
            reports_seen:0,reports_ignored:0};
        match unsafe{configure_hid_endpoint(c,&mut h)}{
            Ok(true)=>ready[index]=true,
            Ok(false)=>crate::kprintln!("[usb HID] bank={} slot={} iface={} unsupported descriptor",c.bank,d.slot_id,iface),
            Err(error)=>{
                stack.topology.last_hid_iface=iface;
                stack.topology.last_hid_error=Some(error);
                stack.topology.failures=stack.topology.failures.saturating_add(1);
                crate::kprintln!("[usb HID] bank={} slot={} iface={} setup failed: {}",c.bank,d.slot_id,iface,error.message());
            }
        }
        stack.hids[index]=Some(h);
        // Only failed EP0 or a poisoned command ring blocks the entire device.
        // A completed, unsuccessful Configure Endpoint may be endpoint-local.
        if c.command_failed || c.ep0_failed&(1u32<<(d.id-1))!=0{break;}
    }
    // No new endpoint on this device is primed until all sibling setup
    // completes; this keeps extra interrupt completions out of control waits.
    for index in 0..ready.len(){
        if !ready[index] || unsafe{mmio_read32(c.op as *mut u8,4)}&(USBSTS_HCH|(1<<2)|(1<<12))!=0{continue;}
        let Some(mut h)=stack.hids[index] else{continue;};
        match unsafe{prime_interrupt_in_transfer(c,&h)}{
            Ok(())=>{
                h.polling_live=true;
                if h.boot_keyboard{mark_source_online(InputRawSource::UsbHid);stack.keyboard_online=true;}
                else{crate::kernel::input::mark_pointer_online(pointer_source(c.bank,index),true);}
                crate::kprintln!("[usb HID] bank={} slot={} iface={} live",c.bank,d.slot_id,h.interface_number);
            }
            Err(error)=>{
                stack.topology.last_hid_iface=h.interface_number;
                stack.topology.last_hid_error=Some(error);
                stack.topology.failures=stack.topology.failures.saturating_add(1);
            }
        }
        stack.hids[index]=Some(h);
    }
    unsafe{retire_deferred(c,&mut stack.hids);}
}

fn release_hid(bank:usize,h:&mut HidDeviceRecord){
    if h.polling_live{
        h.polling_live=false;
        if h.boot_keyboard{
            for event in diff_hid_boot_reports(h.previous_report,HidBootKeyboardReport::default()).into_iter().flatten(){
                publish_keyboard_event(event);
            }
        }else{crate::kernel::input::mark_pointer_online(pointer_source(bank,h.dma_index),false);}
    }
    h.previous_report=HidBootKeyboardReport::default();h.keyboard_locks=0;
}
fn detach_device(stack:&mut UsbDriverStackState,c:&mut XhciController,slot:u8){
    // Invalidate endpoint owners first. Device IDs and DMA allocations are
    // monotonic and never recycled this boot, even if Disable Slot succeeds.
    for h in stack.hids.iter_mut().flatten().filter(|h|h.slot_id==slot){release_hid(c.bank,h);}
    let mut detached=0u64;
    for d in stack.devices.iter_mut().flatten().filter(|d|d.slot_id==slot&&d.active){
        d.active=false;detached+=1;
    }
    stack.topology.detaches=stack.topology.detaches.saturating_add(detached);
    let event=unsafe{submit_command_and_wait_raw(c,0,0,(10<<10)|(u64::from(slot)<<24),"USB Disable Slot")};
    if event.is_ok_and(|e|e.slot_id==slot){
        // The old slot can now be allocated by the controller again; remove
        // its routing records so no next-generation completion aliases it.
        for h in &mut stack.hids{
            if h.is_some_and(|h|h.slot_id==slot){*h=None;}
        }
        unsafe{XHCI_DCBAA[c.bank].0[slot as usize]=0;}
    }else{
        // A failed Disable Slot cannot prove which generation owns this
        // slot. Keep existing inputs/BOT alive, but refuse new admissions.
        stack.topology.admission_blocked=true;
        stack.topology.failures=stack.topology.failures.saturating_add(1);
    }
    unsafe{retire_deferred(c,&mut stack.hids);}
}
fn detach_root(stack:&mut UsbDriverStackState,c:&mut XhciController,port:u8){
    let devices=stack.devices;
    // Children first: their transaction translator must remain alive until
    // their own slot is disabled.
    for child in [true,false]{
        for d in devices.iter().flatten(){
            if d.active && d.port==port && (d.parent_slot!=0)==child{
                detach_device(stack,c,d.slot_id);
            }
        }
    }
    for h in &mut stack.topology.hubs{
        if h.is_some_and(|h|h.root==port){*h=None;}
    }
}
fn root_connection_lost(status:u32)->bool{
    // On a USB2 reconnect, CCS may already be set but PED remains clear
    // until the port is reset. A late CSC on a still-enabled live link is
    // not itself proof that an admitted slot needs to be disabled.
    status&(PORTSC_CCS|PORTSC_PED)!=(PORTSC_CCS|PORTSC_PED)
}
fn poll_roots(stack:&mut UsbDriverStackState,c:&mut XhciController){
    let mut attached=false;
    for port in 0..c.max_ports{
        let bit=root_bit(port);
        let status=unsafe{root_status(c,port)};
        let connected=status&PORTSC_CCS!=0;
        let previous=stack.topology.connected&bit!=0;
        let changed=status&CSC!=0;
        unsafe{clear_root_change(c,port,status);}
        if stack.topology.protected&bit!=0{continue;}
        let has_slot=stack.devices.iter().flatten().any(|d|d.active&&d.port==port);
        if previous && has_slot{
            if stack.topology.disconnect_pending&bit!=0{
                // One full polling interval has elapsed. A link that did
                // physically disappear must be re-addressed even if it has
                // already reconnected.
                stack.topology.disconnect_pending&=!bit;
                stack.topology.last_detach_port=port+1;
                stack.topology.last_detach_status=status;
                crate::kprintln!("[usb hotplug] bank={} port={} detach PORTSC={:#x}",c.bank,port+1,status);
                detach_root(stack,c,port);
                stack.topology.pending&=!bit;
                if connected{stack.topology.pending|=bit;}
                else{stack.topology.connected&=!bit;}
                continue;
            }
            if root_connection_lost(status){
                stack.topology.disconnect_pending|=bit;
                continue;
            }
        }
        if connected{stack.topology.connected|=bit;}else{stack.topology.connected&=!bit;}
        if !connected{stack.topology.pending&=!bit;continue;}
        if !previous || (changed&&!has_slot){stack.topology.pending|=bit;continue;}
        if stack.topology.pending&bit!=0 && !attached{
            attached=true;
            stack.topology.pending&=!bit;
            attach_root(stack,c,port);
            unsafe{clear_root_change(c,port,root_status(c,port));}
        }
    }
}

// USB 2.0 / SuperSpeed hub class requests. One hub tier (15 downstream ports)
// is admitted with explicit xHCI route and HS transaction-translator fields.
// Deeper hubs are inventoried but not configured.
fn hub_descriptor(bytes:&[u8],super_speed:bool)->Option<(u8,u8,u8)>{
    if bytes.len()<7 || bytes[1]!=(if super_speed{0x2a}else{0x29}) ||
        bytes[0]<(if super_speed{12}else{7}) || !(1..=15).contains(&bytes[2]){return None;}
    let chars=u16::from_le_bytes([bytes[3],bytes[4]]);
    Some((bytes[2],bytes[5],((chars>>5)&3) as u8))
}
unsafe fn hub_feature(c:&mut XhciController,h:Hub,port:u8,feature:u16,set:bool)->Result<(),UsbKbdError>{
    ep0_control_no_data(c,h.device,h.slot,0x23,if set{3}else{1},feature,u16::from(port),"USB hub port feature")
}
unsafe fn hub_status(c:&mut XhciController,h:Hub,port:u8)->Result<(u16,u16),UsbKbdError>{
    let mut data=[0;4];
    ep0_control_read(c,h.device,h.slot,0xa3,0,0,u16::from(port),&mut data)?;
    Ok((u16::from_le_bytes([data[0],data[1]]),u16::from_le_bytes([data[2],data[3]])))
}
fn hub_child_speed(h:Hub,status:u16)->Option<UsbSpeed>{
    if status&3!=3 || status&(1<<4)!=0{return None;}
    if h.speed==UsbSpeed::Super{
        if status&(15<<5)!=0{return None;} // link must be U0
        Some(UsbSpeed::Super)
    }else if status&(1<<9)!=0{Some(UsbSpeed::Low)}
    else if status&(1<<10)!=0{Some(UsbSpeed::High)}
    else{Some(UsbSpeed::Full)}
}
unsafe fn configure_hub(c:&mut XhciController,d:UsbDeviceRecord)->Result<Hub,UsbKbdError>{
    let invalid=UsbKbdError::InvalidMmio("unsupported USB hub");
    let iface=d.hub_interface.ok_or(invalid)?;
    if d.parent_slot!=0 || !matches!(d.speed_class,UsbSpeed::Full|UsbSpeed::High|UsbSpeed::Super){return Err(invalid);}
    let ss=d.speed_class==UsbSpeed::Super;
    let multi=d.speed_class==UsbSpeed::High && iface.protocol==2;
    ep0_control_no_data(c,d.id,d.slot_id,0,9,u16::from(d.configuration_value),0,"USB hub Set Configuration")?;
    let mut data=[0;12];
    ep0_control_read(c,d.id,d.slot_id,0xa0,6,if ss{0x2a00}else{0x2900},0,&mut data)?;
    let (ports,power,tt)=hub_descriptor(&data,ss).ok_or(invalid)?;
    // xHCI Configure Endpoint with A0 updates hub state in the slot context.
    // See xHCI 1.2 section 4.5.3 and 6.2.2.2. Keep the EP0 context intact.
    let index=usize::from(d.id-1);
    let input=&mut XHCI_INPUT_CONTEXTS[c.bank][index];
    input.0.fill(0);
    let stride=usize::from(c.context_size)/8;
    for i in 0..stride{input.0[stride+i]=core::ptr::read_volatile(core::ptr::addr_of!(XHCI_DEVICE_CONTEXTS[c.bank][index].0[i]));}
    let slot0=input.0[stride] as u32;
    let slot1=(input.0[stride]>>32) as u32;
    let slot2=input.0[stride+1] as u32;
    write_context_u32(c,input,0,1,1);
    write_context_u32(c,input,1,0,(slot0&!(1<<25))|(1<<26)|(u32::from(multi)<<25));
    write_context_u32(c,input,1,1,(slot1&0x00ff_ffff)|(u32::from(ports)<<24));
    write_context_u32(c,input,1,2,(slot2&!(3<<16))|(if d.speed_class==UsbSpeed::High{u32::from(tt)<<16}else{0}));
    write_context_u32(c,input,1,3,0);
    let phys=dma_address(input.0.as_ptr() as u64)?;
    let e=submit_command_and_wait_raw(c,phys,0,(12<<10)|(u64::from(d.slot_id)<<24),"USB hub Configure Slot")?;
    if e.slot_id!=d.slot_id{return Err(invalid);}
    if ss{ep0_control_no_data(c,d.id,d.slot_id,0x20,12,0,0,"USB Set Hub Depth")?;}
    let h=Hub{device:d.id,slot:d.slot_id,root:d.port,ports,speed:d.speed_class,multi_tt:multi,
        connected:0,pending:0,active:true};
    for port in 1..=ports{hub_feature(c,h,port,8,true)?;}
    wait_usb_frames(*c,(u32::from(power)*16).max(DEBOUNCE_FRAMES))?;
    Ok(h)
}
fn attach_hub(stack:&mut UsbDriverStackState,c:&mut XhciController,d:UsbDeviceRecord){
    if d.parent_slot!=0 || d.is_mass_storage_bot_candidate || stack.topology.protected&root_bit(d.port)!=0 || stack.topology.admission_blocked || c.command_failed{return;}
    let Some(i)=stack.topology.hubs.iter().position(Option::is_none) else{return;};
    if stack.topology.hubs.iter().flatten().any(|h|h.slot==d.slot_id){return;}
    match unsafe{configure_hub(c,d)}{
        Ok(mut hub)=>{
            crate::kprintln!("[usb hub] bank={} slot={} ports={}",c.bank,d.slot_id,hub.ports);
            for port in 1..=hub.ports{
                // Already waited for port power and debounce above.
                match unsafe{hub_status(c,hub,port)}{
                    Ok((status,change))=>{
                        if change&1!=0{let _=unsafe{hub_feature(c,hub,port,16,false)};}
                        if status&1!=0{hub.connected|=hub_bit(port);attach_child(stack,c,hub,port);}
                    }
                    Err(_)=>{hub.active=false;break;}
                }
            }
            stack.topology.hubs[i]=Some(hub);
        }
        Err(_)=>{stack.topology.failures=stack.topology.failures.saturating_add(1);}
    }
}
unsafe fn reset_hub_port(c:&mut XhciController,h:Hub,port:u8)->Result<UsbSpeed,UsbKbdError>{
    let (_,change)=hub_status(c,h,port)?;
    if change&(1<<4)!=0{hub_feature(c,h,port,20,false)?;}
    hub_feature(c,h,port,4,true)?;
    for _ in 0..20{
        wait_usb_frames(*c,80)?;
        let (status,change)=hub_status(c,h,port)?;
        if status&1==0{return Err(UsbKbdError::InvalidMmio("USB hub port disconnected"));}
        if change&(1<<4)!=0{
            hub_feature(c,h,port,20,false)?;
            wait_usb_frames(*c,80)?;
            return hub_child_speed(h,status).ok_or(UsbKbdError::InvalidMmio("USB hub port not enabled"));
        }
    }
    Err(UsbKbdError::Timeout("USB hub downstream reset"))
}
fn child_path(h:Hub,port:u8,speed:UsbSpeed)->DevicePath{
    let tt=h.speed==UsbSpeed::High&&matches!(speed,UsbSpeed::Low|UsbSpeed::Full);
    DevicePath{root:h.root,parent_slot:h.slot,downstream:port,
        tt_slot:if tt{h.slot}else{0},tt_port:if tt{port}else{0},multi_tt:tt&&h.multi_tt}
}
fn attach_child(stack:&mut UsbDriverStackState,c:&mut XhciController,h:Hub,port:u8){
    if stack.topology.admission_blocked || c.command_failed || c.attempted as usize>=MAX_USB_DEVICES{return;}
    let Ok(speed)= (unsafe{reset_hub_port(c,h,port)}) else{
        stack.topology.failures=stack.topology.failures.saturating_add(1);return;
    };
    let proto=c.protocols[h.root as usize];
    let Some(id)=(1u8..16).find(|&id|proto.speed(id)==speed) else{return;};
    let path=child_path(h,port,speed);
    c.attempted+=1;
    let device_id=c.attempted;
    match unsafe{enumerate_usb_path(c,device_id,path,id,speed)}{
        Ok(d)=>{if stack.add_device(d){
            stack.topology.attaches=stack.topology.attaches.saturating_add(1);
            if d.hub_interface.is_none(){admit_hids(stack,c,d);}
        }}
        Err(_)=>{stack.topology.failures=stack.topology.failures.saturating_add(1);}
    }
}
fn poll_hub_port(stack:&mut UsbDriverStackState,c:&mut XhciController){
    // One downstream status request per 100 ms pass, bounded round robin.
    for _ in 0..HUBS*15{
        let cursor=stack.topology.hub_cursor%(HUBS*15);
        stack.topology.hub_cursor=(cursor+1)%(HUBS*15);
        let i=cursor/15;let port=(cursor%15+1) as u8;
        let Some(mut h)=stack.topology.hubs[i] else{continue;};
        if !h.active || port>h.ports{continue;}
        let Ok((status,change))=(unsafe{hub_status(c,h,port)}) else{
            h.active=false;stack.topology.hubs[i]=Some(h);
            let devices=stack.devices;
            for d in devices.iter().flatten().filter(|d|d.active&&d.parent_slot==h.slot){
                for hid in stack.hids.iter_mut().flatten().filter(|hid|hid.device_id==d.id){release_hid(c.bank,hid);}
            }
            stack.topology.failures=stack.topology.failures.saturating_add(1);return;
        };
        let bit=hub_bit(port);let connected=status&1!=0;
        let previous=h.connected&bit!=0;
        let (remove,add)=connection_edge(previous,connected,change&1!=0);
        if change&1!=0 && unsafe{hub_feature(c,h,port,16,false)}.is_err(){h.active=false;}
        if connected{h.connected|=bit;}else{h.connected&=!bit;}
        if remove{
            let devices=stack.devices;
            for d in devices.iter().flatten(){
                if d.active && d.parent_slot==h.slot && d.hub_port==port{detach_device(stack,c,d.slot_id);}
            }
            h.pending&=!bit;
        }
        if add{h.pending|=bit;}
        else if connected && h.pending&bit!=0 && h.active{h.pending&=!bit;attach_child(stack,c,h,port);}
        if !connected{h.pending&=!bit;}
        stack.topology.hubs[i]=Some(h);
        return;
    }
}
pub(super) fn poll_stack(stack:&mut UsbDriverStackState){
    let Some(mut c)=stack.xhci else{return;};
    if unsafe{mmio_read32(c.op as *mut u8,4)}&(USBSTS_HCH|(1<<2)|(1<<12))!=0{
        for h in stack.hids.iter_mut().flatten(){release_hid(c.bank,h);}
        c.command_failed=true;
        if c.last_command_error.is_none(){c.last_command_error=Some(UsbKbdError::InvalidMmio("xHCI halted or host controller error"));}
        stack.xhci=Some(c);
        return;
    }
    // Before runtime admission the original boot path can call this poll.
    // Release held input promptly if the root port physically disappeared.
    for h in stack.hids.iter_mut().flatten(){
        if !stack.topology.started && h.polling_live && unsafe{root_status(&c,h.port)}&PORTSC_CCS==0{release_hid(c.bank,h);}
    }
    unsafe{retire_deferred(&mut c,&mut stack.hids);}
    for _ in 0..64{
        if !matches!(unsafe{service_async_event(&mut c,&mut stack.hids,None)},Ok(true)){break;}
    }
    if stack.topology.started {
        let now=unsafe{mmio_read32(c.runtime as *mut u8,0)}&0x3fff;
        stack.topology.elapsed=stack.topology.elapsed.saturating_add(now.wrapping_sub(stack.topology.frame)&0x3fff);
        stack.topology.frame=now;
        if stack.topology.elapsed>=DEBOUNCE_FRAMES{
            stack.topology.elapsed=0;
            poll_roots(stack,&mut c);
            if !c.command_failed{poll_hub_port(stack,&mut c);}
            unsafe{retire_deferred(&mut c,&mut stack.hids);}
        }
    }
    stack.xhci=Some(c);
}
fn peer_recovery_allowed(bank:usize,is_primary:bool,storage:bool,live_hid:bool,attempts:u8,failed:bool)->bool{
    bank!=0 && !is_primary && !storage && !live_hid && attempts==0 && failed
}
fn recover_peer(stack:&mut UsbDriverStackState){
    let Some(old)=stack.xhci else{return;};
    // Runtime PCI ownership stays on the BSP, like other device service.
    // Do not reset hardware from an AP input poll.
    if crate::arch::x86_64::diagnostic_current_cpu()!=Some(0){return;}
    if !peer_recovery_allowed(old.bank,Some(old.function)==selected_xhci_function(),
        stack.topology.protected!=0 || stack.storage_devices.iter().any(Option::is_some),
        stack.hids.iter().flatten().any(|h|h.polling_live),
        stack.topology.recovery_attempts,old.command_failed||stack.topology.admission_blocked){return;}
    stack.topology.recovery_attempts=1;
    stack.topology.recovery_stage=old.last_command_stage;
    stack.topology.recovery_error=old.last_command_error;
    crate::kprintln!("[xhci recovery] bank={} failed stage={} restarting isolated peer",old.bank,old.last_command_stage);
    // A failed stop leaves the old DMA reservation quarantined. Do not
    // reinitialize any buffers until both halt AND bus-master disable are proven.
    if !unsafe{halt_and_disable_dma(old.op as *mut u8,old.function)}{
        stack.topology.recovery_error=Some(UsbKbdError::InvalidMmio("peer halt/DMA disable failed"));
        stack.topology.admission_blocked=true;
        stack.topology.failures=stack.topology.failures.saturating_add(1);
        stack.xhci=None; // quarantine the bank; no further polling or reset
        return;
    }
    for h in stack.hids.iter_mut().flatten(){release_hid(old.bank,h);}
    let prior=stack.topology;
    stack.xhci=None;
    stack.devices.fill(None);
    stack.hids.fill(None);
    stack.storage_devices.fill(None);
    stack.keyboard_online=false;
    stack.topology=Topology::new();
    stack.topology.recovery_attempts=prior.recovery_attempts;
    stack.topology.recovery_stage=prior.recovery_stage;
    stack.topology.recovery_error=prior.recovery_error;
    stack.topology.last_hid_iface=prior.last_hid_iface;
    stack.topology.last_hid_error=prior.last_hid_error;
    stack.topology.last_detach_port=prior.last_detach_port;
    stack.topology.last_detach_status=prior.last_detach_status;
    stack.topology.attaches=prior.attaches;
    stack.topology.detaches=prior.detaches;
    stack.topology.failures=prior.failures;
    let result=unsafe{bring_up_xhci(old.cap as *mut u8,old.function,old.mmio_base,old.bar_len,old.bank)};
    let mut c=match result{
        Ok(c)=>c,
        Err(error)=>{
            let _=unsafe{halt_and_disable_dma(old.op as *mut u8,old.function)};
            stack.topology.recovery_error=Some(error);
            stack.topology.failures=stack.topology.failures.saturating_add(1);
            return;
        }
    };
    if let Err(error)=unsafe{submit_noop_command_and_wait(&mut c)}{
        let _=unsafe{halt_and_disable_dma(c.op as *mut u8,c.function)};
        stack.topology.recovery_error=Some(error);
        stack.topology.failures=stack.topology.failures.saturating_add(1);
        return;
    }
    c.runtime_events=true;
    for port in 0..c.max_ports{
        if unsafe{port_connected(c,port)}==Ok(true){attach_root(stack,&mut c,port);}
    }
    start_runtime(stack,&mut c,false);
    stack.xhci=Some(c);
    crate::kprintln!("[xhci recovery] bank={} restarted, command_failed={}",old.bank,c.command_failed);
}
pub(super) fn poll_peers(){
    if let Some(mut peers)=PEERS.try_lock(){
        for stack in peers.iter_mut(){
            poll_stack(stack);
            recover_peer(stack);
        }
    }
}
pub(super) fn diagnostics(stack:&UsbDriverStackState,out:&mut impl core::fmt::Write)->core::fmt::Result{
    let Some(c)=stack.xhci else{return Ok(());};
    if c.bank==0{writeln!(out,"xhci_selected: {:02x}:{:02x}.{} root_ports={}",c.function.bus,c.function.device,c.function.function,c.max_ports)?;}
    writeln!(out,"xhci_controller: bank={} pci={:02x}:{:02x}.{} root_ports={} command_failed={} admission_blocked={} attempted={} hid_dma_used={} hotplug_attaches={} detaches={} failures={} protected={:#x}",
        c.bank,c.function.bus,c.function.device,c.function.function,c.max_ports,c.command_failed,stack.topology.admission_blocked,c.attempted,
        stack.topology.next_hid,stack.topology.attaches,stack.topology.detaches,stack.topology.failures,stack.topology.protected)?;
    writeln!(out,"xhci_command: bank={} stage={} error={:?} cc={} USBSTS={:#x} event_control={:#x} event_status={:#x} pointer={:#x} expected={:#x}",
        c.bank,c.last_command_stage,c.last_command_error,c.last_command_code,unsafe{mmio_read32(c.op as *mut u8,4)},
        c.last_event_control,c.last_event_status,c.last_event_pointer,c.expected_command_pointer)?;
    writeln!(out,"xhci_recovery: bank={} attempts={} prior_stage={} error={:?} last_hid_iface={} last_hid_error={:?} detach_port={} detach_portsc={:#x}",
        c.bank,stack.topology.recovery_attempts,stack.topology.recovery_stage,stack.topology.recovery_error,
        stack.topology.last_hid_iface,stack.topology.last_hid_error,stack.topology.last_detach_port,stack.topology.last_detach_status)?;
    for port in 0..c.max_ports{
        let status=unsafe{root_status(&c,port)};
        writeln!(out,"usb_port: bank={} port={} usb_major={} portsc={:#010x} connected={} enabled={}",c.bank,port+1,c.protocols[port as usize].major,status,
            status&PORTSC_CCS!=0,status&PORTSC_PED!=0)?;
    }
    for d in stack.devices.iter().flatten(){
        writeln!(out,"usb_device: bank={} slot={} port={} parent={} downstream={} id={:04x}:{:04x} class={} active={} report_ifaces={}",
            c.bank,d.slot_id,d.port+1,d.parent_slot,d.hub_port,d.vendor_id,d.product_id,d.class,d.active,
            d.report_hids.iter().flatten().filter(|h|h.descriptor_len!=0&&h.endpoint.is_some()).count())?;
        if d.is_hid_boot_keyboard_candidate{
            writeln!(out,"usb_iface: bank={} slot={} iface={} mode=boot-keyboard ep={:#04x} packet={} interval={}",
                c.bank,d.slot_id,d.hid_interface_number,d.interrupt_in_endpoint,d.interrupt_in_max_packet_size,d.interrupt_in_interval)?;
        }
        if let (Some(iface),Some(ep))=(d.mouse_interface,d.mouse_interrupt_in){
            writeln!(out,"usb_iface: bank={} slot={} iface={} mode=boot-mouse ep={:#04x} packet={} interval={}",
                c.bank,d.slot_id,iface.number,ep.address,ep.max_packet_size,ep.interval)?;
        }
        for h in d.report_hids.iter().flatten(){
            if let Some(ep)=h.endpoint{
                writeln!(out,"usb_iface: bank={} slot={} iface={} mode=report ep={:#04x} packet={} interval={} descriptor_bytes={}",
                    c.bank,d.slot_id,h.interface.number,ep.address,ep.max_packet_size,ep.interval,h.descriptor_len)?;
            }
        }
    }
    for h in stack.topology.hubs.iter().flatten(){
        writeln!(out,"usb_hub: bank={} slot={} ports={} active={} connected={:#x}",c.bank,h.slot,h.ports,h.active,h.connected)?;
    }
    writeln!(out,"usb_hid_candidates: bank={} count={}",c.bank,stack.hids.iter().flatten().count())?;
    for h in stack.hids.iter().flatten(){
        writeln!(out,"usb_hid: bank={} slot={} port={} iface={} ep={:#04x} mode={} live={} descriptor_bytes={} report_id={:?} report_bytes={:?} transfers={} ignored={}",
            c.bank,h.slot_id,h.port+1,h.interface_number,h.interrupt_in_endpoint,
            if h.boot_keyboard{"boot-keyboard"}else if h.report_descriptor_len!=0{"report"}else{"boot-mouse"},
            h.polling_live,h.report_descriptor_len,h.mouse_layout.map(|l|l.report_id),h.mouse_layout.map(|l|l.report_bytes),
            h.reports_seen,h.reports_ignored)?;
    }
    Ok(())
}
pub(super) fn peer_status()->(bool,bool,bool,bool){
    let peers=PEERS.lock();
    (peers.iter().any(|s|s.xhci.is_some()),
     peers.iter().any(|s|s.devices.iter().flatten().any(|d|d.active)),
     peers.iter().any(|s|s.hids.iter().flatten().any(|h|h.polling_live)),
     peers.iter().any(|s|s.has_live_boot_keyboard_polling()))
}
pub(super) fn peer_diagnostics(out:&mut impl core::fmt::Write)->core::fmt::Result{
    let Some(peers)=PEERS.try_lock() else{return writeln!(out,"xhci_peers: busy");};
    writeln!(out,"xhci_peers_online: {}",peers.iter().filter(|s|s.xhci.is_some()).count())?;
    for (i,s) in peers.iter().enumerate(){
        if s.xhci.is_some(){diagnostics(s,out)?;}
        else if s.topology.failures!=0{writeln!(out,"xhci_peer_failed: bank={} recovery_attempts={} stage={} error={:?}",i+1,
            s.topology.recovery_attempts,s.topology.recovery_stage,s.topology.recovery_error)?;}
    }
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn reconnect_and_debounce_edges(){
        assert_eq!(connection_edge(false,true,false),(false,true));
        assert_eq!(connection_edge(true,false,true),(true,false));
        assert_eq!(connection_edge(true,true,true),(true,true));
        assert_eq!(connection_edge(true,true,false),(false,false));
    }
    #[test]fn peer_recovery_never_resets_storage_or_live_input(){
        assert!(peer_recovery_allowed(1,false,false,false,0,true));
        assert!(!peer_recovery_allowed(0,false,false,false,0,true));
        assert!(!peer_recovery_allowed(1,true,false,false,0,true));
        assert!(!peer_recovery_allowed(1,false,true,false,0,true));
        assert!(!peer_recovery_allowed(1,false,false,true,0,true));
        assert!(!peer_recovery_allowed(1,false,false,false,1,true));
        assert!(!peer_recovery_allowed(1,false,false,false,0,false));
    }
    #[test]fn root_hotplug_ignores_late_csc_on_enabled_link(){
        assert!(!root_connection_lost(PORTSC_CCS|PORTSC_PED|CSC));
        assert!(root_connection_lost(CSC));
        assert!(root_connection_lost(PORTSC_CCS|CSC));
        assert!(!root_connection_lost(PORTSC_CCS|PORTSC_PED));
    }
    #[test]fn hub_route_and_tt(){
        let h=Hub{device:1,slot:3,root:2,ports:4,speed:UsbSpeed::High,multi_tt:true,connected:0,pending:0,active:true};
        let p=child_path(h,2,UsbSpeed::Low);
        assert_eq!((p.route(),p.root,p.tt_slot,p.tt_port,p.multi_tt),(2,2,3,2,true));
        let p=child_path(h,3,UsbSpeed::High);assert_eq!((p.tt_slot,p.tt_port,p.multi_tt),(0,0,false));
        assert_eq!(hub_child_speed(h,3|(1<<9)),Some(UsbSpeed::Low));
        assert_eq!(hub_child_speed(h,3|(1<<10)),Some(UsbSpeed::High));
        assert_eq!(hub_child_speed(h,1),None);
        assert_eq!(hub_descriptor(&[9,0x29,4,0x60,0,20,0,0,0],false),Some((4,20,3)));
        assert_eq!(hub_descriptor(&[9,0x29,16,0,0,0,0],false),None);
    }
    #[test]fn pointer_sources_are_controller_qualified(){
        for a in 0..MAX_XHCI_CONTROLLERS{for b in 0..MAX_HID_DEVICES{
            assert_eq!(pointer_source(a,b),1+a*MAX_HID_DEVICES+b);
        }}
    }
}
