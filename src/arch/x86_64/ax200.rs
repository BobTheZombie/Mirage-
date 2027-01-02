//! AX200 firmware transport, passive scan, and explicitly requested station connection.
//! PCI config probing happens pre-SMP; runtime control is serialized and
//! uses the existing PCI mechanism with local interrupts disabled.
//! Hardware interface references documented in docs/AX200-FIRMWARE-BOOT.md.
use super::{boot::BootInfo,dma_remap,interrupts,io,pci_config_address,pci_probe_read_u32,scan_pci_devices,PciProbeFunction};
use crate::kernel::{dma::Staging,sync::SpinLock,time::KERNEL_TIME};
use crate::kernel::services::network::ax200_context::{self as wire,PAGE};
use crate::kernel::services::network::ax200_hcmd::{self as hcmd,Command,NvmInfo,RxCursor};
use crate::kernel::services::network::ax200_scan::{self as scan,Profile,Cache};
use crate::kernel::services::network::ax200_peer as peer;
use crate::kernel::services::network::ax200_connect as conn;
use alloc::vec::Vec;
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
struct Report{stage:&'static str,irq:u32,gp:u32,reset:u32,alive:u16,rx:usize,quarantined:bool,live:bool,init:bool,commands:u32,responses:u32,nvm:Option<NvmInfo>,mac:[u8;6],prep:&'static str,peer:[u8;6],channel:u8,queue:u16,queue_wr:u16,link:&'static str,aid:u16,data_q:u16,data_wr:u16,tx_count:u32,tx_status:u8,rx_data:u32,reg_country:u16,reg_valid:u16,reg_station:u16,reg_active:u16,reg_policy:&'static str,reg_hint:u16,reg_source:u8,queue_response:Option<peer::QueueResponse>,management_response:Option<peer::QueueResponse>,management_completed:bool,data_completed:bool,last_cmd:Option<Command>,last_cmd_slot:usize,last_cmd_completed:bool,failure_at:&'static str,protection_started:bool,protection_state:&'static str,auth_accepted:bool,ap_aid:u16,assoc_mac_completed:bool,assoc_sta_completed:bool,assoc_queue_completed:bool}
const EMPTY:Report=Report{stage:"not-attempted",irq:0,gp:0,reset:0,alive:0,rx:0,quarantined:false,live:false,init:false,commands:0,responses:0,nvm:None,mac:[0;6],prep:"not-attempted",peer:[0;6],channel:0,queue:0,queue_wr:0,link:"not-associated",aid:0,data_q:0,data_wr:0,tx_count:0,tx_status:0,rx_data:0,reg_country:0,reg_valid:0,reg_station:0,reg_active:0,reg_policy:"not-attempted",reg_hint:0,reg_source:0,queue_response:None,management_response:None,management_completed:false,data_completed:false,last_cmd:None,last_cmd_slot:0,last_cmd_completed:false,failure_at:"none",protection_started:false,protection_state:"not-requested",auth_accepted:false,ap_aid:0,assoc_mac_completed:false,assoc_sta_completed:false,assoc_queue_completed:false};
static BOARD:SpinLock<Option<Board>>=SpinLock::new(None);
static PROBE:SpinLock<&'static str>=SpinLock::new("not-probed");
static REPORT:SpinLock<Report>=SpinLock::new(EMPTY);
static RUN:SpinLock<()>=SpinLock::new(());
struct Session{cursor:RxCursor,tx:usize,init:bool,profile:Profile,configured:bool,uid:u32,scan_active:bool,
    scan_complete:Option<u8>,channels:u16,cache:Cache,regulatory:u16,te:Option<(u32,u32,u32)>,tx_wait:Option<(u16,u16)>,tx_done:Option<u8>,mgmt_wait:u8,mgmt_reply:Option<Result<u16>>,beacon:Option<scan::Bss>,capture:bool,inbox:Vec<Vec<u8>>,pending_mcc:Option<(u16,u8)>,tx_admitted:bool,scan_finished_at:u64,session_protection_requested:bool,protection_notice:Option<conn::ProtectionNotice>}
