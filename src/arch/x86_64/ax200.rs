//! Opt-in AX200 firmware self-load diagnostic. No association or RF TX.
//! PCI config probing happens pre-SMP; runtime control is serialized and
//! uses the existing PCI mechanism with local interrupts disabled.
//! Hardware interface references documented in docs/AX200-FIRMWARE-BOOT.md.
use super::{boot::BootInfo,dma_remap,interrupts,io,pci_config_address,pci_probe_read_u32,scan_pci_devices,PciProbeFunction};
use crate::kernel::{dma::Staging,sync::SpinLock,time::KERNEL_TIME};
use crate::kernel::services::network::ax200_context::{self as wire,PAGE};
use core::{fmt::Write,sync::atomic::{fence,Ordering}};

const HW_IF:u64=0;const INT:u64=8;const INT_MASK:u64=12;
const RESET:u64=0x20;const GP:u64=0x24;const REV:u64=0x28;
const CONTEXT:u64=0x40;const RF_ID:u64=0x9c;
const RX_DOORBELL:u64=0x1c80;
const MASTER_STOP:u32=1<<9;const MASTER_STOPPED:u32=1<<8;
const INIT_DONE:u32=1<<2;const MAC_REQUEST:u32=1<<3;
const MAC_READY:u32=1;const MAC_SLEEP:u32=1<<4;
const IRQ_ALIVE:u32=1;const IRQ_ERROR:u32=(1<<29)|(1<<25)|(1<<6);
const INTX_DISABLE:u16=1<<10;
const ID:u32=0x2723_8086;
#[derive(Clone,Copy)]
struct Board{pci:PciProbeFunction,base:u64,bytes:u64,first:u64,second:u64,command:u16,raw_low:u32,raw_high:u32,revision:u32,rf:u32,gp:u32}
#[derive(Clone,Copy)]
struct Report{stage:&'static str,irq:u32,gp:u32,reset:u32,alive:u16,rx:usize,quarantined:bool}
const EMPTY:Report=Report{stage:"not-attempted",irq:0,gp:0,reset:0,alive:0,rx:0,quarantined:false};
static BOARD:SpinLock<Option<Board>>=SpinLock::new(None);
static PROBE:SpinLock<&'static str>=SpinLock::new("not-probed");
static REPORT:SpinLock<Report>=SpinLock::new(EMPTY);
static RUN:SpinLock<()>=SpinLock::new(());

type Result<T>=core::result::Result<T,&'static str>;
fn cfg(f:PciProbeFunction,o:u8)->u32{pci_probe_read_u32(f,o)}
fn write_cfg(f:PciProbeFunction,o:u8,v:u32){unsafe{io::outl(0xcf8,pci_config_address(f,o));io::outl(0xcfc,v);}}
fn write_cmd(f:PciProbeFunction,v:u16){unsafe{
    io::outl(0xcf8,pci_config_address(f,4));
    core::arch::asm!("out dx, ax",in("dx")0xcfcu16,in("ax")v,options(nostack,preserves_flags));
}}
fn config<R>(f:impl FnOnce()->R)->R{
    interrupts::without_interrupts(||{let saved=unsafe{io::inl(0xcf8)};let result=f();unsafe{io::outl(0xcf8,saved);}result})
}
/// Refuse D3, malformed capabilities or firmware-enabled MSI/MSI-X.
fn idle_capabilities(f:PciProbeFunction)->Result<()>{
    if cfg(f,4)&(1<<20)==0{return Err("pci-capability-list-missing");}
    let mut at=(cfg(f,0x34)&0xfc)as u8;let mut seen=0u64;let mut pm=false;
    while at!=0{
        if !(0x40..=0xf8).contains(&at){return Err("pci-capability-invalid");}
        let bit=1u64<<(at/4);if seen&bit!=0{return Err("pci-capability-cycle");}seen|=bit;
        let v=cfg(f,at);if v==u32::MAX{return Err("pci-config-unavailable");}
        match v&255{
            1=>{pm=true;if cfg(f,at+4)&3!=0{return Err("pci-not-d0");}},
            5 if v&(1<<16)!=0=>return Err("pci-msi-already-enabled"),
            0x11 if v&(1<<31)!=0=>return Err("pci-msix-already-enabled"),
            _=>{}
        }
        at=((v>>8)&0xfc)as u8;
    }
    if !pm{return Err("pci-power-capability-missing");}Ok(())
}
fn read_at(page:u64,offset:u64)->u32{unsafe{core::ptr::read_volatile((page+offset)as *const u32)}}
impl Board{
    fn read(self,o:u64)->u32{if o<4096{read_at(self.first,o)}else{read_at(self.second,o-4096)}}
    fn write(self,o:u64,v:u32){let addr=if o<4096{self.first+o}else{self.second+o-4096};unsafe{core::ptr::write_volatile(addr as *mut u32,v);}}
    fn set(self,o:u64,bits:u32)->Result<()> {let v=self.read(o);if v==u32::MAX{return Err("mmio-unavailable");}self.write(o,v|bits);Ok(())}
    fn clear(self,o:u64,bits:u32){let v=self.read(o);if v!=u32::MAX{self.write(o,v&!bits);}}
    fn context(self)->u64{(u64::from(self.read(CONTEXT+4))<<32)|u64::from(self.read(CONTEXT))}
    fn config_valid(self)->bool{cfg(self.pci,0)==ID&&cfg(self.pci,0x10)==self.raw_low&&cfg(self.pci,0x14)==self.raw_high}
    fn enable(self,master:bool)->Result<()>{
        config(||{
            if !self.config_valid(){return Err("pci-identity-or-bar-changed");}
            idle_capabilities(self.pci)?;
            let current=cfg(self.pci,4)as u16;
            let expect=if master{(self.command|2|INTX_DISABLE)&!4}else{self.command};
            if current!=expect{return Err("pci-command-owner-changed");}
            let next=(self.command|2|INTX_DISABLE)|if master{4}else{0};
            write_cmd(self.pci,next);
            if cfg(self.pci,4)as u16!=next{if !master&&self.config_valid(){write_cmd(self.pci,current);}return Err("pci-command-readback-failed");}Ok(())
        })
    }
    fn restore_command(self)->bool{config(||{
        if !self.config_valid(){return false;}
        // Stop new PCI DMA requests before returning the firmware state.
        write_cmd(self.pci,self.command&!4);
        cfg(self.pci,4)as u16==self.command
    })}
    fn disable_master_keep_mmio(self)->bool{config(||{
        if !self.config_valid(){return false;}
        let cmd=(self.command|2|INTX_DISABLE)&!4;write_cmd(self.pci,cmd);
        cfg(self.pci,4)as u16==cmd
    })}
}
/// Size only an unclaimed, D0, non-bus-mastering endpoint. Restore both
/// BAR halves and command before mapping. No AX200 register writes at boot.
pub(super) fn probe(boot:&BootInfo){
    let mut found=None;let mut multiple=false;
    config(||scan_pci_devices(|d|{
        if d.vendor_id==0x8086&&d.device_id==0x2723&&d.class==2&&d.subclass==0x80&&d.header_type&0x7f==0{
            if found.is_some(){multiple=true;}else{found=Some(d);}
        }
    }));
    let result=(||{
        if multiple{return Err("ax200-ambiguous");}
        let d=found.ok_or("ax200-not-found")?;
        let bar=d.bars[0].filter(|b|b.is_present()&&b.is_mmio&&b.is_64bit&&!b.prefetchable).ok_or("ax200-bar0-invalid")?;
        let pci=PciProbeFunction{bus:d.bus,device:d.device,function:d.function};
        let (command,raw_low,raw_high,bytes)=config(||{
            idle_capabilities(pci)?;
            let command=cfg(pci,4)as u16;
            if command&4!=0{return Err("firmware-bus-master-active");}
            let lo=cfg(pci,0x10);let hi=cfg(pci,0x14);
            write_cmd(pci,command&!3);
            if cfg(pci,4)as u16!=(command&!3){write_cmd(pci,command);return Err("pci-decode-disable-failed");}
            write_cfg(pci,0x10,u32::MAX);write_cfg(pci,0x14,u32::MAX);
            let mask=(u64::from(cfg(pci,0x14))<<32)|u64::from(cfg(pci,0x10)&!15);
            write_cfg(pci,0x14,hi);write_cfg(pci,0x10,lo);write_cmd(pci,command);
            if cfg(pci,0x10)!=lo||cfg(pci,0x14)!=hi||cfg(pci,4)as u16!=command{return Err("pci-restore-failed");}
            let bytes=(!mask).checked_add(1).ok_or("pci-bar-size-invalid")?;
            if !bytes.is_power_of_two()||!(8192..=1024*1024).contains(&bytes){return Err("pci-bar-size-invalid");}
            Ok((command,lo,hi,bytes))
        })?;
        if bar.base%bytes!=0||!dma_remap::safe_extent(boot,bar.base,bytes){return Err("ax200-bar0-memory-conflict");}
        let first=dma_remap::checked_page(boot,bar.base,true)?;
        let second=dma_remap::checked_page(boot,bar.base+4096,true)?;
        let mut board=Board{pci,base:bar.base,bytes,first,second,command,raw_low,raw_high,revision:0,rf:0,gp:0};
        board.enable(false)?;
        board.revision=board.read(REV);board.rf=board.read(RF_ID);board.gp=board.read(GP);
        if !board.restore_command(){return Err("pci-probe-restore-failed");}
        if board.revision==0||board.revision==u32::MAX||board.gp==u32::MAX{return Err("ax200-csr-unavailable");}
        *BOARD.lock()=Some(board);Ok(())
    })();
    *PROBE.lock()=result.err().unwrap_or("csr-verified");
}
pub(crate) fn identity()->Option<(u64,u16)>{BOARD.lock().as_ref().map(|b|(b.base,b.revision as u16))}
pub(crate) fn diagnostics(out:&mut impl Write)->core::fmt::Result{
    let r=*REPORT.lock();
    writeln!(out,"firmware_upload: {}",if r.stage=="alive-received-device-stopped"{"alive-verified-stopped"}else if r.stage=="not-attempted"{"not-started"}else{"attempt-failed"})?;
    writeln!(out,"ax200_csr_probe: {}\nax200_start_stage: {}\nax200_alive_status: {:#06x}\nax200_rx_completions: {}\nax200_dma_quarantined: {}",
        *PROBE.lock(),r.stage,r.alive,r.rx,r.quarantined)?;
    if let Some(b)=*BOARD.lock(){writeln!(out,"ax200_csr: hw_rev={:#x} rf_id={:#x} gp={:#x} bar={:#x}+{:#x} pci_command={:#x}",
        b.revision,b.rf,b.gp,b.base,b.bytes,b.command)?;}
    writeln!(out,"ax200_last_registers: irq={:#x} gp={:#x} reset={:#x}",r.irq,r.gp,r.reset)
}
fn now()->u64{KERNEL_TIME.now().as_nanos().min(u128::from(u64::MAX))as u64}
fn wait(ns:u64,mut predicate:impl FnMut()->bool)->bool{
    let start=now();for _ in 0..4_000_000{if predicate(){return true;}if now().saturating_sub(start)>=ns{break;}core::hint::spin_loop();}false
}
fn delay(ns:u64)->bool{let start=now();wait(ns.saturating_add(1_000_000),||now().saturating_sub(start)>=ns)}
fn clock(board:Board)->Result<()>{
    board.set(HW_IF,1<<22)?;
    let ready=||{let v=board.read(HW_IF);v!=u32::MAX&&v&(1<<22)!=0};
    if !wait(50_000,ready){
        board.set(HW_IF,1<<27)?;
        if !wait(150_000_000,||{board.set(HW_IF,1<<22).is_ok()&&ready()}){return Err("nic-ready-timeout");}
    }
    board.set(0x88,1<<5)?;
    board.set(0x100,1<<23)?;board.set(0x240,0xffff_0000)?;board.set(HW_IF,1<<19)?;
    board.set(GP,INIT_DONE|MAC_REQUEST)?;
    if !wait(25_000_000,||board.read(GP)&(MAC_READY|MAC_SLEEP)==MAC_READY){return Err("mac-clock-timeout");}Ok(())
}
fn kick(board:Board,context:u64)->Result<()>{
    // Legacy CSR/HBUS interface for the discrete 22000-family endpoint.
    board.write(INT_MASK,0);board.write(INT,u32::MAX);
    // Select firmware ALIVE and RX/error causes, but PCI INTx remains
    // disabled and neither MSI nor MSI-X is armed. Poll latched causes.
    board.write(INT_MASK,IRQ_ALIVE|IRQ_ERROR|(1<<31));
    board.write(0x5c,6); // clear stale software rfkill/command block
    board.set(0xa8,0x800f_ffff)?;
    board.write(0xd4,0x88fa_88fa); // 250 us LTR, snoop/no-snoop
    board.write(CONTEXT,context as u32);board.write(CONTEXT+4,(context>>32)as u32);
    if board.context()!=context{return Err("context-address-readback-failed");}
    fence(Ordering::SeqCst);
    board.enable(true)?;
    // Device CPU run via the PRPH address/data pair; requires MAC access.
    if board.read(GP)&(MAC_READY|MAC_SLEEP)!=MAC_READY{return Err("mac-access-lost");}
    board.write(0x444,0x0300_0000|0x05c44);board.write(0x44c,1);
    Ok(())
}
/// One bounded firmware exercise. Never leaves a running radio or releases
/// pages on uncertain stop. Caller must pin data forever on quarantine.
pub(crate) fn boot_test(data:&Staging,physical:u64)->(bool,bool){
    let _serial=RUN.lock();
    if REPORT.lock().quarantined{return (false,false);}
    let Some(board)=*BOARD.lock()else{REPORT.lock().stage="csr-probe-required";return(false,false);};
    let mut r=EMPTY;
    // Check live remapping before exposing a physical address.
    if !dma_remap::ax200_identity_live(){r.stage="live-identity-admission-denied";*REPORT.lock()=r;return(false,false);}
    let mut attempted=false;let mut enabled=false;let mut started=false;let mut touched=false;
    let result=(||->Result<()>{
        board.enable(false)?;enabled=true;
        if board.read(REV)!=board.revision||board.context()!=0||board.read(INT_MASK)!=0||
            board.read(INT)&IRQ_ALIVE!=0{return Err("firmware-or-interrupt-owner-active");}
        touched=true;board.write(INT_MASK,0);
        board.set(RESET,1<<7)?;
        if !delay(6_000_000){return Err("reset-delay-unavailable");}
        clock(board)?;
        if !dma_remap::ax200_identity_live(){return Err("identity-state-changed");}
        attempted=true;
        kick(board,physical)?;
        started=true;
        // First CSR ALIVE interrupt indicates the RFH can accept free buffers.
        let mut bad=false;
        let irq=wait(700_000_000,||{
            r.irq=board.read(INT);
            if r.irq==u32::MAX||r.irq&IRQ_ERROR!=0{bad=true;return true;}
            r.irq&IRQ_ALIVE!=0
        });
        if bad{return Err("firmware-hardware-error");}
        if !irq{return Err("firmware-alive-irq-timeout");}
        fence(Ordering::Release);board.write(RX_DOORBELL,wire::RX_POSTED as u32);
        // A CSR reason alone is not a valid ALIVE message. Decode actual
        // DMA-written used descriptors and bounded RX packets.
        let mut consumed=0usize;let mut seen=0u64;let mut malformed=false;
        let rx=wait(700_000_000,||{
            r.irq=board.read(INT);
            if r.irq==u32::MAX||r.irq&IRQ_ERROR!=0{malformed=true;return true;}
            let closed=(data.volatile_u16(wire::STATUS_PAGE*PAGE)&0x0fff)as usize;
            fence(Ordering::Acquire);
            if closed>wire::RX_POSTED||closed<consumed{malformed=true;return true;}
            while consumed<closed{
                let id=(data.volatile_u32(wire::USED_PAGE*PAGE+4*consumed)&0xfff)as usize;
                if id==0||id>wire::RX_POSTED||seen&(1u64<<id)!=0{malformed=true;return true;}
                seen|=1u64<<id;consumed+=1;r.rx=consumed;
                // Multiple RX packets may be packed on 64-byte boundaries.
                let mut at=0usize;
                while at+12<=PAGE{
                    let mut head=[0u8;12];data.volatile_read((wire::RX_FIRST+id-1)*PAGE+at,&mut head);
                    let size=(u32::from_le_bytes(head[..4].try_into().unwrap())&0x3fff)as usize;
                    if size<4||size>PAGE-at-4{break;}
                    if size>=72&&head[4]==1&&head[5]==0{r.alive=u16::from_le_bytes([head[8],head[9]]);return true;}
                    at+=(size+4).div_ceil(64)*64;
                }
            }
            false
        });
        if malformed{return Err("rfh-completion-invalid-or-error");}
        if !rx{return Err("alive-notification-timeout");}
        if r.alive!=0xcafe{return Err("firmware-alive-rejected");}
        Ok(())
    })();
    r.stage=result.err().unwrap_or("alive-received");
    // Capture telemetry before stopping. If the hardware may have seen a
    // pointer, do not reclaim any frames until stop+PCI BME readback.
    if enabled{
        r.gp=board.read(GP);r.reset=board.read(RESET);
        if attempted{
            board.write(INT_MASK,0);
            let stop=board.set(RESET,MASTER_STOP).is_ok()&&wait(50_000_000,||{
                let v=board.read(RESET);v!=u32::MAX&&v&MASTER_STOPPED!=0
            });
            let bme=board.disable_master_keep_mmio();
            if stop&&bme{
                board.write(CONTEXT,0);board.write(CONTEXT+4,0);
                let clear=board.context()==0;
                let reset=board.set(RESET,1<<7).is_ok()&&delay(6_000_000);
                board.clear(GP,INIT_DONE|MAC_REQUEST);
                if !clear||!reset||!board.restore_command(){r.quarantined=true;}
            }else{r.quarantined=true;let _=board.restore_command();}
        }else{if touched{board.write(INT_MASK,0);board.clear(GP,INIT_DONE|MAC_REQUEST);}if !board.restore_command(){r.stage="pci-restore-failed";}}
    }
    if r.quarantined{r.stage="dma-stop-unconfirmed-quarantined";}
    let success=started&&r.alive==0xcafe&&!r.quarantined&&r.stage=="alive-received";
    if success{r.stage="alive-received-device-stopped";}
    *REPORT.lock()=r;(success,r.quarantined)
}
