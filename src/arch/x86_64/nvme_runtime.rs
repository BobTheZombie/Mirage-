//! Runtime-only NVMe lane ownership. The boot controller is never used for
//! I/O after publication. Each lane owns its SQ, CQ, CID and pinned DMA page.
//! No controller-wide lock is held across submission, polling or data copy.
use super::*;
use core::sync::atomic::{AtomicBool,AtomicUsize};
use crate::kernel::sync::SpinLockGuard;

#[derive(Clone,Copy)]
struct Config{mmio:u64,stride:usize,depth:u16,ns:Namespace,count:usize}
struct Lane{queue:Queue,data:Dma,second:Option<Dma>,cid:u16}
static CONFIG:SpinLock<Option<Config>>=SpinLock::new(None);
static LANES:[SpinLock<Option<Lane>>;MAX_IO_QUEUES]=[const{SpinLock::new(None)};MAX_IO_QUEUES];
static FAILED:AtomicBool=AtomicBool::new(false);
static GATE:AtomicUsize=AtomicUsize::new(0);
static WRITER:SpinLock<()>=SpinLock::new(());
const EXCLUSIVE:usize=1usize<<(usize::BITS-1);

struct Reader;
impl Reader{
    fn acquire()->Option<Self>{
        loop{
            if FAILED.load(Ordering::Acquire){return None;}
            let n=GATE.load(Ordering::Acquire);
            if n<EXCLUSIVE-1 && GATE.compare_exchange_weak(n,n+1,Ordering::AcqRel,Ordering::Relaxed).is_ok(){return Some(Self);}
            core::hint::spin_loop();
        }
    }
}
impl Drop for Reader{fn drop(&mut self){GATE.fetch_sub(1,Ordering::Release);}}
struct Exclusive{_guard:SpinLockGuard<'static,()>}
impl Exclusive{
    fn acquire()->Self{
        let guard=WRITER.lock();
        GATE.fetch_or(EXCLUSIVE,Ordering::AcqRel);
        while GATE.load(Ordering::Acquire)!=EXCLUSIVE{core::hint::spin_loop();}
        Self{_guard:guard}
    }
}
impl Drop for Exclusive{fn drop(&mut self){GATE.store(0,Ordering::Release);}}

pub(super) fn publish(c:&Controller){
    // Initialization owns DEVICE and has completed all commands.
    // No queue or DMA page is ever reused by the bootstrap transport.
    for i in 0..c.queue_count{
        let (queue,data)=if i==0{(c.io,c.data)}else{
            let lane=c.extra[i-1].as_ref().unwrap();(lane.queue,lane.data)
        };
        *LANES[i].lock()=Some(Lane{queue,data,second:c.runtime_extra[i],cid:c.cid});
    }
    *CONFIG.lock()=Some(Config{mmio:c.mmio,stride:c.stride,depth:c.depth,ns:c.namespace,count:c.queue_count});
}
pub(super) fn namespace()->Option<Namespace>{
    if FAILED.load(Ordering::Acquire){return None;}
    CONFIG.lock().as_ref().map(|c|c.ns)
}
fn fail()->&'static str{
    FAILED.store(true,Ordering::Release);
    "NVMe runtime completion/ownership fault"
}
fn quiesce_if_failed(){
    if !FAILED.load(Ordering::Acquire){return;}
    // Wait for all lane owners to leave before disabling bus mastering.
    // Pinned DMA pages remain reserved even if controller shutdown fails.
    let _exclusive=Exclusive::acquire();
    let mut state=DEVICE.lock();
    if let Some(c)=state.as_mut(){if !c.failed{
        unsafe{c.quiesce();}
        crate::kprintln!("[NVMe] runtime I/O fault; controller offline");
    }}
}