#[derive(Clone,Copy)]
struct Discovery{stage:&'static str,profile:Profile,country:u16,channels:u16,cache:Cache}
const SCAN_EMPTY:Discovery=Discovery{stage:"not-attempted",profile:Profile::empty(),country:0,channels:0,cache:Cache::new()};
static SCAN:SpinLock<Discovery>=SpinLock::new(SCAN_EMPTY);
fn scan_report(stage:&'static str,s:&Session){
    *SCAN.lock()=Discovery{stage,profile:s.profile,country:s.regulatory,channels:s.channels,cache:s.cache};
}
struct Live{board:Board,data:Staging,base:u64,session:Session}
static LIVE:SpinLock<Option<Live>>=SpinLock::new(None);
static ZERO_PAGE:[u8;PAGE]=[0;PAGE];
pub(crate) fn is_live()->bool{REPORT.lock().live}
pub(crate) fn live_span()->Option<(u64,usize)>{
    LIVE.lock().as_ref().map(|l|(l.base,l.data.pages.len()))
}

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
    writeln!(out,"firmware_upload: {}",if r.live{"alive-verified-running"}else if r.stage=="alive-received-device-stopped"||r.stage=="initialized-device-stopped"{"alive-verified-stopped"}else if r.stage=="not-attempted"{"not-started"}else{"attempt-failed"})?;
    writeln!(out,"ax200_csr_probe: {}\nax200_start_stage: {}\nax200_alive_status: {:#06x}\nax200_rx_completions: {}\nax200_dma_quarantined: {}",
        *PROBE.lock(),r.stage,r.alive,r.rx,r.quarantined)?;
    writeln!(out,"ax200_host_commands: {}\nax200_host_responses: {}\nax200_init_complete: {}",r.commands,r.responses,r.init)?;
    if let Some(n)=r.nvm{
        writeln!(out,"ax200_nvm_2g: valid={:#05x} station20={:#05x} active20={:#05x}",n.passive_2g,n.station_2g,n.active_2g)?;
        writeln!(out,"ax200_nvm: version={} board={} addresses={} sku={:#x} tx={:#x} rx={:#x} lar={} valid_channels={}/{}",n.version,n.board,n.addresses,n.sku,n.tx,n.rx,n.lar,n.valid,n.channels)?;
        let m=r.mac;writeln!(out,"ax200_mac: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",m[0],m[1],m[2],m[3],m[4],m[5])?;
    }
    if let Some(b)=*BOARD.lock(){writeln!(out,"ax200_csr: hw_rev={:#x} rf_id={:#x} gp={:#x} bar={:#x}+{:#x} pci_command={:#x}",
        b.revision,b.rf,b.gp,b.base,b.bytes,b.command)?;}
    writeln!(out,"ax200_last_registers: irq={:#x} gp={:#x} reset={:#x}",r.irq,r.gp,r.reset)?;
    if let Some(cmd)=r.last_cmd{
        let (group,opcode)=cmd.id();
        writeln!(out,"ax200_host_command_last: group={:#04x} opcode={:#04x} index={} completed={}",group,opcode,r.last_cmd_slot,r.last_cmd_completed)?;
    }
    writeln!(out,"ax200_fault_at: {}\nax200_session_protection: started={} state={}",r.failure_at,r.protection_started,r.protection_state)?;
    writeln!(out,"ax200_association_proof: auth={} ap_aid={} mac={} sta={} queue={}",r.auth_accepted,r.ap_aid,r.assoc_mac_completed,r.assoc_sta_completed,r.assoc_queue_completed)?;
    let d=*SCAN.lock();let p=d.profile;
    writeln!(out,"ax200_protection_api: capability={} cmd={} notif={} legacy_cmd={} legacy_notif={}",p.session_prot,p.session_prot_cmd,p.session_prot_notif,p.time_event_cmd,p.time_event_notif)?;
    writeln!(out,"access_point_scan: {}\nax200_scan_stage: {}\nax200_scan_api: request={} config={} station={} mac={} mcc={} reduced={} lar={} umac={} adaptive2={} max_channels={}",
        if r.live&&d.stage=="complete"{"passive-complete"}else if r.live&&p.admit().is_ok(){"passive-ready"}else if r.live{"passive-unsupported"}else{"offline"},
        d.stage,p.scan_version,p.config_version,p.sta_version,p.mac_version,p.mcc_version,p.reduced,p.lar,p.umac,p.adaptive2,p.n_channels)?;
    writeln!(out,"ax200_scan_admission: {}\nax200_scan_regulatory_api: multi_mcc={} mcc_ax={}",p.admit().err().unwrap_or("admitted"),p.wifi_mcc,p.mcc_ax)?;
    writeln!(out,"ax200_peer_api: phy={} binding={} rlc={} queue={} ultra={} binding_cdb={} mld={}",p.phy_version,p.binding_version,p.rlc_version,p.queue_version,p.ultra,p.binding_cdb,p.mld)?;
    if let Some(q)=r.queue_response{
        writeln!(out,"ax200_queue_response: api={} tid={} len={} id={} flags={:#06x} pointer={:#06x} reserved={:#06x}",q.api,q.tid,q.len,q.id,q.flags,q.pointer,q.reserved)?;
    }
    if let Some(q)=r.management_response{
        writeln!(out,"ax200_management_response: id={} flags={:#06x} legacy_flag1={}",q.id,q.flags,q.legacy_flag_one())?;
    }
    writeln!(out,"ax200_queue_tx_proof: management={} data={}",r.management_completed,r.data_completed)?;
    writeln!(out,"ax200_peer_stage: {}\nax200_peer_channel: {}\nax200_peer_queue: {} write={} matched_tx_completions={}",r.prep,r.channel,r.queue,r.queue_wr,r.tx_count)?;
    writeln!(out,"ax200_link_stage: {}\nax200_aid: {}\nax200_data_queue: {}\nax200_tx_completions: {} last={:#04x}\nax200_data_rx: {}",r.link,r.aid,r.data_q,r.tx_count,r.tx_status,r.rx_data)?;
    if r.peer!=[0;6]{let m=r.peer;writeln!(out,"ax200_peer_bssid: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",m[0],m[1],m[2],m[3],m[4],m[5])?;}
    writeln!(out,"ax200_reg_tx: country={:#06x} valid={:#05x} station20={:#05x} active20={:#05x} policy={} hint={:#06x}/{}",r.reg_country,r.reg_valid,r.reg_station,r.reg_active,r.reg_policy,r.reg_hint,r.reg_source)?;
    if d.country!=0{let c=d.country.to_be_bytes();writeln!(out,"ax200_scan_regulatory: {}{} channels={:#05x}",c[0]as char,c[1]as char,d.channels)?;}
    writeln!(out,"ax200_scan_count: {}",d.cache.count)?;
    for b in &d.cache.entries[..d.cache.count]{
        let m=b.bssid;
        write!(out,"ax200_bss: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} ch={} rssi={} security={} ssid=",m[0],m[1],m[2],m[3],m[4],m[5],b.channel,b.dbm,match b.security{3=>"RSN",2=>"WPA",1=>"privacy",_=>"open"})?;
        if b.len==0{write!(out,"<hidden>")?;}
        for &c in &b.ssid[..b.len as usize]{
            if (32..=126).contains(&c)&&c!=b'\\'{write!(out,"{}",c as char)?;}else{write!(out,"\\x{:02x}",c)?;}
        }
        write!(out," hex=")?;for &c in &b.ssid[..b.len as usize]{write!(out,"{:02x}",c)?;}writeln!(out)?;
    }
    Ok(())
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
pub(crate) fn boot_test(data:&mut Staging,physical:u64)->(bool,bool){
    let _serial=RUN.lock();
    let (ok,pin,_)=boot_core(data,physical,None);
    (ok,pin)
}
pub(crate) fn start_live(mut data:Staging,physical:u64,command_page:usize,firmware:&[u8])->(bool,bool){
    let _serial=RUN.lock();
    let (ok,pin,session)=boot_core(&mut data,physical,Some(command_page));
    if let Some((board,mut session))=session{
        match Profile::parse(firmware){Ok(p)=>{session.profile=p;scan_report("firmware-profile-parsed",&session);},Err(e)=>scan_report(e,&session)}
        *LIVE.lock()=Some(Live{board,data,base:physical,session});
    }else if pin{core::mem::forget(data);}
    (ok,pin)
}
fn boot_core(data:&mut Staging,physical:u64,command_page:Option<usize>)->(bool,bool,Option<(Board,Session)>){
    if REPORT.lock().quarantined||LIVE.lock().is_some(){return(false,false,None);}
    let Some(board)=*BOARD.lock()else{REPORT.lock().stage="csr-probe-required";return(false,false,None);};
    let mut r=EMPTY;
    *SCAN.lock()=SCAN_EMPTY;
    // Validate the firmware boundary before touching hardware. Eight extra
    // pages follow it: command scratch, two queue/BC spans, then TX payload.
    if let Some(page)=command_page{
        if peer::DmaLayout::for_firmware(data.pages.len(),page).is_none(){
            r.stage="command-page-layout-invalid";*REPORT.lock()=r;return(false,false,None);
        }
    }
    // Check live remapping before exposing a physical address.
    if let Err(e)=dma_remap::ax200_identity_admission(){r.stage=e;*REPORT.lock()=r;return(false,false,None);}
    let mut session=Session{cursor:RxCursor::new(),tx:0,init:false,profile:Profile::empty(),configured:false,uid:0,scan_active:false,scan_complete:None,channels:0,cache:Cache::new(),regulatory:0,te:None,tx_wait:None,tx_done:None,mgmt_wait:0,mgmt_reply:None,beacon:None,capture:false,inbox:Vec::new(),pending_mcc:None,tx_admitted:false,scan_finished_at:0,session_protection_requested:false,protection_notice:None};
    let mut attempted=false;let mut enabled=false;let mut started=false;let mut touched=false;
    let result=(||->Result<()>{
        board.enable(false)?;enabled=true;
        if board.read(REV)!=board.revision||board.context()!=0||board.read(INT_MASK)!=0||
            board.read(INT)&IRQ_ALIVE!=0{return Err("firmware-or-interrupt-owner-active");}
        touched=true;board.write(INT_MASK,0);
        board.set(RESET,1<<7)?;
        if !delay(6_000_000){return Err("reset-delay-unavailable");}
        clock(board)?;
        dma_remap::ax200_identity_admission()?;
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
        let mut ids=[0usize;wire::RX_POSTED];let mut alive=[0u8;144];let mut alive_len=0;
        let rx=wait(700_000_000,||{
            r.irq=board.read(INT);
            if r.irq==u32::MAX||r.irq&IRQ_ERROR!=0{malformed=true;return true;}
            let closed=(data.volatile_u16(wire::STATUS_PAGE*PAGE)&0x0fff)as usize;
            fence(Ordering::Acquire);
            if closed>wire::RX_POSTED||closed<consumed{malformed=true;return true;}
            while consumed<closed{
                let id=(data.volatile_u32(wire::USED_PAGE*PAGE+4*consumed)&0xfff)as usize;
                if id==0||id>wire::RX_POSTED||seen&(1u64<<id)!=0{malformed=true;return true;}
                ids[consumed]=id;seen|=1u64<<id;consumed+=1;r.rx=consumed;
                // Multiple RX packets may be packed on 64-byte boundaries.
                let mut at=0usize;
                while at+12<=PAGE{
                    let mut head=[0u8;12];data.volatile_read((wire::RX_FIRST+id-1)*PAGE+at,&mut head);
                    let size=(u32::from_le_bytes(head[..4].try_into().unwrap())&0x3fff)as usize;
                    if size<4||size>PAGE-at-4{break;}
                    if size>=72&&head[4]==1&&head[5]==0{
                        r.alive=u16::from_le_bytes([head[8],head[9]]);
                        alive_len=size-4;
                        if command_page.is_some()&&alive_len<=alive.len(){
                            data.volatile_read((wire::RX_FIRST+id-1)*PAGE+at+8,&mut alive[..alive_len]);
                        }
                        return true;
                    }
                    at+=(size+4).div_ceil(64)*64;
                }
            }
            false
        });
        if malformed{return Err("rfh-completion-invalid-or-error");}
        if !rx{return Err("alive-notification-timeout");}
        if r.alive!=0xcafe{return Err("firmware-alive-rejected");}
        if let Some(page)=command_page{
            if alive_len>alive.len()||hcmd::pnvm_required(&alive[..alive_len])?{return Err("pnvm-required-or-unknown");}
            for &id in &ids[..consumed]{
                session.cursor.consume(id)?;
                recycle(board,data,physical,&mut session.cursor,id)?;
            }
            board.write(INT,IRQ_ALIVE|(1<<31));
            initialize(board,data,physical,page,&mut session,&mut r)?;
        }
        Ok(())
    })();
    if result.is_ok()&&command_page.is_some(){
        r.stage="nvm-initialized-running";r.live=true;r.gp=board.read(GP);r.reset=board.read(RESET);
        *REPORT.lock()=r;
        return (true,false,Some((board,session)));
    }
    r.stage=result.err().unwrap_or("alive-received");
    // Capture telemetry before stopping. If the hardware may have seen a
    // pointer, do not reclaim any frames until stop+PCI BME readback.
    if enabled{
        r.gp=board.read(GP);r.reset=board.read(RESET);
        if attempted{
            r.quarantined=if command_page.is_some()&&started&&!owns(board){true}else{!stop_dma(board)};
        }else{if touched{board.write(INT_MASK,0);board.clear(GP,INIT_DONE|MAC_REQUEST);}if !board.restore_command(){r.stage="pci-restore-failed";}}
    }
    if r.quarantined{r.stage="dma-stop-unconfirmed-quarantined";}
    let success=started&&r.alive==0xcafe&&!r.quarantined&&r.stage=="alive-received";
    if success{r.stage="alive-received-device-stopped";}
    *REPORT.lock()=r;(success,r.quarantined,None)
}


// Do not return DMA pages while a device may still own them.
fn stop_dma(board:Board)->bool{
    board.write(INT_MASK,0);
    let stopped=board.set(RESET,MASTER_STOP).is_ok()&&wait(50_000_000,||{
        let v=board.read(RESET);v!=u32::MAX&&v&MASTER_STOPPED!=0
    });
    let bme=board.disable_master_keep_mmio();
    if !stopped||!bme{let _=board.restore_command();return false;}
    board.write(CONTEXT,0);board.write(CONTEXT+4,0);
    let clear=board.context()==0;
    let reset=board.set(RESET,1<<7).is_ok()&&delay(6_000_000);
    board.clear(GP,INIT_DONE|MAC_REQUEST);
    let restored=board.restore_command();
    clear&&reset&&restored
}
fn owns(board:Board)->bool{config(||board.config_valid()&&
    cfg(board.pci,4)as u16==(board.command|2|4|INTX_DISABLE))}
fn recycle(board:Board,data:&mut Staging,base:u64,cursor:&mut RxCursor,id:usize)->Result<()>{
    let offset=(wire::RX_FIRST+id-1)*PAGE;
    data.write(offset,&ZERO_PAGE);
    let rbd=wire::free_descriptor(base+offset as u64,id as u16).map_err(|_|"rx-repost-address-invalid")?;
    data.write(wire::FREE_PAGE*PAGE+cursor.write*8,&rbd);
    if let Some(w)=cursor.repost(id)?{
        fence(Ordering::Release);board.write(RX_DOORBELL,w as u32);
    }
    Ok(())
}
struct Reply{bytes:[u8;hcmd::MAX_REPLY],len:usize,received:bool}
impl Reply{fn new()->Self{Self{bytes:[0;hcmd::MAX_REPLY],len:0,received:false}}}
fn drain(board:Board,data:&mut Staging,base:u64,s:&mut Session,r:&mut Report,
         expected:Option<(Command,usize)>,reply:&mut Reply)->Result<()>{
    r.irq=board.read(INT);
    if r.irq==u32::MAX||r.irq&IRQ_ERROR!=0{
        r.gp=board.read(GP);r.reset=board.read(RESET);
        return Err(if r.irq==u32::MAX{"host-command-mmio-unavailable"}
            else if r.irq&(1<<29)!=0{"host-command-dma-hardware-error"}
            else if r.irq&(1<<25)!=0{"host-command-firmware-assertion"}
            else{"host-command-critical-temperature"});
    }
    let closed=(data.volatile_u16(wire::STATUS_PAGE*PAGE)&0xfff)as usize;
    fence(Ordering::Acquire);
    let count=s.cursor.count(closed%wire::RX_ENTRIES)?;
    for _ in 0..count{
        let id=(data.volatile_u32(wire::USED_PAGE*PAGE+s.cursor.read*4)&0xfff)as usize;
        s.cursor.consume(id)?;
        r.rx=r.rx.saturating_add(1);
        let offset=(wire::RX_FIRST+id-1)*PAGE;
        let mut at=0;
        while at+8<=PAGE{
            let mut head=[0;8];data.volatile_read(offset+at,&mut head);
            let Some(p)=hcmd::Packet::parse(&head,PAGE-at)?else{break;};
            if (p.group,p.opcode)==(0,2){return Err("firmware-command-error-notification");}
            if (p.group,p.opcode)==(0,4)&&(p.sequence&0x8000)!=0{s.init=true;r.init=true;}
            if s.scan_active&&(p.sequence&0x8000)!=0{
                if (p.group,p.opcode)==(0,0xc1)&&p.payload<=2048{
                    let mut payload=[0;2048];data.volatile_read(offset+at+8,&mut payload[..p.payload]);
                    if let Some(b)=scan::beacon(&payload[..p.payload],s.channels){s.cache.insert(b);}
                }else if (p.group==0||p.group==1)&&p.opcode==0x0f&&p.payload==16{
                    let mut b=[0;16];data.volatile_read(offset+at+8,&mut b);
                    if hcmd::u32_at(&b,0)==s.uid{s.scan_complete=Some(b[6]);s.scan_active=false;}
                }
            }
            // CHUB location notifications come from the firmware, not an
            // externally supplied regulatory override. Never continue TX on
            // a changed/unknown profile: stop and require fresh admission.
            if (p.group==0||p.group==1)&&p.opcode==0xc9&&(p.sequence&0x8000)!=0{
                let mut n=[0;4];
                let hint=if p.payload==4{data.volatile_read(offset+at+8,&mut n);scan::mcc_notification(&n)}else{None};
                if let Some((country,source))=hint{
                    r.reg_hint=country;r.reg_source=source;
                    if country!=s.regulatory{
                        s.pending_mcc=Some((country,source));
                        if s.tx_admitted{return Err("regulatory-location-changed-stop");}
                    }
                }else if s.tx_admitted{return Err("regulatory-location-notification-unverified");}
            }
            if s.session_protection_requested&&(p.group,p.opcode)==(3,0xfb)&&(p.sequence&0x8000)!=0{
                let mut n=[0;16];
                if p.payload!=n.len(){return Err("association-session-notification-invalid");}
                data.volatile_read(offset+at+8,&mut n);
                let notice=conn::protection_notice(&n).ok_or("association-session-notification-invalid")?;
                s.protection_notice=Some(notice);
                r.protection_state=match notice{
                    conn::ProtectionNotice::Started=>{r.protection_started=true;"started"},
                    conn::ProtectionNotice::Ended=>"ended",
                    conn::ProtectionNotice::Denied=>"denied",
                };
            }
            if (p.group==0||p.group==1)&&p.opcode==0x2a&&p.payload==24{
                let mut n=[0;24];data.volatile_read(offset+at+8,&mut n);
                s.te=Some((hcmd::u32_at(&n,8),hcmd::u32_at(&n,16),hcmd::u32_at(&n,20)));
            }
            if (p.group==0||p.group==1)&&p.opcode==0x1c&&p.payload==48{
                let mut n=[0;48];data.volatile_read(offset+at+8,&mut n);
                if let Some((q,next))=s.tx_wait{if let Some(status)=conn::tx_result(&n,q,next){s.tx_done=Some(status);}}
            }
            if !s.scan_active&&r.peer!=[0;6]&&(p.group,p.opcode)==(0,0xc1)&&p.payload<=2048{
                let mut n=[0;2048];data.volatile_read(offset+at+8,&mut n[..p.payload]);
                if let Some(f)=conn::rx(&n[..p.payload],r.channel){
                    if s.mgmt_wait!=0&&s.mgmt_reply.is_none(){s.mgmt_reply=conn::response(f,r.mac,r.peer,s.mgmt_wait==1);}
                    if let Some(b)=scan::beacon(&n[..p.payload],1<<(r.channel-1)){if b.bssid==r.peer&&b.dtim!=0{s.beacon=Some(b);}}
                    if s.capture&&conn::data_rx(f,r.mac,r.peer)&&s.inbox.len()<8{
                        let mut packet=Vec::new();
                        if packet.try_reserve_exact(f.len()).is_ok()&&s.inbox.try_reserve(1).is_ok(){packet.extend_from_slice(f);s.inbox.push(packet);r.rx_data=r.rx_data.saturating_add(1);}
                    }
                    // Only accept a deauthentication for an open BSS here.
                    // Protected networks are disconnected by their supplicant;
                    // an unauthenticated disconnect can never authorize traffic.
                    if f.len()>=26&&f[4..10]==r.mac&&f[10..16]==r.peer&&f[16..22]==r.peer&&matches!(hcmd::u16_at(f,0)&0xfc,0xa0|0xc0){
                        return Err("ap-disassociated");
                    }
                }
            }
            if let Some((cmd,index))=expected{
                if p.completes(cmd,index){
                    if reply.received||p.payload>reply.bytes.len(){return Err("host-command-reply-invalid");}
                    data.volatile_read(offset+at+8,&mut reply.bytes[..p.payload]);
                    reply.len=p.payload;reply.received=true;r.responses=r.responses.saturating_add(1);r.last_cmd_completed=true;
                }
            }
            at+=p.padded;
        }
        recycle(board,data,base,&mut s.cursor,id)?;
    }
    board.write(INT,r.irq&(IRQ_ALIVE|(1<<31)|(1<<3)));
    Ok(())
}
fn send(board:Board,data:&mut Staging,base:u64,page:usize,s:&mut Session,r:&mut Report,cmd:Command)->Result<Reply>{
    if !owns(board){return Err("pci-command-owner-changed");}
    dma_remap::ax200_identity_admission()?;
    let index=s.tx;
    let bytes=cmd.encode(index).ok_or("command-index-invalid")?;
    let offset=page*PAGE+index*hcmd::TX_SLOT_BYTES;
    let descriptor=wire::command_descriptor(base+offset as u64,bytes.len()as u16).map_err(|_|"command-descriptor-invalid")?;
    data.write(offset,&bytes);
    data.write(wire::COMMAND_PAGE*PAGE+index*wire::TX_DESCRIPTOR_BYTES,&descriptor);
    submit(board,data,base,s,r,cmd,index)
}
fn send_long(board:Board,data:&mut Staging,base:u64,s:&mut Session,r:&mut Report,cmd:Command,body:&[u8])->Result<Reply>{
    if !owns(board){return Err("pci-command-owner-changed");}
    dma_remap::ax200_identity_admission()?;
    if board.read(GP)&(1<<27)==0{return Err("scan-rfkill-active");}
    let index=s.tx;let offset=peer::DmaLayout::from_total(data.pages.len()).ok_or("peer-command-page-missing")?.command*PAGE;
    // The ALIVE path uses separate small slots. For this opt-in path there
    // is still exactly one outstanding command; a matched completion is
    // required before reusing the scratch page.
    let mut bytes=[0;2056];
    let len=hcmd::long_command(cmd,index,body,&mut bytes).ok_or("scan-command-length-invalid")?;
    let descriptor=hcmd::long_descriptor(base+offset as u64,len).ok_or("scan-tfd-invalid")?;
    data.write(offset,&bytes[..len]);
    data.write(wire::COMMAND_PAGE*PAGE+index*wire::TX_DESCRIPTOR_BYTES,&descriptor);
    submit(board,data,base,s,r,cmd,index)
}
fn submit(board:Board,data:&mut Staging,base:u64,s:&mut Session,r:&mut Report,cmd:Command,index:usize)->Result<Reply>{
    fence(Ordering::Release);
    s.tx=(index+1)%wire::TX_ENTRIES;r.commands=r.commands.saturating_add(1);
    r.last_cmd=Some(cmd);r.last_cmd_slot=index;r.last_cmd_completed=false;
    board.write(hcmd::CSR_TX_DOORBELL,s.tx as u32);
    let mut reply=Reply::new();let mut fault=None;
    let done=wait(700_000_000,||{
        if let Err(e)=drain(board,data,base,s,r,Some((cmd,index)),&mut reply){fault=Some(e);return true;}
        reply.received
    });
    if let Some(e)=fault{return Err(e);}
    if !done{return Err(match cmd{Command::InitConfig=>"init-config-response-timeout",Command::NvmComplete=>"nvm-complete-response-timeout",Command::NvmInfo=>"nvm-info-response-timeout",Command::TxAnt=>"scan-tx-antenna-response-timeout",Command::Mcc=>"scan-mcc-response-timeout",Command::AuxSta=>"scan-aux-station-response-timeout",Command::ScanConfig=>"scan-config-response-timeout",Command::MacContext=>"scan-mac-response-timeout",Command::ScanRequest=>"scan-request-response-timeout",Command::Phy=>"peer-phy-response-timeout",Command::Binding=>"peer-binding-response-timeout",Command::PeerSta=>"peer-station-response-timeout",Command::QueueLegacy|Command::QueueV3=>"peer-queue-response-timeout",Command::Rlc=>"peer-rlc-response-timeout",Command::TimeEvent=>"association-time-event-timeout",Command::SessionProtection=>"association-session-protection-response-timeout"});}
    Ok(reply)
}
fn initialize(board:Board,data:&mut Staging,base:u64,page:usize,s:&mut Session,r:&mut Report)->Result<()>{
    send(board,data,base,page,s,r,Command::InitConfig)?;
    send(board,data,base,page,s,r,Command::NvmComplete)?;
    let mut fault=None;let mut reply=Reply::new();
    let done=wait(1_400_000_000,||{
        if s.init{return true;}
        if let Err(e)=drain(board,data,base,s,r,None,&mut reply){fault=Some(e);return true;}
        s.init
    });
    if let Some(e)=fault{return Err(e);}
    if !done{return Err("init-complete-notification-timeout");}
    let reply=send(board,data,base,page,s,r,Command::NvmInfo)?;
    let nvm=NvmInfo::parse(&reply.bytes[..reply.len])?;
    let mac=hcmd::mac_from_csr(board.read(0x388),board.read(0x38c))
        .or_else(||hcmd::mac_from_csr(board.read(0x380),board.read(0x384))).ok_or("nvm-mac-invalid")?;
    r.nvm=Some(nvm);r.mac=mac;Ok(())
}
fn refresh_regulatory(board:Board,data:&mut Staging,base:u64,s:&mut Session,r:&mut Report)->Result<scan::Regulatory>{
    let n=r.nvm.ok_or("regulatory-nvm-missing")?;
    for _ in 0..3{
        let body=match s.pending_mcc.take(){
            Some(hint)=>scan::mcc_location(hint),
            None=>scan::mcc_query(s.profile),
        };
        let reply=send_long(board,data,base,s,r,Command::Mcc,&body)?;
        let reg=scan::regulatory(s.profile,&reply.bytes[..reply.len])?;
        s.regulatory=reg.country;s.channels=reg.channels&n.passive_2g;
        r.reg_country=reg.country;r.reg_valid=reg.channels;
        r.reg_station=reg.station;r.reg_active=reg.active;
        if s.pending_mcc.is_some_and(|h|h.0==reg.country){s.pending_mcc=None;}
        if s.pending_mcc.is_none(){return Ok(reg);}
    }
    Err("regulatory-location-unstable")
}
fn discover(l:&mut Live,r:&mut Report)->Result<()>{
    let s=&mut l.session;let board=l.board;let base=l.base;let data=&mut l.data;
    let p=s.profile;let nvm=r.nvm.ok_or("scan-nvm-missing")?;
    // Only hardware-verified, allowed 2.4 GHz channels. No active probes.
    if !s.configured{
        scan_report("tx-antenna-config",s);
        send_long(board,data,base,s,r,Command::TxAnt,&nvm.tx.to_le_bytes())?;
        scan_report("regulatory-query",s);
        refresh_regulatory(board,data,base,s,r)?;
        if s.channels==0{return Err("scan-no-common-regulatory-channels");}
        if p.aux_needed(){
            scan_report("aux-station-add",s);
            let reply=send_long(board,data,base,s,r,Command::AuxSta,&scan::aux_station(p))?;
            if reply.len!=4||hcmd::u32_at(&reply.bytes,0)&0xff!=1{return Err("scan-aux-station-rejected");}
        }
        scan_report("scan-configuration",s);
        send_long(board,data,base,s,r,Command::ScanConfig,&scan::config(p,nvm.tx,nvm.rx))?;
        scan_report("unassociated-mac-add",s);
        let mac=scan::mac_context(r.mac);send_long(board,data,base,s,r,Command::MacContext,&mac)?;
        s.configured=true;
    }
    // Refresh regulatory profile on EVERY scan, including subsequent scans.
    scan_report("regulatory-refresh",s);
    refresh_regulatory(board,data,base,s,r)?;
    if s.channels==0{return Err("scan-no-common-regulatory-channels");}
    s.uid=0; // one retained scan slot; prior completion or device stop required
    let mut request=[0;scan::MAX_SCAN_BODY];
    let len=scan::request(p,s.uid,s.channels,&mut request)?;
    s.cache=Cache::new();s.scan_complete=None;s.scan_active=true;s.scan_finished_at=0;
    scan_report("passive-request",s);
    send_long(board,data,base,s,r,Command::ScanRequest,&request[..len])?;
    scan_report("awaiting-scan-complete",s);
    let mut fault=None;let mut reply=Reply::new();
    let done=wait(5_000_000_000,||{
        if s.scan_complete.is_some(){return true;}
        if let Err(e)=drain(board,data,base,s,r,None,&mut reply){fault=Some(e);return true;}
        s.scan_complete.is_some()
    });
    if let Some(e)=fault{return Err(e);}
    if !done{return Err("passive-scan-completion-timeout");}
    if s.scan_complete!=Some(1){return Err("passive-scan-firmware-aborted");}
    // A location notification during passive scanning must be reflected in
    // the accepted profile before the next connection attempt.
    if s.pending_mcc.is_some(){refresh_regulatory(board,data,base,s,r)?;}
    s.scan_finished_at=now();
    scan_report("complete",s);
    Ok(())
}
/// Provision a selected, actually received BSSID. The channel profile is
/// refreshed before programming. A success is admission of an empty
/// management queue; legacy flag-one responses require a matched TX
/// completion. Neither path establishes authentication or association.
fn prepare_peer(l:&mut Live,r:&mut Report,b:scan::Bss)->Result<()>{
    let board=l.board;let base=l.base;let s=&mut l.session;let data=&mut l.data;
    let p=s.profile;let n=r.nvm.ok_or("peer-nvm-missing")?;
    r.peer=b.bssid;r.channel=b.channel;r.prep="regulatory-refresh";
    let reg=refresh_regulatory(board,data,base,s,r)?;
    if (n.passive_2g&reg.channels)&(1<<(b.channel-1))==0{return Err("peer-channel-no-longer-admitted");}
    r.prep="phy-add";
    let mut phy=[0;40];let len=peer::phy(p,b.channel,n.tx,n.rx,&mut phy)?;
    send_long(board,data,base,s,r,Command::Phy,&phy[..len])?;
    if p.rlc_version==2{
        r.prep="rx-chain-config";send_long(board,data,base,s,r,Command::Rlc,&peer::rlc(n.rx)?)?;
    }
    r.prep="binding-add";
    let mut binding=[0;28];let len=peer::binding(p,&mut binding);
    let reply=send_long(board,data,base,s,r,Command::Binding,&binding[..len])?;
    if !peer::binding_ok(&reply.bytes[..reply.len]){return Err("peer-binding-rejected");}
    r.prep="mac-select";
    let mut mac=scan::mac_context(r.mac);mac[4]=2;mac[24..30].copy_from_slice(&b.bssid);
    send_long(board,data,base,s,r,Command::MacContext,&mac)?;
    r.prep="station-add";
    let reply=send_long(board,data,base,s,r,Command::PeerSta,&peer::sta(b.bssid,p))?;
    if !peer::station_ok(&reply.bytes[..reply.len]){return Err("peer-station-rejected");}
    r.prep="management-queue-allocate";
    let layout=peer::DmaLayout::from_total(data.pages.len()).ok_or("peer-queue-pages-missing")?;
    let ring=layout.management;
    // Entire ring and byte-count table are zero; no queue write pointer
    // doorbell, TFD or packet is ever published by this preparation path.
    for page in ring..=layout.management_bc{data.write(page*PAGE,&ZERO_PAGE);}
    let tfd=base+(ring*PAGE)as u64;let bc=base+(layout.management_bc*PAGE)as u64;
    r.queue_response=None;let mut payload=[0;36];let (cmd,len)=peer::queue(p,tfd,bc,&mut payload)?;
    let reply=send_long(board,data,base,s,r,cmd,&payload[..len])?;
    let response=peer::QueueResponse::capture(&reply.bytes[..reply.len],15,if cmd==Command::QueueV3{3}else{0});
    r.queue_response=Some(response);r.management_response=Some(response);
    let (id,wr)=response.decode()?;
    r.queue=id;r.queue_wr=wr;r.management_completed=false;
    r.prep=if response.legacy_flag_one(){"management-queue-awaiting-tx-proof"}else{"management-queue-ready-unassociated"};
    Ok(())
}
/// One outstanding MPDU at a time. Reuse packet DMA only after matching
/// queue + scheduler consumer index; a timeout retires the whole session.
fn transmit(l:&mut Live,r:&mut Report,frame:&[u8],management:bool)->Result<()>{
    if !owns(l.board)||l.board.read(GP)&(1<<27)==0{return Err("tx-radio-unavailable");}
    dma_remap::ax200_identity_admission()?;
    if !l.session.tx_admitted{return Err("tx-station-not-admitted");}
    drain(l.board,&mut l.data,l.base,&mut l.session,r,None,&mut Reply::new())?;
    if management&&l.session.session_protection_requested&&l.session.protection_notice!=Some(conn::ProtectionNotice::Started){
        return Err("association-session-protection-not-running");
    }
    let layout=peer::DmaLayout::from_total(l.data.pages.len()).ok_or("tx-dma-layout-invalid")?;
    let (queue,wr,ring,bc_page)=if management{(r.queue,r.queue_wr,layout.management,layout.management_bc)}else{(r.data_q,r.data_wr,layout.data,layout.data_bc)};
    if queue==0{return Err("tx-queue-unavailable");}
    let n=r.nvm.ok_or("tx-nvm-unavailable")?;
    let b=l.session.cache.entries[..l.session.cache.count].iter().find(|b|b.bssid==r.peer).ok_or("tx-peer-unavailable")?;
    let rate=if b.rates[..b.rate_len as usize].iter().any(|v|v&127==2){
        if l.session.profile.tx_response>6{0}else{0x20a}
    }else if b.rates[..b.rate_len as usize].iter().any(|v|v&127==12){
        if l.session.profile.tx_response>6{0x100}else{0x0d}
    }else{return Err("tx-basic-rate-unsupported");};
    let antenna=1u32<<n.tx.trailing_zeros();let mut buf=[0;2048];
    let page=layout.payload;let slot=peer::ring_slot(wr,management);
    let (desc,bc)=conn::tx(frame,queue,slot as u16,rate|(antenna<<14),l.base+(page*PAGE)as u64,&mut buf)?;
    l.data.write(page*PAGE,&buf[..frame.len()+24]);
    l.data.write(ring*PAGE+slot*wire::TX_DESCRIPTOR_BYTES,&desc);
    l.data.write(bc_page*PAGE+slot*2,&bc.to_le_bytes());
    let next=(wr+1)&255;l.session.tx_wait=Some((queue,next));l.session.tx_done=None;
    fence(Ordering::Release);l.board.write(hcmd::CSR_TX_DOORBELL,u32::from(next)|(u32::from(queue)<<16));
    let mut fault=None;
    let done=wait(1_000_000_000,||{
        if let Err(e)=drain(l.board,&mut l.data,l.base,&mut l.session,r,None,&mut Reply::new()){fault=Some(e);return true;}
        l.session.tx_done.is_some()
    });
    if let Some(e)=fault{return Err(e);}
    if !done{return Err("tx-completion-timeout");}
    let status=l.session.tx_done.take().ok_or("tx-completion-missing")?;l.session.tx_wait=None;
    if management{r.queue_wr=next;}else{r.data_wr=next;}
    r.tx_count=r.tx_count.saturating_add(1);r.tx_status=status;
    // A matched scheduler completion alone is not proof of an ACK.
    if !matches!(status,1|2){return Err("tx-not-acknowledged");}
    if management{r.management_completed=true;r.prep="management-queue-ready-unassociated";}else{r.data_completed=true;if r.link=="associated-eapol-queue-awaiting-tx-proof"{r.link="associated-eapol-ready";}}
    Ok(())
}
fn wait_mgmt(l:&mut Live,r:&mut Report)->Result<u16>{
    let mut fault=None;let done=wait(1_500_000_000,||{
        if let Err(e)=drain(l.board,&mut l.data,l.base,&mut l.session,r,None,&mut Reply::new()){fault=Some(e);return true;}
        l.session.mgmt_reply.is_some()
    });
    if let Some(e)=fault{return Err(e);}
    if !done{return Err("ap-management-response-timeout");}
    l.session.mgmt_wait=0;l.session.mgmt_reply.take().ok_or("ap-response-missing")?
}
fn connect_peer(l:&mut Live,r:&mut Report,mut b:scan::Bss)->Result<()>{
    let p=l.session.profile;
    r.failure_at="none";r.link="association-api-admission";
    r.auth_accepted=false;r.ap_aid=0;r.assoc_mac_completed=false;r.assoc_sta_completed=false;r.assoc_queue_completed=false;
    if !matches!(p.tx_version,7|9)||!matches!(p.tx_response,6|7){return Err("association-tx-api-unsupported");}
    let protection=p.protection_api()?;
    // Refresh stale selections with a passive scan; never transmit to a
    // stale or changed BSSID/SSID based only on the prior UI selection.
    if l.session.scan_finished_at==0||now().saturating_sub(l.session.scan_finished_at)>30_000_000_000{
        if r.queue!=0{return Err("association-prepared-scan-stale");}
        r.link="association-passive-refresh";
        discover(l,r)?;
        let fresh=l.session.cache.entries[..l.session.cache.count].iter().find(|ap|ap.bssid==b.bssid&&ap.ssid==b.ssid&&ap.len==b.len&&ap.channel==b.channel)
            .copied().ok_or("association-peer-no-longer-visible")?;
        b=fresh;
    }
    if b.security!=3||!b.psk||b.rate_len==0||b.dtim==0{return Err("association-requires-wpa2-psk-ccmp-beacon");}
    let n=r.nvm.ok_or("association-nvm-missing")?;
    r.link="regulatory-tx-admission";
    r.reg_policy="checking";
    let reg=refresh_regulatory(l.board,&mut l.data,l.base,&mut l.session,r)?;
    r.reg_policy=scan::station_admit(reg,n.station_2g,b)?;
    r.link="association-peer-prepare";
    if r.queue==0{if let Err(e)=prepare_peer(l,r,b){r.failure_at=r.prep;r.prep=e;return Err(e);}}else if r.peer!=b.bssid{return Err("association-peer-mismatch");}
    // Preparation performs another MCC exchange; use the final firmware
    // profile for admission before requesting radio time.
    r.link="association-final-regulatory-refresh";
    let reg=refresh_regulatory(l.board,&mut l.data,l.base,&mut l.session,r)?;
    r.reg_policy=scan::station_admit(reg,n.station_2g,b)?;
    l.session.tx_admitted=true;
    match protection{
        scan::ProtectionApi::SessionV1=>{
            r.link="association-session-protection-command";r.protection_state="requested";
            l.session.session_protection_requested=true;l.session.protection_notice=None;
            send_long(l.board,&mut l.data,l.base,&mut l.session,r,Command::SessionProtection,&conn::session_protection())?;
            r.link="association-session-protection-start";
            let mut fault=None;
            let done=wait(800_000_000,||{
                if l.session.protection_notice.is_some(){return true;}
                if let Err(e)=drain(l.board,&mut l.data,l.base,&mut l.session,r,None,&mut Reply::new()){fault=Some(e);return true;}
                l.session.protection_notice.is_some()
            });
            if let Some(e)=fault{return Err(e);}
            if !done||l.session.protection_notice!=Some(conn::ProtectionNotice::Started){
                return Err("association-session-protection-not-granted");
            }
        }
        scan::ProtectionApi::LegacyTimeEvent=>{
            r.link="association-legacy-time-event";r.protection_state="legacy-requested";
            l.session.te=None;
            let reply=send_long(l.board,&mut l.data,l.base,&mut l.session,r,Command::TimeEvent,&conn::time_event())?;
            if reply.len!=16||hcmd::u32_at(&reply.bytes,0)&1==0{return Err("association-time-event-rejected");}
            let uid=hcmd::u32_at(&reply.bytes,8);
            let mut fault=None;
            let done=wait(800_000_000,||{
                if let Err(e)=drain(l.board,&mut l.data,l.base,&mut l.session,r,None,&mut Reply::new()){fault=Some(e);return true;}
                l.session.te.is_some_and(|(id,act,status)|id==uid&&act&1!=0&&status!=0)
            });
            if let Some(e)=fault{return Err(e);}
            if !done{return Err("association-radio-time-not-granted");}
            r.protection_started=true;r.protection_state="legacy-started";
        }
    }
    r.link="open-system-authentication";l.session.mgmt_wait=1;l.session.mgmt_reply=None;
    let auth=conn::auth(r.mac,r.peer,1);transmit(l,r,&auth,true)?;wait_mgmt(l,r)?;r.auth_accepted=true;
    r.link="association-request";l.session.mgmt_wait=2;l.session.mgmt_reply=None;l.session.beacon=None;l.session.capture=true;
    let mut frame=[0;128];let len=conn::assoc(r.mac,b,2,&mut frame)?;
    transmit(l,r,&frame[..len],true)?;let aid=wait_mgmt(l,r)?;r.ap_aid=aid;
    r.link="associated-dtim-beacon";
    // Use a fresh, actually received DTIM beacon to seed the associated MAC.
    let mut fault=None;
    let done=wait(1_000_000_000,||{
        if let Err(e)=drain(l.board,&mut l.data,l.base,&mut l.session,r,None,&mut Reply::new()){fault=Some(e);return true;}
        l.session.beacon.is_some()
    });
    if let Some(e)=fault{return Err(e);}
    if !done{return Err("associated-dtim-beacon-timeout");}
    let fresh=l.session.beacon.ok_or("associated-beacon-missing")?;
    let mut mac=scan::mac_context(r.mac);mac[4]=2;mac[24..30].copy_from_slice(&r.peer);
    let delta=u32::from(fresh.dtim_count)*u32::from(fresh.beacon_int)*1024;
    mac[100..104].copy_from_slice(&1u32.to_le_bytes());
    mac[104..108].copy_from_slice(&fresh.gp2.wrapping_add(delta).to_le_bytes());
    mac[108..116].copy_from_slice(&fresh.tsf.wrapping_add(u64::from(delta)).to_le_bytes());
    mac[116..120].copy_from_slice(&u32::from(fresh.beacon_int).to_le_bytes());
    mac[124..128].copy_from_slice(&(u32::from(fresh.dtim)*u32::from(fresh.beacon_int)).to_le_bytes());
    mac[136..140].copy_from_slice(&u32::from(aid).to_le_bytes());mac[140..144].copy_from_slice(&fresh.gp2.to_le_bytes());
    r.link="associated-mac-config";
    send_long(l.board,&mut l.data,l.base,&mut l.session,r,Command::MacContext,&mac)?;
    r.assoc_mac_completed=true;
    r.link="associated-station-update";
    let station=peer::sta_associated(p)?;
    let reply=send_long(l.board,&mut l.data,l.base,&mut l.session,r,Command::PeerSta,&station)?;
    if !peer::station_ok(&reply.bytes[..reply.len]){return Err("associated-station-rejected");}
    r.assoc_sta_completed=true;
    r.link="associated-data-queue-allocate";
    let layout=peer::DmaLayout::from_total(l.data.pages.len()).ok_or("associated-dma-layout-invalid")?;
    let ring=layout.data;let tfd=l.base+(ring*PAGE)as u64;let bc=l.base+(layout.data_bc*PAGE)as u64;
    for i in ring..=layout.data_bc{l.data.write(i*PAGE,&ZERO_PAGE);}
    r.queue_response=None;let mut payload=[0;36];let (cmd,len)=peer::queue_tid(p,tfd,bc,0,&mut payload)?;
    let reply=send_long(l.board,&mut l.data,l.base,&mut l.session,r,cmd,&payload[..len])?;
    let response=peer::QueueResponse::capture(&reply.bytes[..reply.len],0,if cmd==Command::QueueV3{3}else{0});
    r.queue_response=Some(response);
    let (q,wr)=response.decode()?;
    if q==r.queue{return Err("associated-data-queue-conflict");}
    r.assoc_queue_completed=true;
    r.aid=aid;r.data_q=q;r.data_wr=wr;r.data_completed=false;
    r.link=if response.legacy_flag_one(){"associated-eapol-queue-awaiting-tx-proof"}else{"associated-eapol-ready"};
    Ok(())
}
pub(crate) fn association_ready()->bool{let r=REPORT.lock();r.live&&r.aid!=0&&r.data_q!=0}
/// Called only through the capability-checked DMA service. On error retire
/// the entire session or pin it if ownership/quiescence cannot be proved.
pub(crate) fn control_live(mode:u8,selector:u64)->(bool,usize){
    let stop=mode==3;
    let _serial=RUN.lock();
    let active={LIVE.lock().take()};
    let Some(mut l)=active else{return(false,0);};
    let mut r=*REPORT.lock();
    let owned=owns(l.board);
    let mut selected=None;
    if matches!(mode,6|7)&&owned{
        let bytes=selector.to_be_bytes();
        let bssid:[u8;6]=bytes[2..].try_into().unwrap();
        let preflight=peer::admit(l.session.profile).and_then(|()|{
            if r.aid!=0||mode==6&&r.queue!=0{return Err("peer-already-prepared-disable-first");}
            if l.board.read(GP)&(1<<27)==0{return Err("peer-rfkill-active");}
            if l.session.scan_complete!=Some(1)||!l.session.configured{return Err("peer-completed-scan-required");}
            l.session.cache.entries[..l.session.cache.count].iter().find(|b|b.bssid==bssid&&b.len!=0)
                .copied().ok_or("peer-bssid-not-in-scan")
        });
        match preflight{
            Ok(b)=>selected=Some(b),
            Err(e)=>{if r.queue==0{r.prep=e;}if mode==7{r.link=e;}*REPORT.lock()=r;*LIVE.lock()=Some(l);return(false,0);}
        }
    }
    if mode==5&&owned{
        if r.queue!=0{*LIVE.lock()=Some(l);return(false,0);}
        let preflight=l.session.profile.admit().and_then(|()|{
            if l.board.read(GP)&(1<<27)==0{Err("scan-rfkill-active")}
            else if r.nvm.is_none_or(|n|!n.lar||n.sku&1==0||n.passive_2g==0){Err("scan-nvm-2g-lar-required")}
            else{Ok(())}
        });
        if let Err(e)=preflight{scan_report(e,&l.session);*LIVE.lock()=Some(l);return(false,0);}
    }
    let result=if !owned{Err("pci-command-owner-changed")}
        else if stop{Ok(())}
        else if mode==5{dma_remap::ax200_identity_admission().and_then(|()|discover(&mut l,&mut r))}
        else if mode==7{dma_remap::ax200_identity_admission().and_then(|()|connect_peer(&mut l,&mut r,selected.ok_or("peer-selection-invalid")?))}
        else if mode==6{dma_remap::ax200_identity_admission().and_then(|()|prepare_peer(&mut l,&mut r,selected.ok_or("peer-selection-invalid")?))}
        else{dma_remap::ax200_identity_admission().and_then(|()|drain(l.board,&mut l.data,l.base,&mut l.session,&mut r,None,&mut Reply::new()))};
    if !stop&&result.is_ok(){
        *REPORT.lock()=r;*LIVE.lock()=Some(l);return(true,0);
    }
    if result.is_err(){
        if r.failure_at=="none"||mode!=7{r.failure_at=match mode{7=>r.link,6=>r.prep,5=>"scan",_=>"poll"};}
        if owned&&owns(l.board){r.gp=l.board.read(GP);r.reset=l.board.read(RESET);}
    }
    if mode==5{scan_report(result.err().unwrap_or("scan-stopped"),&l.session);}
    if mode==6{r.prep=result.err().unwrap_or("peer-stopped");}
    if mode==7{
        r.link=result.err().unwrap_or("association-stopped");
        // These are host policy refusals before peer initialization or TX,
        // not transport faults. Preserve passive scan/diagnostic access.
        if owned&&r.queue==0&&matches!(r.link,
            "association-nvm-station-channel-denied"|"association-mcc-station-channel-denied"|
            "association-mcc-active-channel-denied"|"association-infrastructure-beacon-required"|
            "association-channel-outside-2g"|"association-requires-wpa2-psk-ccmp-beacon"|
            "association-tx-api-unsupported"|"association-session-protection-api-unsupported"|"association-time-event-api-unsupported"|"association-peer-no-longer-visible"){
            r.reg_policy="station-denied";*REPORT.lock()=r;*LIVE.lock()=Some(l);return(false,0);
        }
    }
    r.aid=0;r.data_q=0;r.data_wr=0;
    if r.queue!=0{r.queue=0;r.queue_wr=0;r.prep="peer-session-stopped";}
    r.live=false;
    r.quarantined=!owned||!owns(l.board)||!stop_dma(l.board);
    let pinned=if r.quarantined{let n=l.data.pages.len();core::mem::forget(l.data);n}else{0};
    r.stage=if pinned!=0{"dma-stop-unconfirmed-quarantined"}else{result.err().unwrap_or("initialized-device-stopped")};
    *REPORT.lock()=r;(stop&&result.is_ok()&&pinned==0,pinned)
}

/// Root/capability-checked path, limited to the associated BSSID. Returns
/// 0 on a bounded empty receive poll. Never forwards arbitrary host commands.
pub(crate) fn link_io(tx:Option<&[u8]>,rx:Option<&mut[u8]>)->(Result<usize>,usize){
    let _serial=RUN.lock();
    let active={LIVE.lock().take()};
    let Some(mut l)=active else{return(Err("link-not-running"),0);};
    let mut r=*REPORT.lock();
    if r.aid==0||r.data_q==0{*LIVE.lock()=Some(l);return(Err("link-not-associated"),0);}
    if let Some(f)=tx{if !conn::data_tx(f,r.mac,r.peer){*LIVE.lock()=Some(l);return(Err("link-frame-invalid"),0);}}
    let result=(||{
        if !owns(l.board){return Err("link-owner-changed");}
        dma_remap::ax200_identity_admission()?;
        if let Some(f)=tx{transmit(&mut l,&mut r,f,false)?;return Ok(f.len());}
        drain(l.board,&mut l.data,l.base,&mut l.session,&mut r,None,&mut Reply::new())?;
        if l.session.inbox.is_empty(){return Ok(0);}
        let f=l.session.inbox.remove(0);let out=rx.ok_or("link-output-missing")?;
        if f.len()>out.len(){return Err("link-output-too-short");}
        out[..f.len()].copy_from_slice(&f);Ok(f.len())
    })();
    if result.is_ok(){*REPORT.lock()=r;*LIVE.lock()=Some(l);return(result,0);}
    r.failure_at=r.link;r.link=result.err().unwrap_or("link-failed");r.aid=0;r.data_q=0;r.live=false;
    r.quarantined=!owns(l.board)||!stop_dma(l.board);
    let pinned=if r.quarantined{let n=l.data.pages.len();core::mem::forget(l.data);n}else{0};
    *REPORT.lock()=r;(result,pinned)
}
