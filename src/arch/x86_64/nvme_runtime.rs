//! Runtime-only NVMe lane ownership. The boot controller is never used for
//! I/O after publication. Each lane owns its SQ, CQ, CID and pinned DMA page.
//! No controller-wide lock is held across submission, polling or data copy.
use super::*;
use core::sync::atomic::{AtomicBool,AtomicUsize,AtomicU64};
use crate::kernel::sync::SpinLockGuard;

#[derive(Clone,Copy)]
struct Config{mmio:u64,stride:usize,depth:u16,ns:Namespace,count:usize}
#[derive(Clone,Copy)]
struct Pending{cid:u16,offset:usize,bytes:usize}
fn find_pending(slots:&[Option<Pending>;RUNTIME_SLOTS],cid:u16)->Option<usize>{slots.iter().position(|p|p.is_some_and(|p|p.cid==cid))}
struct Lane{queue:Queue,buffers:[Option<RuntimeDma>;RUNTIME_SLOTS],pending:[Option<Pending>;RUNTIME_SLOTS],cid:u16}
static CONFIG:SpinLock<Option<Config>>=SpinLock::new(None);
static LANES:[SpinLock<Option<Lane>>;MAX_IO_QUEUES]=[const{SpinLock::new(None)};MAX_IO_QUEUES];
static FAILED:AtomicBool=AtomicBool::new(false);
static COMMANDS:[AtomicU64;MAX_IO_QUEUES]=[const{AtomicU64::new(0)};MAX_IO_QUEUES];
static COMPLETIONS:[AtomicU64;MAX_IO_QUEUES]=[const{AtomicU64::new(0)};MAX_IO_QUEUES];
static PEAK_DEPTH:[AtomicU64;MAX_IO_QUEUES]=[const{AtomicU64::new(0)};MAX_IO_QUEUES];
static PRP_LISTS:[AtomicU64;MAX_IO_QUEUES]=[const{AtomicU64::new(0)};MAX_IO_QUEUES];
pub(super) fn diagnostic(lane:usize)->(u64,u64,u64,u64){
    (COMMANDS[lane].load(Ordering::Relaxed),COMPLETIONS[lane].load(Ordering::Relaxed),
     PEAK_DEPTH[lane].load(Ordering::Relaxed),PRP_LISTS[lane].load(Ordering::Relaxed))
}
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
        let queue=if i==0{c.io}else{c.extra[i-1].as_ref().unwrap().queue};
        *LANES[i].lock()=Some(Lane{queue,buffers:c.runtime_buffers[i],pending:[None;RUNTIME_SLOTS],cid:c.cid});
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
    fn has_pending(&self)->bool{self.pending.iter().any(Option::is_some)}
    unsafe fn submit(&mut self,c:Config,qid:u16,slot:usize,mut cmd:[u32;16],offset:usize,bytes:usize)->Result<()>{
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        if slot>=RUNTIME_SLOTS||self.pending[slot].is_some()||
            self.pending.iter().flatten().count()>=c.depth as usize-1{return Err(fail());}
        let q=&mut self.queue;
        let cid=self.cid;self.cid=self.cid.wrapping_add(1);
        if self.pending.iter().flatten().any(|p|p.cid==cid){return Err(fail());}
        cmd[0]|=(cid as u32)<<16;
        let sq=(q.sq.virt as *mut u32).add(q.tail as usize*16);
        for (i,word) in cmd.iter().enumerate(){write_volatile(sq.add(i),*word);}
        self.pending[slot]=Some(Pending{cid,offset,bytes});
        let lane=qid as usize-1;
        COMMANDS[lane].fetch_add(1,Ordering::Relaxed);
        PEAK_DEPTH[lane].fetch_max(self.pending.iter().flatten().count() as u64,Ordering::Relaxed);
        if bytes>2*PAGE{PRP_LISTS[lane].fetch_add(1,Ordering::Relaxed);}
        fence(Ordering::SeqCst);
        q.tail=(q.tail+1)%c.depth;
        write32(c.mmio,0x1000+2*qid as usize*c.stride,q.tail as u32);
        Ok(())
    }
    // CQ completion order is independent of SQ order. Match CID against
    // all outstanding slots and retire precisely that slot's DMA ownership.
    unsafe fn poll(&mut self,c:Config,qid:u16,read:&mut Option<&mut [u8]>)->Result<Option<()>>{
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        let q=&mut self.queue;
        let cq=(q.cq.virt as *const u32).add(q.head as usize*4);
        let last=read_volatile(cq.add(3));
        if ((last>>16)&1!=0)!=q.phase{return Ok(None);}
        fence(Ordering::SeqCst);
        let sq=read_volatile(cq.add(2));
        let cid=last as u16;
        let slot=find_pending(&self.pending,cid).ok_or_else(fail)?;
        let pending=self.pending[slot].ok_or_else(fail)?;
        let ok=decode_completion(last,sq,q.phase,cid,qid).map_err(|_|fail())?.ok_or_else(fail)?;
        if ok&&pending.bytes!=0{
            if let Some(out)=read.as_deref_mut(){
                let end=pending.offset.checked_add(pending.bytes).ok_or_else(fail)?;
                self.buffers[slot].as_ref().ok_or_else(fail)?.copy_out(out.get_mut(pending.offset..end).ok_or_else(fail)?);
            }
        }
        q.head+=1;
        if q.head==c.depth{q.head=0;q.phase=!q.phase;}
        write32(c.mmio,0x1000+(2*qid as usize+1)*c.stride,q.head as u32);
        self.pending[slot]=None;
        COMPLETIONS[qid as usize-1].fetch_add(1,Ordering::Relaxed);
        if ok{Ok(Some(()))}else{Err("NVMe command failed")}
    }
}
type Claim=Option<SpinLockGuard<'static,Option<Lane>>>;
unsafe fn complete_group(c:Config,claims:&mut [Claim;MAX_IO_QUEUES],read:&mut Option<&mut [u8]>)->Result<()>{
    let mut error=None;
    #[cfg(feature="nvme-msix")]
    let mut epoch=completion_epoch();
    for _ in 0..POLLS{
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        let mut pending=false;
        for (i,claim) in claims.iter_mut().enumerate(){
            let Some(lane)=claim.as_mut().and_then(|g|g.as_mut()) else{continue;};
            // Drain ready completions, including multiple CQEs from one SQ.
            for _ in 0..RUNTIME_SLOTS{
                if !lane.has_pending(){break;}
                match lane.poll(c,(i+1) as u16,read){
                    Ok(None)=>break,
                    Ok(Some(()))=>{},
                    Err(e)=>{error.get_or_insert(e);if FAILED.load(Ordering::Acquire){return Err(e);}}
                }
            }
            pending|=lane.has_pending();
        }
        if !pending{return error.map_or(Ok(()),Err);}
        if read32(c.mmio,0x1c)&2!=0{return Err(fail());}
        #[cfg(feature="nvme-msix")]
        {let next=completion_epoch();if next!=epoch{epoch=next;continue;}}
        core::hint::spin_loop();
    }
    Err(fail())
}
fn transfer_inner(c:Config,first:u64,mut read:Option<&mut [u8]>,write:Option<&[u8]>)->Result<usize>{
    let len=read.as_ref().map(|b|b.len()).or_else(||write.map(|b|b.len())).ok_or("NVMe missing buffer")?;
    let block=c.ns.block_size as usize;
    if block==0||len==0||len%block!=0||first.checked_add((len/block) as u64).is_none_or(|end|end>c.ns.block_count){return Err("NVMe invalid range");}
    let mut done=0;
    while done<len{
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        let mut claims:[Claim;MAX_IO_QUEUES]=core::array::from_fn(|_|None);
        let mut next=done;
        // Claim enough first-wave capacity, then stripe each slot across
        // all acquired lanes before filling the next slot of any SQ.
        let mut first_wave=0usize;
        for i in 0..c.count{
            if first_wave>=len-done{break;}
            let Some(guard)=LANES[i].try_lock()else{continue;};
            let lane=guard.as_ref().ok_or_else(fail)?;
            first_wave=first_wave.saturating_add(lane.buffers[0].ok_or_else(fail)?.capacity());
            claims[i]=Some(guard);
        }
        for slot in 0..RUNTIME_SLOTS{
            if next==len{break;}
            for i in 0..c.count{
                if next==len{break;}
                let Some(lane)=claims[i].as_mut().and_then(|g|g.as_mut())else{continue;};
                let Some(buffer)=lane.buffers[slot]else{continue;};
                let count=(len-next).min(buffer.capacity());
                let lba=first+(next/block) as u64;
                let (prp1,prp2)=buffer.prps(count).map_err(|_|fail())?;
                let mut cmd=command(if write.is_some(){1}else{2},c.ns.nsid,prp1,lba as u32,(lba>>32) as u32,(count/block-1) as u32);
                cmd[8]=prp2 as u32;cmd[9]=(prp2>>32) as u32;
                unsafe{
                    if let Some(src)=write{buffer.copy_in(&src[next..next+count]);}
                    lane.submit(c,(i+1) as u16,slot,cmd,next,count)?;
                }
                next+=count;
            }
        }
        if next==done{core::hint::spin_loop();continue;}
        // Errors still drain every live CQE unless ownership itself failed.
        // Fatal errors keep all DMA memory pinned and offline the controller.
        unsafe{complete_group(c,&mut claims,&mut read)?;}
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
        unsafe{lane.submit(c,1,0,command(0,c.ns.nsid,0,0,0,0),0,0)?;complete_group(c,&mut claims,&mut None)}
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


#[cfg(test)]
#[test]
fn runtime_out_of_order_cid_retirement_does_not_release_another_slot(){
    let mut slots=[None;RUNTIME_SLOTS];
    slots[0]=Some(Pending{cid:65535,offset:0,bytes:4096});
    slots[1]=Some(Pending{cid:0,offset:4096,bytes:8192});
    slots[2]=Some(Pending{cid:1,offset:12288,bytes:4096});
    let finished=find_pending(&slots,0).unwrap();
    assert_eq!(finished,1);
    slots[finished]=None;
    assert_eq!(find_pending(&slots,65535),Some(0));
    assert_eq!(find_pending(&slots,1),Some(2));
    assert_eq!(find_pending(&slots,0),None);
    assert_eq!(find_pending(&slots,7),None);
}