fn decode_completion(last:u32,sq:u32,phase:bool,cid:u16,qid:u16)->Result<Option<bool>>{
    if ((last>>16)&1!=0)!=phase{return Ok(None);}
    if last as u16!=cid || (sq>>16) as u16!=qid{return Err("NVMe completion identity mismatch");}
    Ok(Some((last>>17)&0x7ff==0))
}
impl Lane{
    unsafe fn submit(&mut self,c:Config,qid:u16,mut cmd:[u32;16])->Result<()>{
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        let q=&mut self.queue;
        if q.pending.is_some(){return Err(fail());}
        let cid=self.cid;self.cid=self.cid.wrapping_add(1);
        cmd[0]|=(cid as u32)<<16;
        let sq=(q.sq.virt as *mut u32).add(q.tail as usize*16);
        for (i,word) in cmd.iter().enumerate(){write_volatile(sq.add(i),*word);}
        q.pending=Some(cid);
        fence(Ordering::SeqCst);
        q.tail=(q.tail+1)%c.depth;
        write32(c.mmio,0x1000+2*qid as usize*c.stride,q.tail as u32);
        Ok(())
    }
    // A single nonblocking CQ observation. Phase and identity are checked
    // before releasing ownership; command errors still retire the CQ entry.
    unsafe fn poll(&mut self,c:Config,qid:u16)->Result<Option<()>>{
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        let q=&mut self.queue;
        let cid=q.pending.ok_or_else(fail)?;
        let cq=(q.cq.virt as *const u32).add(q.head as usize*4);
        let last=read_volatile(cq.add(3));
        if ((last>>16)&1!=0)!=q.phase{return Ok(None);}
        fence(Ordering::SeqCst);
        let sq=read_volatile(cq.add(2));
        let ok=decode_completion(last,sq,q.phase,cid,qid).map_err(|_|fail())?.ok_or_else(fail)?;
        q.head+=1;
        if q.head==c.depth{q.head=0;q.phase=!q.phase;}
        write32(c.mmio,0x1000+(2*qid as usize+1)*c.stride,q.head as u32);
        q.pending=None;
        if ok{Ok(Some(()))}else{Err("NVMe command failed")}
    }
}
type Claim=Option<SpinLockGuard<'static,Option<Lane>>>;
unsafe fn complete_group(c:Config,claims:&mut [Claim;MAX_IO_QUEUES])->Result<()>{
    let mut error=None;
    // Poll all owned CQs, not just the first issued command. Completion
    // order may differ from submission order; each DMA page stays pinned.
    #[cfg(feature="nvme-msix")]
    let mut epoch=completion_epoch();
    for _ in 0..POLLS{
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        let mut pending=false;
        for (i,claim) in claims.iter_mut().enumerate(){
            let Some(lane)=claim.as_mut().and_then(|g|g.as_mut()) else{continue;};
            if lane.queue.pending.is_none(){continue;}
            match lane.poll(c,(i+1) as u16){
                Ok(None)=>pending=true,
                Ok(Some(()))=>{},
                Err(e)=>{error.get_or_insert(e);if FAILED.load(Ordering::Acquire){return Err(e);}}
            }
        }
        if !pending{return error.map_or(Ok(()),Err);}
        if read32(c.mmio,0x1c)&2!=0{return Err(fail());}
        // MSI-X is a notification hint, never the authority for CQ state.
        #[cfg(feature="nvme-msix")]
        {let next=completion_epoch();if next!=epoch{epoch=next;continue;}}
        core::hint::spin_loop();
    }
    Err(fail())
}
fn transfer_inner(c:Config,first:u64,mut read:Option<&mut [u8]>,write:Option<&[u8]>)->Result<usize>{
    let len=read.as_ref().map(|b|b.len()).or_else(||write.map(|b|b.len())).ok_or("NVMe missing buffer")?;
    let block=c.ns.block_size as usize;
    if block==0 || len==0 || len%block!=0 || first.checked_add((len/block) as u64).is_none_or(|end|end>c.ns.block_count){return Err("NVMe invalid range");}
    let mut done=0;
    while done<len{
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        let mut claims:[Claim;MAX_IO_QUEUES]=core::array::from_fn(|_|None);
        let mut offsets=[0usize;MAX_IO_QUEUES];
        let mut sizes=[0usize;MAX_IO_QUEUES];
        let mut next=done;
        // Try-lock only. Independent AP calls may own different queues;
        // never wait while holding another caller's lane.
        for i in 0..c.count{
            if next==len{break;}
            let Some(guard)=LANES[i].try_lock() else{continue;};
            if guard.is_none(){return Err(fail());}
            let capacity=if guard.as_ref().unwrap().second.is_some(){2*PAGE}else{PAGE};
            let count=(len-next).min(capacity);
            offsets[i]=next;sizes[i]=count;next+=count;
            claims[i]=Some(guard);
        }
        if next==done{core::hint::spin_loop();continue;}
        // All shape checks precede submission. Each selected command can
        // progress on the controller while other lanes are being prepared.
        for i in 0..c.count{
            let Some(lane)=claims[i].as_mut().and_then(|g|g.as_mut()) else{continue;};
            let offset=offsets[i];let count=sizes[i];
            let lba=first+(offset/block) as u64;
            let second=if count>PAGE{Some(lane.second.ok_or_else(fail)?)}else{None};
            let mut cmd=command(if write.is_some(){1}else{2},c.ns.nsid,lane.data.phys,lba as u32,(lba>>32) as u32,(count/block-1) as u32);
            if let Some(page)=second{cmd[8]=page.phys as u32;cmd[9]=(page.phys>>32) as u32;}
            unsafe{
                if let Some(src)=write{
                    let first=count.min(PAGE);
                    core::ptr::copy_nonoverlapping(src.as_ptr().add(offset),lane.data.virt as *mut u8,first);
                    if let Some(page)=second{
                        core::ptr::copy_nonoverlapping(src.as_ptr().add(offset+PAGE),page.virt as *mut u8,count-PAGE);
                    }
                }
                lane.submit(c,(i+1) as u16,cmd)?;
            }
        }
        unsafe{complete_group(c,&mut claims)?;}
        if let Some(out)=read.as_mut(){
            for i in 0..c.count{
                if let Some(lane)=claims[i].as_ref().and_then(|g|g.as_ref()){
                    let offset=offsets[i];let count=sizes[i];
                    unsafe{
                        core::ptr::copy_nonoverlapping(lane.data.virt as *const u8,out.as_mut_ptr().add(offset),count.min(PAGE));
                        if count>PAGE{let second=lane.second.ok_or_else(fail)?;core::ptr::copy_nonoverlapping(second.virt as *const u8,out.as_mut_ptr().add(offset+PAGE),count-PAGE);}
                    }
                }
            }
        }
        done=next;
    }
    Ok(done)
}
pub(super) fn transfer(first:u64,read:Option<&mut [u8]>,write:Option<&[u8]>)->core::result::Result<usize,DeviceError>{
    let c=(*CONFIG.lock()).ok_or(DeviceError::NotFound)?;
    let result={
        let _reader=Reader::acquire().ok_or(DeviceError::NotFound)?;
        transfer_inner(c,first,read,write)
    };
    quiesce_if_failed();
    result.map_err(|_|DeviceError::Unsupported)
}
pub(super) fn flush()->core::result::Result<(),DeviceError>{
    let c=(*CONFIG.lock()).ok_or(DeviceError::NotFound)?;
    let result=(||{
        // Flush waits for *all* admitted transfers, and stops new ones
        // until the namespace durability command completes.
        let _exclusive=Exclusive::acquire();
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        let mut claims:[Claim;MAX_IO_QUEUES]=core::array::from_fn(|_|None);
        claims[0]=Some(LANES[0].lock());
        let lane=claims[0].as_mut().and_then(|g|g.as_mut()).ok_or_else(fail)?;
        unsafe{lane.submit(c,1,command(0,c.ns.nsid,0,0,0,0))?;complete_group(c,&mut claims)}
    })();
    quiesce_if_failed();
    result.map_err(|_|DeviceError::Unsupported)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn runtime_completion_phase_identity_and_status(){
        assert_eq!(decode_completion(7,2<<16,true,7,2),Ok(None));
        assert_eq!(decode_completion((1<<16)|7,2<<16,true,7,2),Ok(Some(true)));
        assert_eq!(decode_completion((1<<17)|(1<<16)|7,2<<16,true,7,2),Ok(Some(false)));
        assert!(decode_completion((1<<16)|8,2<<16,true,7,2).is_err());
        assert!(decode_completion((1<<16)|7,3<<16,true,7,2).is_err());
    }
}
