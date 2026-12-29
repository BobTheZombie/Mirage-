//! Native HDA analog PCM output, four coherent 4 KiB periods. Controller
//! interrupts are masked; MTSS's BSP services link-position completion.
//! DMA pages are allocator owned, never user pages; on unconfirmed stop,
//! quarantine the pages and prohibit another open.
use super::{codec::{self,Route,Verbs},idle_page,checked_page,write_command,
    BootInfo,PciProbeFunction,pci_probe_read_u32,interrupts,io,paging};
use crate::kernel::{memory,sync::SpinLock,time::KERNEL_TIME,fs::VfsError};
use core::{fmt::Write,sync::atomic::{fence,Ordering}};

const PERIOD:usize=4096;
const PERIODS:usize=4;
const CBL:usize=PERIOD*PERIODS;
const RING_NS:u64=(CBL as u64)*1_000_000_000/192_000;
const POLL_LIMIT:u64=RING_NS/2-2_000_000;
const IO_TIMEOUT:u64=50_000_000;
type Result<T>=core::result::Result<T,&'static str>;
#[derive(Clone,Copy)]
struct Controller{pci:PciProbeFunction,base:u64,phys:u64,id:u32,gcap:u16}
impl Controller{
    fn r8(self,o:u64)->u8{unsafe{core::ptr::read_volatile((self.base+o) as *const u8)}}
    fn r16(self,o:u64)->u16{unsafe{core::ptr::read_volatile((self.base+o) as *const u16)}}
    fn r32(self,o:u64)->u32{unsafe{core::ptr::read_volatile((self.base+o) as *const u32)}}
    fn w8(self,o:u64,v:u8){unsafe{core::ptr::write_volatile((self.base+o) as *mut u8,v)}}
    fn w16(self,o:u64,v:u16){unsafe{core::ptr::write_volatile((self.base+o) as *mut u16,v)}}
    fn w32(self,o:u64,v:u32){unsafe{core::ptr::write_volatile((self.base+o) as *mut u32,v)}}
    fn sd(self)->u64{0x80+0x20*u64::from((self.gcap>>8)&15)}
    fn bus_master(self,on:bool)->Result<()>{
        interrupts::without_interrupts(||{
            let saved=unsafe{io::inl(0xcf8)};
            let old=pci_probe_read_u32(self.pci,4) as u16;
            let new=(old|0x400)&!4 | if on{4}else{0}; // INTx disable; preserve memory decoding
            let result=if old==u16::MAX||old&2==0{Err("hda-pci-command-unavailable")}else{
                write_command(self.pci,new);
                if pci_probe_read_u32(self.pci,4) as u16 & 0x406 != new&0x406{Err("hda-pci-command-readback")}else{Ok(())}
            };
            unsafe{io::outl(0xcf8,saved);}
            result
        })
    }
    fn wake(&mut self)->Result<()>{
        let pm=interrupts::without_interrupts(||{
            let saved=unsafe{io::inl(0xcf8)};
            let result=(||{
                if pci_probe_read_u32(self.pci,0)!=self.id{return Err("hda-pci-device-changed");}
                let low=pci_probe_read_u32(self.pci,0x10);
                let high=if low&6==4{pci_probe_read_u32(self.pci,0x14)}else{0};
                if (u64::from(high)<<32|u64::from(low&!15))!=self.phys||low&1!=0{return Err("hda-pci-bar-changed");}
                let command=pci_probe_read_u32(self.pci,4) as u16;
                let cap=pm_cap(self.pci)?;
                let state=cap.map_or(0,|off|read_config16(self.pci,off+4)&3);
                if command&4!=0 && (command&2==0||state!=0||!idle_page(self.base)){
                    return Err("firmware-hda-engines-active");
                }
                // Claim only this idle PCI function. Enable memory decoding
                // but keep BME disabled while configuring the codec.
                let new=(command|0x402)&!4;
                write_command(self.pci,new);
                if pci_probe_read_u32(self.pci,4) as u16&0x406!=new&0x406{return Err("hda-pci-claim-readback");}
                if let Some(off)=cap{
                    if state!=0{
                        let value=read_config16(self.pci,off+4)&!0x8003;
                        write_config16(self.pci,off+4,value);
                    }
                }
                Ok((cap,state))
            })();
            unsafe{io::outl(0xcf8,saved);}
            result
        })?;
        if pm.1!=0{
            delay(10_000_000)?;
            if power_state(self.pci)?!=0{return Err("hda-pci-d0-timeout");}
        }
        let cap=self.r16(0);
        if self.r8(3)!=1||cap==u16::MAX||cap>>12==0{return Err("hda-no-output-stream");}
        self.gcap=cap;
        Ok(())
    }
    fn reset(self)->Result<u16>{
        if !idle_page(self.base){return Err("firmware-hda-engines-active");}
        self.bus_master(false)?;
        self.w32(0x20,0); // INTCTL
        self.w16(0x0e,0x7fff); // clear stale codec state change bits
        self.w32(8,self.r32(8)&!0x101);
        wait(||self.r32(8)&1==0,"hda-reset-assert-timeout")?;
        delay(100_000)?;
        self.w32(8,1);
        wait(||self.r32(8)&1!=0,"hda-reset-release-timeout")?;
        delay(1_000_000)?;
        self.w32(0x20,0);self.w16(0x0c,0); // WAKEEN
        self.w8(0x4c,0);self.w8(0x5c,0); // CORB/RIRB stopped
        self.w32(0x70,0);self.w32(0x74,0); // position DMA disabled
        if self.r8(0x4c)&2!=0||self.r8(0x5c)&2!=0{return Err("hda-command-dma-not-stopped");}
        wait(||self.r16(0x0e)&0x7fff!=0,"hda-no-codec-presence")?;
        Ok(self.r16(0x0e)&0x7fff)
    }
    fn immediate(self,cmd:u32)->Result<u32>{
        wait(||self.r16(0x68)&1==0,"hda-immediate-busy")?;
        self.w16(0x68,2); // IRV write-one-to-clear
        self.w32(0x60,cmd);
        self.w16(0x68,1); // ICB
        wait(||self.r16(0x68)&3==2,"hda-codec-response-timeout")?;
        let response=self.r32(0x64);self.w16(0x68,2);
        Ok(response)
    }
    fn stop(self)->Result<()>{
        let sd=self.sd();
        self.w8(sd,self.r8(sd)&!0x1e);
        wait(||self.r8(sd)&2==0,"hda-stream-stop-timeout")?;
        self.w8(sd+3,0x1c); // W1C BCIS/FIFOE/DESE
        Ok(())
    }
    fn stream_reset(self)->Result<()>{
        let sd=self.sd();
        self.stop()?;
        self.w8(sd,1);
        wait(||self.r8(sd)&1!=0,"hda-stream-reset-assert")?;
        self.w8(sd,0);
        wait(||self.r8(sd)&1==0,"hda-stream-reset-release")
    }
}
impl Verbs for Controller{
    fn verb(&self,c:u8,n:u8,v:u16,d:u8)->Result<u32>{self.immediate((u32::from(c)<<28)|(u32::from(n)<<20)|(u32::from(v)<<8)|u32::from(d))}
    fn long(&self,c:u8,n:u8,v:u8,d:u16)->Result<u32>{self.immediate((u32::from(c)<<28)|(u32::from(n)<<20)|(u32::from(v)<<16)|u32::from(d))}
}
fn period_advance(current:usize,raw_position:u32,elapsed:u64,wall_ticks:u32)->Result<(usize,usize)>{
    if current>=PERIODS||raw_position>CBL as u32{return Err("hda-link-position-invalid");}
    if elapsed>=POLL_LIMIT||u64::from(wall_ticks)>=(POLL_LIMIT*24/1000){
        return Err("hda-service-deadline-missed");
    }
    let next=(raw_position as usize%CBL)/PERIOD;
    let advance=(next+PERIODS-current)%PERIODS;
    // A completed period too close to the next DMA fetch is not safe to edit.
    if advance>2{return Err("hda-service-period-overrun");}
    Ok((next,advance))
}
fn now()->u64{KERNEL_TIME.now().as_nanos().min(u64::MAX as u128) as u64}
fn wait(mut f:impl FnMut()->bool,err:&'static str)->Result<()>{
    let start=now();
    for _ in 0..500_000{if f(){return Ok(());}if now().saturating_sub(start)>=IO_TIMEOUT{break;}core::hint::spin_loop();}
    Err(err)
}
fn delay(ns:u64)->Result<()>{
    let start=now();wait(||now().saturating_sub(start)>=ns,"hda-clock-delay-unavailable")
}

