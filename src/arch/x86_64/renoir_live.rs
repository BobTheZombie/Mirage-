//! Renoir local-VRAM PSP and SDMA0 graphics queue. The only DMA endpoints
//! are the boot-reserved arena and the already authorized GOP framebuffer.
//! No system RAM DMA, IOMMU reprogramming, arbitrary packets, or modeset.
//! Register and packet layouts: docs/AMDGPU-STAGE3.md.
use super::{hw,psp_ring,paging,read,Extent,MmioRegion,RingMemory,RingPort,STATE};
use core::{fmt::Write,sync::atomic::{AtomicBool,AtomicU64,Ordering}};

pub(super) const TMR_BYTES:u64=4*1024*1024;
const PSP_RING:u64=0;
const PSP_CMD:u64=4096;
const PSP_FENCE:u64=8192;
const SDMA_RING:u64=12288;
const SDMA_FENCE:u64=16384;
const TEST_DST:u64=20480;
const FW:u64=65536;
const FW_MAX:usize=1024*1024;
const STAGE:u64=2*1024*1024;
const STAGE_BYTES:usize=1024*1024;
const WORDS:u64=1024;
const HALT:u32=0x2a;
const RB:u32=0x80;
const RPTR:u32=0x83;
const WPTR:u32=0x85;
static READY:AtomicBool=AtomicBool::new(false);
static COPIES:AtomicU64=AtomicU64::new(0);
static PRESENTS:AtomicU64=AtomicU64::new(0);
static BYTES:AtomicU64=AtomicU64::new(0);