/// A validated, disabled IOMMU (or complete ACPI root with no remapping
/// descriptions) is a prerequisite to handing physical addresses to hardware.
/// Never change translation configuration or invent device addresses.
fn remap_units(bytes:&[u8],amd:bool,mut inspect:impl FnMut(u64,bool)->Result<()>)->Result<()>{
    if bytes.len()<48{return Err("dma-remap-table-truncated");}
    let mut pos=48;let mut count=0;
    while pos<bytes.len(){
        let hdr=bytes.get(pos..pos+4).ok_or("dma-remap-record-truncated")?;
        let kind=if amd{u16::from(hdr[0])}else{u16::from_le_bytes([hdr[0],hdr[1]])};
        let len=u16::from_le_bytes([hdr[2],hdr[3]]) as usize;
        if len<4||pos.checked_add(len).is_none_or(|e|e>bytes.len()){return Err("dma-remap-record-invalid");}
        let unit=if amd{matches!(kind,0x10|0x11|0x40)}else{kind==0};
        if unit{
            if len<(if amd {if kind==0x10{24}else{40}}else{16}){return Err("dma-remap-unit-truncated");}
            let base=u64::from_le_bytes(bytes[pos+8..pos+16].try_into().unwrap());
            inspect(base,amd)?;count+=1;
            if count>64{return Err("dma-too-many-remapping-units");}
        }else if amd && (!matches!(kind,0x20|0x21|0x22)||len<32){return Err("dma-unknown-or-truncated-ivrs-record");}
        else if !amd && kind>5{return Err("dma-unknown-dmar-record");}
        pos+=len;
    }
    if count==0{return Err("dma-remap-table-no-units");}
    Ok(())
}
static DMA_ADMISSION:SpinLock<&'static str>=SpinLock::new("not-probed");
pub(super) fn admit_dma(boot:&BootInfo){
    let status=(||{
        let tables=super::super::acpi::dma_remapping_tables().ok_or("dma-acpi-catalog-incomplete")?;
        for (i,t) in tables.iter().enumerate(){
            if let Some(t)=t{
                remap_units(t,i==0,|base,amd|{
                    if amd&&base&0x3fff!=0{return Err("dma-ivhd-base-invalid");}
                    let v=checked_page(boot,base,false).map_err(|_|"dma-remap-mmio-unverified")?;
                    if amd{
                        let ctl=unsafe{core::ptr::read_volatile((v+0x18) as *const u64)};
                        if ctl==u64::MAX||ctl&1!=0{return Err("dma-amd-iommu-active-or-unavailable");}
                    }else{
                        let status=unsafe{core::ptr::read_volatile((v+0x1c) as *const u32)};
                        // TES (translation enabled status); fail closed.
                        if status==u32::MAX||status&(1<<31)!=0{return Err("dma-intel-iommu-active-or-unavailable");}
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    })();
    *DMA_ADMISSION.lock()=status.err().unwrap_or("identity-verified");
}
// Bounded PCI PM capability walk, no status W1C writes.
fn read_config16(f:PciProbeFunction,o:u8)->u16{(pci_probe_read_u32(f,o&!3)>>(8*(o&2))) as u16}
fn write_config16(f:PciProbeFunction,o:u8,v:u16){
    unsafe{
        io::outl(0xcf8,super::super::pci_config_address(f,o&!3));
        core::arch::asm!("out dx, ax",in("dx")(0xcfcu16+u16::from(o&2)),in("ax")v,options(nostack,preserves_flags));
    }
}
fn pm_cap(f:PciProbeFunction)->Result<Option<u8>>{
    if pci_probe_read_u32(f,4)&(1<<20)==0{return Ok(None);}
    let mut ptr=(pci_probe_read_u32(f,0x34)&0xfc) as u8;
    for _ in 0..48{
        if ptr==0{return Ok(None);}
        if !(0x40..=0xf8).contains(&ptr){return Err("hda-pci-capability-invalid");}
        let v=pci_probe_read_u32(f,ptr);
        if v&255==1{return Ok(Some(ptr));}
        ptr=((v>>8)&0xfc) as u8;
    }
    Err("hda-pci-capability-loop")
}
pub(super) fn power_state(f:PciProbeFunction)->Result<u16>{
    interrupts::without_interrupts(||{
        let saved=unsafe{io::inl(0xcf8)};
        let r=pm_cap(f).map(|c|c.map_or(0,|o|read_config16(f,o+4)&3));
        unsafe{io::outl(0xcf8,saved);}
        r
    })
}
static CONTROLLERS:SpinLock<[Option<Controller>;8]>=SpinLock::new([None;8]);
pub(super) fn register(pci:PciProbeFunction,base:u64,phys:u64,vendor:u16,device:u16,gcap:u16){
    if gcap!=0&&(gcap>>12)&15==0{return;}
    if let Some(slot)=CONTROLLERS.lock().iter_mut().find(|v|v.is_none()){*slot=Some(Controller{pci,base,phys,id:u32::from(vendor)|(u32::from(device)<<16),gcap});}
}

#[derive(Clone,Copy)]
struct Frame{phys:u64,virt:u64}
impl Frame{
    const EMPTY:Self=Self{phys:0,virt:0};
    fn allocate(wide:bool)->Result<Self>{
        let phys=memory::allocate_physical_frame().ok_or("hda-dma-no-frames")?;
        let v=paging::verified_writable_hhdm_frame(phys);
        if phys==0||(!wide&&phys>=1u64<<32)||v.is_none(){memory::deallocate_physical_frame(phys);return Err("hda-dma-frame-unreachable");}
        let virt=v.unwrap();
        unsafe{core::ptr::write_bytes(virt as *mut u8,0,PERIOD);}
        Ok(Self{phys,virt})
    }
    fn flush(self,line:usize){
        for o in (0..PERIOD).step_by(line){
            unsafe{core::arch::asm!("clflush [{}]",in(reg)(self.virt+o as u64),options(nostack,preserves_flags));}
        }
        fence(Ordering::SeqCst);
    }
    fn free(self){if self.phys!=0{unsafe{core::ptr::write_bytes(self.virt as *mut u8,0,PERIOD);}memory::deallocate_physical_frame(self.phys);}}
}
struct Dma{bdl:Frame,pages:[Frame;PERIODS],line:usize}
impl Dma{
    fn allocate(wide:bool)->Result<Self>{
        let c=unsafe{core::arch::x86_64::__cpuid(1)};
        let line=((c.ebx>>8)&255) as usize*8;
        if c.edx&(1<<19)==0||!line.is_power_of_two()||!(16..=256).contains(&line){return Err("hda-cache-flush-unavailable");}
        let mut d=Self{bdl:Frame::allocate(wide)?,pages:[Frame::EMPTY;PERIODS],line};
        for i in 0..PERIODS{
            match Frame::allocate(wide){Ok(f)=>d.pages[i]=f,Err(e)=>{d.free();return Err(e);}}
            let ptr=(d.bdl.virt+i as u64*16) as *mut u32;
            let phys=d.pages[i].phys;
            unsafe{
                core::ptr::write_volatile(ptr,phys as u32);
                core::ptr::write_volatile(ptr.add(1),(phys>>32) as u32);
                core::ptr::write_volatile(ptr.add(2),PERIOD as u32);
                core::ptr::write_volatile(ptr.add(3),1); // IOC status, interrupts masked
            }
        }
        d.bdl.flush(line);Ok(d)
    }
    fn fill(&self,i:usize,mut fill:impl FnMut(&mut[u8])->usize)->usize{
        let f=self.pages[i];
        let out=unsafe{core::slice::from_raw_parts_mut(f.virt as *mut u8,PERIOD)};
        out.fill(0);
        let n=fill(out).min(PERIOD);
        f.flush(self.line);n
    }
    fn free(self){for p in self.pages{p.free();}self.bdl.free();}
}
struct State{
    controller:Option<Controller>,route:Option<Route>,dma:Option<Dma>,running:bool,
    valid:[usize;PERIODS],current:usize,last_poll:u64,last_progress:u64,last_pos:u32,last_wall:u32,
    last_pci:Option<(u8,u8,u8)>,last_codec:Option<(u8,u32,u8,u8,u8)>,
    status:&'static str,last_error:&'static str,fault:bool,quarantined:bool,completed:u64,periods:u64,starts:u64,underruns:u64,
}
impl State{
    const fn new()->Self{Self{controller:None,route:None,dma:None,running:false,valid:[0;PERIODS],current:0,last_poll:0,last_progress:0,last_pos:0,last_wall:0,last_pci:None,last_codec:None,status:"not-opened",last_error:"none",fault:false,quarantined:false,completed:0,periods:0,starts:0,underruns:0}}
    fn pending(&self)->usize{self.valid.iter().sum()}
    fn error(&mut self,e:&'static str){
        self.status=e;self.last_error=e;self.fault=true;
        if let Some(c)=self.controller{
            let stopped=c.stop().is_ok();
            let disabled=c.bus_master(false).is_ok();
            self.quarantined=!(stopped&&disabled);
            if stopped{self.running=false;}
        }
    }
    fn start(&mut self,c:Controller,at:u64,fill:&mut impl FnMut(&mut[u8])->usize)->Result<()>{
        c.stream_reset()?;
        if c.r16(c.sd()+0x10) as usize>=PERIOD{return Err("hda-fifo-exceeds-period");}
        let d=self.dma.as_ref().ok_or("hda-no-dma")?;
        for i in 0..PERIODS{self.valid[i]=d.fill(i,&mut *fill);}
        if self.pending()==0{return Ok(());}
        let sd=c.sd();
        c.w32(sd+8,CBL as u32);c.w16(sd+0x0c,(PERIODS-1) as u16);
        c.w16(sd+0x12,codec::FORMAT);
        c.w32(sd+0x18,d.bdl.phys as u32);c.w32(sd+0x1c,(d.bdl.phys>>32) as u32);
        c.w8(sd+2,0x10);c.w8(sd+3,0x1c);
        if c.r32(sd+8)!=CBL as u32||c.r16(sd+0x12)!=codec::FORMAT||c.r8(sd+2)&0xf0!=0x10{return Err("hda-stream-config-readback");}
        c.bus_master(true)?;
        fence(Ordering::SeqCst);c.w8(sd,2); // RUN only; no IRQ enables
        wait(||c.r8(sd)&2!=0,"hda-stream-run-timeout")?;
        let at=now().max(at);
        self.running=true;self.current=0;self.last_pos=0;self.last_poll=at;self.last_progress=at;self.last_wall=c.r32(0x30);
        self.starts=self.starts.saturating_add(1);self.status="dma-running";Ok(())
    }
    fn service(&mut self,at:u64,start:bool,fill:&mut impl FnMut(&mut[u8])->usize)->Result<usize>{
        if self.fault{return Err(self.status);}
        let c=self.controller.ok_or("hda-not-open")?;
        if !self.running {
            if start{self.start(c,at,fill)?;}
            return Ok(self.pending());
        }
        let sd=c.sd();let status=c.r8(sd+3);
        if status&0x18!=0||c.r8(sd)&2==0{return Err("hda-stream-hardware-error");}
        let at=now().max(at);
        let wall=c.r32(0x30);
        let raw=c.r32(sd+4);
        let (_,advance)=period_advance(self.current,raw,at.saturating_sub(self.last_poll),wall.wrapping_sub(self.last_wall))?;
        let pos=raw%(CBL as u32);
        self.last_wall=wall;
        if pos!=self.last_pos{self.last_pos=pos;self.last_progress=at;}
        else if at.saturating_sub(self.last_progress)>RING_NS{return Err("hda-link-position-stalled");}
        self.last_poll=at;
        let d=self.dma.as_ref().ok_or("hda-no-dma")?;
        for _ in 0..advance{
            let i=self.current;
            self.completed=self.completed.saturating_add(self.valid[i] as u64);
            self.periods=self.periods.saturating_add(1);
            self.valid[i]=d.fill(i,&mut *fill);
            self.current=(i+1)%PERIODS;
        }
        if advance!=0{c.w8(sd+3,4);}
        if self.pending()==0{
            c.stop()?;c.bus_master(false)?;
            self.running=false;self.status="route-ready-idle";
            self.underruns=self.underruns.saturating_add(1);
        }
        Ok(self.pending())
    }
}
static STATE:SpinLock<State>=SpinLock::new(State::new());
pub(crate) fn open()->core::result::Result<(),VfsError>{
    let mut s=STATE.lock();
    if s.controller.is_some()||s.quarantined{return Err(VfsError::Busy);}
    if *DMA_ADMISSION.lock()!="identity-verified"{s.status="dma-admission-denied";s.last_error=s.status;return Err(VfsError::Unsupported);}
    let candidates=*CONTROLLERS.lock();
    for mut c in candidates.into_iter().flatten(){
        let result=(||{
            c.wake()?;
            let mask=c.reset()?;
            for cad in 0..15{
                if mask&(1<<cad)==0{continue;}
                match codec::discover(&c,cad){
                    Ok(route)=>{
                        if let Err(e)=route.enable(&c){route.disable(&c);s.status=e;continue;}
                        match Dma::allocate(c.gcap&1!=0){
                            Ok(dma)=>return Ok((route,dma)),
                            Err(e)=>{route.disable(&c);return Err(e);}
                        }
                    },Err(e)=>s.status=e,
                }
            }
            Err(s.status)
        })();
        match result{
            Ok((route,dma))=>{
                s.last_pci=Some((c.pci.bus,c.pci.device,c.pci.function));s.last_codec=Some((route.cad,route.vendor,route.afg,route.dac,route.pin));s.controller=Some(c);s.route=Some(route);s.dma=Some(dma);s.running=false;s.valid=[0;PERIODS];s.fault=false;s.last_error="none";s.status="route-ready-idle";return Ok(());
            },Err(e)=>{s.status=e;}
        }
    }
    if candidates.iter().all(Option::is_none){s.status="no-output-controller";}
    s.last_error=s.status;
    Err(VfsError::NoDevice)
}
pub(crate) fn service(at:u64,start:bool,mut fill:impl FnMut(&mut[u8])->usize)->core::result::Result<usize,VfsError>{
    let mut s=STATE.lock();
    match s.service(at,start,&mut fill){Ok(n)=>Ok(n),Err(e)=>{s.error(e);Err(VfsError::Io)}}
}
pub(crate) fn close()->core::result::Result<(),VfsError>{
    let mut s=STATE.lock();
    let Some(c)=s.controller else{return Ok(());};
    let stopped=c.stop().is_ok();let disabled=c.bus_master(false).is_ok();
    if !stopped||!disabled||s.quarantined||c.stream_reset().is_err(){
        s.quarantined=true;s.fault=true;s.status="dma-quarantined";s.last_error=s.status;return Err(VfsError::Io);
    }
    if let Some(r)=s.route.take(){r.disable(&c);}
    // Controller is stopped and PCI BME read back disabled. Clear pointers
    // before returning DMA frames to the physical allocator.
    let sd=c.sd();c.w32(sd+0x18,0);c.w32(sd+0x1c,0);
    if let Some(d)=s.dma.take(){d.free();}
    s.controller=None;s.running=false;s.valid=[0;PERIODS];s.fault=false;s.status="closed";
    Ok(())
}
pub(super) fn diagnostics(out:&mut impl Write)->core::fmt::Result{
    let s=STATE.lock();
    writeln!(out,"hda_dma_admission: {}\nhda_playback_state: {}\nhda_last_error: {}\nhda_running: {}\nhda_quarantined: {}\nhda_pending_bytes: {}\nhda_completed_bytes: {}\nhda_completed_periods: {}\nhda_starts: {}\nhda_idle_stops: {}\nhda_completion: scheduler-poll-lpib",
        *DMA_ADMISSION.lock(),s.status,s.last_error,s.running,s.quarantined,s.pending(),s.completed,s.periods,s.starts,s.underruns)?;
    if let Some((b,d,f))=s.last_pci{writeln!(out,"hda_last_selected_pci: {b:02x}:{d:02x}.{f}\nhda_last_lpib: {}",s.last_pos)?;}
    if let Some(c)=s.controller{writeln!(out,"hda_stream: {}",c.sd()/32-4)?;}
    if let Some((cad,vendor,afg,dac,pin))=s.last_codec{writeln!(out,"hda_last_codec: {cad} vendor={vendor:#010x} afg={afg} dac={dac} pin={pin}")?;}
    Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn period_retirement_wrap_and_deadlines(){
        assert_eq!(period_advance(0,4095,1_000_000,24_000),Ok((0,0)));
        assert_eq!(period_advance(0,4096,20_000_000,480_000),Ok((1,1)));
        assert_eq!(period_advance(3,CBL as u32,20_000_000,480_000),Ok((0,1)));
        assert_eq!(period_advance(3,4096,30_000_000,720_000),Ok((1,2)));
        assert!(period_advance(0,12288,1,1).is_err());
        assert!(period_advance(0,0,POLL_LIMIT,0).is_err());
        assert!(period_advance(0,0,0,(POLL_LIMIT*24/1000) as u32).is_err());
        assert!(period_advance(0,0xffff_ffff,0,0).is_err());
    }
    #[test]fn ivrs_and_dmar_units_fail_closed(){
        let mut iv=[0u8;72];iv[48]=0x10;iv[50]=24;iv[56..64].copy_from_slice(&0xfed8_0000u64.to_le_bytes());
        let mut seen=0;
        assert_eq!(remap_units(&iv,true,|base,amd|{assert!(amd);assert_eq!(base,0xfed8_0000);seen+=1;Ok(())}),Ok(()));
        assert_eq!(seen,1);iv[50]=0;assert!(remap_units(&iv,true,|_,_|Ok(())).is_err());
        let mut dm=[0u8;64];dm[50]=16;dm[56..64].copy_from_slice(&0xfed9_0000u64.to_le_bytes());
        assert_eq!(remap_units(&dm,false,|_,_|Err("translation-active")),Err("translation-active"));
        assert!(remap_units(&dm[..60],false,|_,_|Ok(())).is_err());
    }
}