pub(super) struct Device {
    mem:RingMemory, tmr_mc:u64, tmr_phys:u64, regs:MmioRegion,
    psp:MmioRegion, sdma:MmioRegion, fb:Extent, fb_mc:u64,
    phase:&'static str, error:Option<hw::Error>, psp_status:u32, psp_response:u32, psp_fence:u32,
    psp_seq:u32, seq:u32, wptr:u64, authenticated:bool, started:bool,
}
impl Device {
    pub(super) fn new(mem:RingMemory,tmr_mc:u64,tmr_phys:u64,regs:MmioRegion,
        psp:MmioRegion,sdma:MmioRegion,fb:Extent,fb_mc:u64)->Self{
        Self{mem,tmr_mc,tmr_phys,regs,psp,sdma,fb,fb_mc,phase:"arena-owned",error:None,
            psp_status:0,psp_response:u32::MAX,psp_fence:0,psp_seq:0,
            seq:0,wptr:0,authenticated:false,started:false}
    }
    fn gpu(&self,off:u64)->u64{self.mem.mc+off}
    fn store(&self,off:u64,value:u32){unsafe{
        core::ptr::write_volatile((self.mem.virt+off)as *mut u32,value.to_le());
    }}
    fn load(&self,off:u64)->u32{u32::from_le(unsafe{
        core::ptr::read_volatile((self.mem.virt+off)as *const u32)
    })}
    fn flush(&self,off:u64,bytes:usize){
        unsafe{
            let line=self.mem.flush_line;
            if line!=0{
                let start=off&!((line as u64)-1);
                for at in (start..off+bytes as u64).step_by(line){
                    core::arch::asm!("clflush [{}]",in(reg)self.mem.virt+at,options(nostack,preserves_flags));
                }
            }
            core::arch::asm!("mfence",options(nostack,preserves_flags));
        }
    }
    fn clear(&self,off:u64,bytes:usize){
        for i in (0..bytes as u64).step_by(4){self.store(off+i,0);}
        self.flush(off,bytes);
    }
    fn psp_write(&self,r:u32,v:u32){
        let port=RingPort{read:self.regs,write:self.psp};
        port.write_register(r,v);
    }
    fn read_sdma(&self,r:u32)->u32{read(self.regs,hw::SDMA0+r)}
    fn write_sdma(&self,r:u32,value:u32){
        let origin=(u64::from(hw::SDMA0)*4)&!4095;
        let off=u64::from(hw::SDMA0+r)*4-origin;
        assert!(off+4<=self.sdma.len as u64);
        unsafe{core::ptr::write_volatile((self.sdma.virt.0+off)as *mut u32,value.to_le());}
    }
    fn update_sdma(&self,r:u32,mask:u32,value:u32)->Result<(),hw::Error>{
        let old=self.read_sdma(r);
        if old==u32::MAX{return Err(hw::Error::Unavailable);}
        self.write_sdma(r,(old&!mask)|(value&mask));
        if self.read_sdma(r)&mask!=value&mask{return Err(hw::Error::Inconsistent);}
        Ok(())
    }
    fn mailbox(&mut self,cmd:u32)->Result<(),hw::Error>{
        let prior=read(self.regs,hw::PSP_STATUS);
        if prior==u32::MAX||prior&hw::PSP_READY==0{return Err(hw::Error::Busy);}
        self.psp_write(hw::PSP_STATUS,cmd);
        let mut saw_busy=false;
        let ok=wait(2000,||{
            self.psp_status=read(self.regs,hw::PSP_STATUS);
            if self.psp_status==u32::MAX{return true;}
            if self.psp_status&hw::PSP_READY==0{saw_busy=true;return false;}
            saw_busy||self.psp_status!=prior
        });
        if !ok{return Err(hw::Error::Timeout);}
        if self.psp_status==u32::MAX{return Err(hw::Error::Unavailable);}
        if self.psp_status&0xffff!=0{return Err(hw::Error::Rejected(self.psp_status as u16));}
        // PSP v12 acknowledges via READY + zero result; some revisions
        // return just READY rather than echoing the control opcode.
        let echo=self.psp_status&0x7fff0000;
        if echo!=0&&echo!=cmd{return Err(hw::Error::Inconsistent);}
        Ok(())
    }
    fn create_psp(&mut self)->Result<(),hw::Error>{
        self.phase="psp-ring-create";
        let initial=read(self.regs,hw::PSP_STATUS);
        hw::psp_admission(read(self.regs,hw::PSP_SOL),initial,
            [read(self.regs,hw::PSP_RING_LO),read(self.regs,hw::PSP_RING_HI),read(self.regs,hw::PSP_RING_SIZE)])?;
        if initial!=(hw::PSP_READY|hw::PSP_CAN_INIT_RINGS){return Err(hw::Error::Busy);}
        self.clear(PSP_RING,4096);
        let addr=self.gpu(PSP_RING);
        self.psp_write(hw::PSP_RING_LO,addr as u32);
        self.psp_write(hw::PSP_RING_HI,(addr>>32)as u32);
        self.psp_write(hw::PSP_RING_SIZE,4096);
        if [read(self.regs,hw::PSP_RING_LO),read(self.regs,hw::PSP_RING_HI),read(self.regs,hw::PSP_RING_SIZE)]
            !=[addr as u32,(addr>>32)as u32,4096]{return Err(hw::Error::Inconsistent);}
        self.mailbox(psp_ring::INIT_GPCOM)?;
        if read(self.regs,psp_ring::GPCOM_WPTR)!=0{return Err(hw::Error::Busy);}
        Ok(())
    }
    fn psp_command(&mut self,id:u32,payload:&[u32])->Result<(),hw::Error>{
        if payload.len()>32{return Err(hw::Error::Range);}
        let ptr=read(self.regs,psp_ring::GPCOM_WPTR);
        if ptr>=1024||ptr%16!=0{return Err(hw::Error::Inconsistent);}
        self.clear(PSP_CMD,4096);
        self.store(PSP_CMD,1024);
        self.store(PSP_CMD+4,1);
        self.store(PSP_CMD+8,id);
        for (i,v) in payload.iter().enumerate(){self.store(PSP_CMD+28+i as u64*4,*v);}
        // The in-place response is zero-initialized as required by GPCOM.
        self.flush(PSP_CMD,1024);
        self.psp_seq=self.psp_seq.checked_add(1).ok_or(hw::Error::Range)?;
        self.store(PSP_FENCE,0);
        self.flush(PSP_FENCE,4);
        let frame=PSP_RING+u64::from(ptr)*4;
        let cmd=self.gpu(PSP_CMD);let fence=self.gpu(PSP_FENCE);
        // GPCOM uses an inline response, no separate RBI response buffer.
        let words=[cmd as u32,(cmd>>32)as u32,0,fence as u32,(fence>>32)as u32,self.psp_seq,0,0,0,0,0,0,0,0,0,0];
        for (i,v) in words.into_iter().enumerate(){self.store(frame+i as u64*4,v);}
        self.flush(frame,64);
        self.psp_write(psp_ring::GPCOM_WPTR,(ptr+16)%1024);
        let ok=wait(3000,||{
            self.flush(PSP_FENCE,4);
            self.psp_fence=self.load(PSP_FENCE);
            self.psp_fence==self.psp_seq
        });
        if !ok{return Err(hw::Error::Timeout);}
        self.flush(PSP_CMD+864,4);
        self.psp_response=self.load(PSP_CMD+864);
        if self.psp_response!=0{return Err(hw::Error::Rejected(self.psp_response as u16));}
        Ok(())
    }
    fn load_firmware(&mut self,fw:&[u8])->Result<(),hw::Error>{
        if fw.is_empty()||fw.len()>FW_MAX||fw.len()%4!=0{return Err(hw::Error::Range);}
        self.create_psp()?;
        self.phase="psp-setup-tmr";
        let m=self.tmr_mc;let p=self.tmr_phys;
        self.psp_command(5,&[m as u32,(m>>32)as u32,TMR_BYTES as u32,2,p as u32,(p>>32)as u32])?;
        // Only the PSP authenticates IP firmware. The CPU never writes the
        // microcode registers or disables PSP security.
        self.phase="psp-load-sdma0";
        for (i,b) in fw.chunks_exact(4).enumerate(){
            self.store(FW+i as u64*4,u32::from_le_bytes(b.try_into().unwrap()));
        }
        self.flush(FW,fw.len());
        let addr=self.gpu(FW);
        self.psp_command(6,&[addr as u32,(addr>>32)as u32,fw.len()as u32,9])?;
        self.authenticated=true;
        self.phase="psp-ring-retire";
        self.mailbox(psp_ring::DESTROY)?;
        Ok(())
    }
    fn start_sdma(&mut self)->Result<(),hw::Error>{
        self.phase="sdma-configure";
        if !self.authenticated||self.read_sdma(HALT)==u32::MAX||self.read_sdma(HALT)&1!=1{return Err(hw::Error::Busy);}
        // Do not adopt a live queue or a nonzero VMID. Only VMID0 physical
        // local-VRAM transactions are submitted; no page-table ownership.
        for r in [RB,0xe0,0x140,0x1a0]{
            let v=self.read_sdma(r);
            if v==u32::MAX||v&1!=0{return Err(hw::Error::Busy);}
        }
        self.clear(SDMA_RING,4096);
        self.clear(SDMA_FENCE,4096);
        // No doorbell, IB, polling shadow or trap IRQ. Synchronous MMIO
        // WPTR publication and device fence+RPTR are independent of IH.
        self.update_sdma(0x92,0x10000000,0)?;
        self.update_sdma(0x87,0x7,0)?;
        self.update_sdma(0x8a,1,0)?;
        self.update_sdma(0x1c,0x1f,2)?;
        self.write_sdma(0x21,0);
        self.update_sdma(RB,0x0f00327f,10<<1)?;
        let addr=self.gpu(SDMA_RING);
        self.write_sdma(0x81,(addr>>8)as u32);
        self.write_sdma(0x82,(addr>>40)as u32);
        self.write_sdma(RPTR,0);
        self.write_sdma(RPTR+1,0);
        self.write_sdma(0xb5,1);
        self.write_sdma(WPTR,0);
        self.write_sdma(WPTR+1,0);
        self.write_sdma(0xb5,0);
        if self.read_sdma(0x81)!=(addr>>8)as u32||self.read_sdma(0x82)!=(addr>>40)as u32||
            self.read_sdma(RPTR)!=0||self.read_sdma(WPTR)!=0{return Err(hw::Error::Inconsistent);}
        self.started=true;
        self.update_sdma(RB,1,1)?;
        self.update_sdma(HALT,1,0)?;
        Ok(())
    }
    fn emit(&mut self,words:&[u32]){
        for &v in words{
            self.store(SDMA_RING+(self.wptr%WORDS)*4,v);
            self.wptr+=1;
        }
    }
    fn emit_copy(&mut self,src:u64,dst:u64,bytes:u32){
        // This private routine only receives validated local ranges.
        self.emit(&[1,bytes-1,0,src as u32,(src>>32)as u32,dst as u32,(dst>>32)as u32]);
    }
    fn finish_batch(&mut self,ms:u64)->Result<(),hw::Error>{
        self.seq=self.seq.checked_add(1).ok_or(hw::Error::Range)?;
        let addr=self.gpu(SDMA_FENCE);
        self.emit(&[5,addr as u32,(addr>>32)as u32,self.seq]);
        while self.wptr%16!=0{self.emit(&[0]);}
        self.flush(SDMA_RING,4096);
        let ptr=self.wptr*4;
        self.write_sdma(WPTR,ptr as u32);
        self.write_sdma(WPTR+1,(ptr>>32)as u32);
        if !wait(ms,||{
            self.flush(SDMA_FENCE,4);
            let lo=self.read_sdma(RPTR);
            let hi=self.read_sdma(RPTR+1);
            let exact=lo==ptr as u32&&hi==(ptr>>32)as u32;
            let wrapped=hi==0&&u64::from(lo)<WORDS*4&&u64::from(lo)==ptr%(WORDS*4);
            self.load(SDMA_FENCE)==self.seq&&(exact||wrapped)
        }){return Err(hw::Error::Timeout);}
        COPIES.fetch_add(1,Ordering::Relaxed);
        Ok(())
    }
    fn copy_test(&mut self)->Result<(),hw::Error>{
        self.phase="sdma-copy-proof";
        for i in 0..1024u64 {
            let bytes=core::array::from_fn(|j|hw::pattern(i as usize*4+j));
            self.store(STAGE+i*4,u32::from_le_bytes(bytes));
            self.store(TEST_DST+i*4,0);
        }
        self.flush(STAGE,4096);self.flush(TEST_DST,4096);
        self.emit_copy(self.gpu(STAGE),self.gpu(TEST_DST),4096);
        self.finish_batch(1000)?;
        self.flush(TEST_DST,4096);
        for i in 0..1024u64{
            let expected=u32::from_le_bytes(core::array::from_fn(|j|hw::pattern(i as usize*4+j)));
            if self.load(TEST_DST+i*4)!=expected{return Err(hw::Error::Inconsistent);}
        }
        Ok(())
    }
    fn halt(&mut self){
        READY.store(false,Ordering::Release);
        if self.started{
            let _=self.update_sdma(RB,1,0);
            let _=self.update_sdma(HALT,1,1);
        }
        // The entire arena remains reserved even after a timeout.
    }
    fn blit(&mut self,x:usize,y:usize,w:usize,h:usize,pitch:usize,pixels:&[u8],
        encode:impl Fn([u8;4])->u32)->Result<(),hw::Error>{
        let row=w.checked_mul(4).ok_or(hw::Error::Range)?;
        let len=row.checked_mul(h).ok_or(hw::Error::Range)?;
        let xbytes=x.checked_mul(4).ok_or(hw::Error::Range)?;
        if self.seq>u32::MAX-((h.saturating_add(127)/128) as u32)||len==0||len>STAGE_BYTES||pixels.len()!=len||xbytes.checked_add(row).is_none_or(|v|v>pitch)
            ||(y.checked_add(h-1).and_then(|v|v.checked_mul(pitch)).and_then(|v|v.checked_add(xbytes+row))).is_none_or(|v|v as u64>self.fb.bytes){
            return Err(hw::Error::Range);
        }
        for (i,b) in pixels.chunks_exact(4).enumerate(){
            self.store(STAGE+i as u64*4,encode(b.try_into().unwrap()));
        }
        self.flush(STAGE,len);
        // At most 128 linear copies + 4 fence words + 15 NOPs per batch.
        // This fits one ring, and nothing is reused before hardware retires.
        for first in (0..h).step_by(128){
            for yy in first..(first+128).min(h){
                let src=self.gpu(STAGE)+((yy*row)as u64);
                let dst=self.fb_mc+((y+yy)*pitch+xbytes)as u64;
                self.emit_copy(src,dst,row as u32);
            }
            self.finish_batch(100)?;
        }
        PRESENTS.fetch_add(1,Ordering::Relaxed);
        BYTES.fetch_add(len as u64,Ordering::Relaxed);
        Ok(())
    }
    pub(super) fn diagnostics(&self,out:&mut impl Write)->core::fmt::Result{
        writeln!(out,"amdgpu_live_stage: {}\namdgpu_live_error: {:?}\namdgpu_psp_mailbox_status: {:#x}\namdgpu_psp_command_status: {:#x}\namdgpu_psp_fence: {}\namdgpu_sdma_firmware_authenticated: {}\namdgpu_firmware_upload: {}\namdgpu_sdma_polled_ready: {}\namdgpu_sdma_live_halt: {:#x}\namdgpu_sdma_live_rb: {:#x}\namdgpu_sdma_live_rptr: {:#x}\namdgpu_sdma_live_wptr: {:#x}\namdgpu_sdma_present_count: {}\namdgpu_sdma_present_bytes: {}",
            self.phase,self.error,self.psp_status,self.psp_response,self.psp_fence,self.authenticated,
            if self.authenticated{"sdma0-psp-accepted"}else{"not-completed"},READY.load(Ordering::Acquire),self.read_sdma(HALT),self.read_sdma(RB),self.read_sdma(RPTR),self.read_sdma(WPTR),
            PRESENTS.load(Ordering::Relaxed),BYTES.load(Ordering::Relaxed))
    }
}
/// Bound by elapsed TSC when calibrated and a hard iteration budget even
/// if the clock is unavailable. No unbounded waits under the device lock.
fn wait(ms:u64,mut done:impl FnMut()->bool)->bool{
    let hz=super::super::clock::tsc_frequency();
    let start=super::super::clock::read_tsc();
    let ticks=hz.saturating_mul(ms)/1000;
    for _ in 0..10_000_000{
        if done(){return true;}
        if ticks!=0&&super::super::clock::read_tsc().wrapping_sub(start)>=ticks{return false;}
        core::hint::spin_loop();
    }
    false
}
pub(crate) fn accelerate(fw:&[u8])->Result<u64,hw::Error>{
    if READY.load(Ordering::Acquire){return Ok(1);}
    // Same once-per-boot guard as the previous standalone ring test.
    let need_query={let s=STATE.lock();!s.query_attempt};
    if need_query {super::query()?;}
    let mut s=STATE.lock();
    if s.ring_attempt||s.query_result!=Some(Ok(hw::PSP_READY|hw::PSP_CAN_INIT_RINGS)){
        return Err(hw::Error::Busy);
    }
    let (Some(regs),Some(mc),Some(uma))=(s.mapping,s.mc,s.uma)else{return Err(hw::Error::Unavailable);};
    if !super::local_path_idle(regs,mc,uma){return Err(hw::Error::Busy);}
    if s.live.is_none(){return Err(hw::Error::Unavailable);}
    s.ring_attempt=true;
    let d=s.live.as_mut().ok_or(hw::Error::Unavailable)?;
    let result=d.load_firmware(fw).and_then(|_|d.start_sdma()).and_then(|_|d.copy_test());
    match result{
        Ok(())=>{d.phase="sdma-copy-verified";READY.store(true,Ordering::Release);Ok(1)}
        Err(e)=>{d.error=Some(e);d.halt();Err(e)}
    }
}
/// Only the existing foreground-console lease may reach this path.
/// None = CPU fallback, Some(true) = hardware completion, Some(false) =
/// hardware failure (the caller must not report a successful present).
pub(crate) fn present(base:u64,x:usize,y:usize,w:usize,h:usize,pitch:usize,pixels:&[u8],
    encode:impl Fn([u8;4])->u32)->Option<bool>{
    if !READY.load(Ordering::Acquire){return None;}
    let mut s=STATE.try_lock()?;
    let d=s.live.as_mut()?;
    if paging::kernel_mapped_phys(base)!=Some(d.fb.base){return None;}
    match d.blit(x,y,w,h,pitch,pixels,encode){
        Ok(())=>Some(true),
        Err(hw::Error::Range)=>None,
        Err(e)=>{d.phase="sdma-present-fault";d.error=Some(e);d.halt();Some(false)}
    }
}
pub(crate) fn acceleration_stats()->(bool,u64,u64){
    (READY.load(Ordering::Acquire),COPIES.load(Ordering::Relaxed),PRESENTS.load(Ordering::Relaxed))
}
