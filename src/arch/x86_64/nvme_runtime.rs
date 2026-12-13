//! Runtime-only NVMe lane ownership. The boot controller is never used for
//! I/O after publication. Each lane owns its SQ, CQ, CIDs and pinned DMA slots.
//! No controller-wide lock is held across submission, waits or data copy.
use super::*;
use core::sync::atomic::{AtomicBool,AtomicUsize,AtomicU64};
use crate::kernel::sync::SpinLockGuard;

#[derive(Clone,Copy)]
struct Config {
    mmio: u64, stride: usize, depth: u16, ns: Namespace, count: usize,
    #[cfg(all(feature="nvme-msix",target_os="none",not(feature="emergency-boot"),not(test)))]
    irq: bool,
}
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
    fn acquire(blocking: bool)->DeviceResult<Self>{
        for _ in 0..if blocking { POLLS } else { 1 } {
            if FAILED.load(Ordering::Acquire){return Err(DeviceError::NotFound);}
            let n=GATE.load(Ordering::Acquire);
            if n<EXCLUSIVE-1 && GATE.compare_exchange(n,n+1,Ordering::AcqRel,Ordering::Relaxed).is_ok(){return Ok(Self);}
            if blocking { core::hint::spin_loop(); }
        }
        Err(DeviceError::Busy)
    }
}
impl Drop for Reader{fn drop(&mut self){GATE.fetch_sub(1,Ordering::Release);}}
struct Exclusive{_guard:SpinLockGuard<'static,()>}
impl Exclusive{
    fn acquire()->Option<Self>{
        let mut guard=None;
        for _ in 0..POLLS {
            guard=WRITER.try_lock();
            if guard.is_some(){break;}
            core::hint::spin_loop();
        }
        let guard=guard?;
        GATE.fetch_or(EXCLUSIVE,Ordering::AcqRel);
        for _ in 0..POLLS {
            if GATE.load(Ordering::Acquire)==EXCLUSIVE{return Some(Self{_guard:guard});}
            core::hint::spin_loop();
        }
        // A caller may still own a live asynchronous handle. Do not
        // deadlock flushing it or drop the outstanding reader count.
        GATE.fetch_and(!EXCLUSIVE,Ordering::Release);
        None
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
    *CONFIG.lock()=Some(Config{mmio:c.mmio,stride:c.stride,depth:c.depth,ns:c.namespace,count:c.queue_count,
        #[cfg(all(feature="nvme-msix",target_os="none",not(feature="emergency-boot"),not(test)))]
        irq:c.completion_irq.is_some(),
    });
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
    if GATE.load(Ordering::Acquire)!=0{return;}
    let Some(_exclusive)=Exclusive::acquire()else{return;};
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
type Claim = Option<SpinLockGuard<'static, Option<Lane>>>;
type Claims = [Claim; MAX_IO_QUEUES];
type DeviceResult<T> = core::result::Result<T, DeviceError>;

/// Sample before inspecting CQ phase, then publish the waiter and recheck
/// the epoch with IRQs masked. An interrupt in either gap cannot be lost.
unsafe fn complete_group(c: Config, claims: &mut Claims, read: &mut Option<&mut [u8]>) -> Result<()> {
    let mut error = None;
    #[cfg(all(feature="nvme-msix",target_os="none",not(feature="emergency-boot"),not(test)))]
    let waiter = claims.iter().position(Option::is_some).ok_or_else(fail)?;
    #[cfg(all(feature="nvme-msix",target_os="none",not(feature="emergency-boot"),not(test)))]
    let mut wakes = 0;
    for _ in 0..POLLS {
        if FAILED.load(Ordering::Acquire) { return Err("NVMe controller offline"); }
        #[cfg(all(feature="nvme-msix",target_os="none",not(feature="emergency-boot"),not(test)))]
        let epoch = completion_epoch();
        let mut pending = false;
        for (i, claim) in claims.iter_mut().enumerate() {
            let Some(lane) = claim.as_mut().and_then(|g| g.as_mut()) else { continue };
            // Drain every ready CQE. Even an ordinary command error must
            // join its siblings before we can return the DMA pages.
            for _ in 0..RUNTIME_SLOTS {
                if !lane.has_pending() { break; }
                match lane.poll(c, (i + 1) as u16, read) {
                    Ok(None) => break,
                    Ok(Some(())) => {},
                    Err(e) => {
                        error.get_or_insert(e);
                        if FAILED.load(Ordering::Acquire) { return Err(e); }
                    }
                }
            }
            pending |= lane.has_pending();
        }
        if !pending { return error.map_or(Ok(()), Err); }
        if read32(c.mmio, 0x1c) & 2 != 0 { return Err(fail()); }
        #[cfg(all(feature="nvme-msix",target_os="none",not(feature="emergency-boot"),not(test)))]
        if c.irq {
            // Each CPU has a ~1ms PIT/LAPIC watchdog even if MSI-X is lost.
            // Spurious IRQs can shorten the bound, never extend it.
            if wakes >= 10_000 { return Err(fail()); }
            if super::super::smp_probe::sleep_nvme(waiter, epoch) {
                wakes += 1;
                continue;
            }
        }
        // Only early/IRQ-ineligible contexts and non-MSI-X devices poll.
        core::hint::spin_loop();
    }
    Err(fail())
}

#[derive(Default)]
struct Cursor {
    run: usize,
    within: usize,
    offset: usize,
}
impl Cursor {
    // All arithmetic is bounded by BlockExtent::validate and aligned DMA
    // capacities. A PRP list must never span a gap between physical runs.
    fn take(&mut self, runs: &[BlockExtent], block: usize, capacity: usize) -> Option<(u64, usize, usize)> {
        let run = runs.get(self.run)?;
        let lba = run.first_sector + (self.within / block) as u64;
        let count = capacity.min(run.bytes - self.within);
        let offset = self.offset;
        self.offset += count;
        self.within += count;
        if self.within == run.bytes {
            self.run += 1;
            self.within = 0;
        }
        Some((lba, offset, count))
    }
}

/// A live request owns the claimed SQs, CQs, pinned PRPs and namespace
/// admission until every issued command is joined. No borrowed address
/// goes to the hardware. Drop also joins, so a caller cannot recycle live
/// DMA by dropping the handle. Call wait() to observe command failures.
#[must_use = "wait for the NVMe result before relying on its data"]
pub struct PendingIo<'a> {
    c: Config,
    claims: Claims,
    reader: Option<Reader>,
    runs: &'a [BlockExtent],
    read: Option<&'a mut [u8]>,
    write: Option<&'a [u8]>,
    cursor: Cursor,
}

impl<'a> PendingIo<'a> {
    fn start(
        runs: &'a [BlockExtent], read: Option<&'a mut [u8]>, write: Option<&'a [u8]>, blocking: bool,
    ) -> DeviceResult<Self> {
        let c = (*CONFIG.lock()).ok_or(DeviceError::NotFound)?;
        let len = match (&read, write) {
            (Some(out), None) => out.len(),
            (None, Some(src)) if cfg!(feature="qfs-root-nvme") => src.len(),
            _ => return Err(DeviceError::Unsupported),
        };
        BlockExtent::validate(runs, len, c.ns.block_size as usize, c.ns.block_count, write.is_some())?;
        let reader = Reader::acquire(blocking)?;
        let mut io = Self {
            c, reader: Some(reader), claims: core::array::from_fn(|_| None),
            runs, read, write, cursor: Cursor::default(),
        };
        // Try all lanes before waiting. Once a single lane is acquired
        // never wait for another owner while holding it.
        for _ in 0..if blocking { POLLS } else { 1 } {
            if FAILED.load(Ordering::Acquire) { return Err(DeviceError::NotFound); }
            let mut first_wave = Cursor::default();
            for i in 0..c.count {
                let Some(guard) = LANES[i].try_lock() else { continue };
                let capacity = guard.as_ref().and_then(|lane| lane.buffers[0].as_ref())
                    .ok_or(DeviceError::NotFound)?.capacity();
                io.claims[i] = Some(guard);
                first_wave.take(runs, c.ns.block_size as usize, capacity);
                if first_wave.run == runs.len() { break; }
            }
            if first_wave.offset != 0 {
                io.submit_wave().map_err(|_| DeviceError::Unsupported)?;
                return Ok(io);
            }
            if blocking { core::hint::spin_loop(); }
        }
        Err(DeviceError::Busy)
    }

    fn submit_wave(&mut self) -> Result<()> {
        let c = self.c;
        let block = c.ns.block_size as usize;
        let start = self.cursor.offset;
        // Stripe one slot on every SQ before filling deeper slots. Each
        // Pending records its packed offset for out-of-order CQ retirement.
        for slot in 0..RUNTIME_SLOTS {
            for (i, claim) in self.claims.iter_mut().enumerate() {
                let Some(lane) = claim.as_mut().and_then(|g| g.as_mut()) else { continue };
                let Some(buffer) = lane.buffers[slot] else { continue };
                // A failing owner may have released its lock with commands
                // still in flight. Never touch their PRPs, even before submit.
                if FAILED.load(Ordering::Acquire) || lane.pending[slot].is_some() {
                    return Err(fail());
                }
                let Some((lba, offset, count)) = self.cursor.take(self.runs, block, buffer.capacity())
                    else { return Ok(()); };
                let (prp1, prp2) = buffer.prps(count).map_err(|_| fail())?;
                let opcode = if self.write.is_some() { 1 } else { 2 };
                let mut cmd = command(opcode, c.ns.nsid, prp1, lba as u32, (lba >> 32) as u32, (count / block - 1) as u32);
                cmd[8] = prp2 as u32;
                cmd[9] = (prp2 >> 32) as u32;
                unsafe {
                    if let Some(src) = self.write { buffer.copy_in(&src[offset..offset + count]); }
                    lane.submit(c, (i + 1) as u16, slot, cmd, offset, count)?;
                }
            }
        }
        if self.cursor.offset == start { return Err(fail()); }
        Ok(())
    }

    /// Bytes submitted before the first join. Further waves reuse retired
    /// slots only, so the request can be larger than all pinned DMA combined.
    pub fn submitted_bytes(&self) -> usize { self.cursor.offset }

    fn join(&mut self) -> Result<usize> {
        loop {
            unsafe { complete_group(self.c, &mut self.claims, &mut self.read)?; }
            if self.cursor.run == self.runs.len() { return Ok(self.cursor.offset); }
            self.submit_wave()?;
        }
    }

    pub fn wait(mut self) -> DeviceResult<usize> {
        let result = self.join();
        self.release();
        result.map_err(|_| DeviceError::Unsupported)
    }

    fn release(&mut self) {
        for claim in &mut self.claims { *claim = None; }
        self.reader.take();
        quiesce_if_failed();
    }
}
impl Drop for PendingIo<'_> {
    fn drop(&mut self) {
        if self.reader.is_none() { return; }
        if self.cursor.offset != 0 { let _ = self.join(); }
        self.release();
    }
}

impl NvmeBlockDriver {
    /// Submit an asynchronous read, returning Busy if no queue is available.
    pub fn try_submit_read_extents<'a>(&self, runs: &'a [BlockExtent], out: &'a mut [u8]) -> DeviceResult<PendingIo<'a>> {
        PendingIo::start(runs, Some(out), None, false)
    }
    /// Submit an asynchronous write. Wait for all handles before flushing.
    pub fn try_submit_write_extents<'a>(&self, runs: &'a [BlockExtent], src: &'a [u8]) -> DeviceResult<PendingIo<'a>> {
        PendingIo::start(runs, None, Some(src), false)
    }
}

pub(super) fn transfer(runs: &[BlockExtent], read: Option<&mut [u8]>, write: Option<&[u8]>) -> DeviceResult<usize> {
    PendingIo::start(runs, read, write, true)?.wait()
}
pub(super) fn flush()->core::result::Result<(),DeviceError>{
    let c=(*CONFIG.lock()).ok_or(DeviceError::NotFound)?;
    let exclusive=Exclusive::acquire().ok_or(DeviceError::Busy)?;
    let result=(||{
        // Flush waits for *all* admitted transfers, and stops new ones
        // until the namespace durability command completes.
        if FAILED.load(Ordering::Acquire){return Err("NVMe controller offline");}
        let mut claims:[Claim;MAX_IO_QUEUES]=core::array::from_fn(|_|None);
        claims[0]=Some(LANES[0].lock());
        let lane=claims[0].as_mut().and_then(|g|g.as_mut()).ok_or_else(fail)?;
        unsafe{lane.submit(c,1,0,command(0,c.ns.nsid,0,0,0,0),0,0)?;complete_group(c,&mut claims,&mut None)}
    })();
    drop(exclusive);
    quiesce_if_failed();
    result.map_err(|_|DeviceError::Unsupported)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn validates_entire_batch_and_splits_only_inside_runs() {
        let runs = [
            BlockExtent { first_sector: 50, bytes: PAGE + 512 },
            BlockExtent { first_sector: 2, bytes: PAGE },
        ];
        let len = 2 * PAGE + 512;
        assert_eq!(BlockExtent::validate(&runs, len, 512, 59, true), Ok(()));
        let mut cursor = Cursor::default();
        assert_eq!(cursor.take(&runs, 512, PAGE), Some((50, 0, PAGE)));
        assert_eq!(cursor.take(&runs, 512, PAGE), Some((58, PAGE, 512)));
        assert_eq!(cursor.take(&runs, 512, PAGE), Some((2, PAGE + 512, PAGE)));
        assert_eq!(cursor.take(&runs, 512, PAGE), None);
        assert!(BlockExtent::validate(&runs, len - 1, 512, 59, false).is_err());
        assert!(BlockExtent::validate(&runs, len, 512, 58, false).is_err());
        assert!(BlockExtent::validate(&runs, len, 4096, 59, false).is_err());
        assert!(BlockExtent::validate(&[], 0, 512, 59, false).is_err());
        let mut bad = runs;
        bad[1].first_sector = u64::MAX;
        assert!(BlockExtent::validate(&bad, len, 512, u64::MAX, false).is_err());
        bad[1].first_sector = 58;
        assert!(BlockExtent::validate(&bad, len, 512, 100, true).is_err());
        assert!(BlockExtent::validate(&bad, len, 512, 100, false).is_ok());
    }

    #[test]
    fn submitted_extents_own_dma_until_out_of_order_join_and_error_drain() {
        // Ordinary memory stands in for MMIO, DMA and device-written CQEs.
        // This exercises the real doorbell, slot and completion code.
        static TEST_LANE: SpinLock<Option<Lane>> = SpinLock::new(None);
        let mut regs = [0u32; 2048];
        let mut sq = [[0u32; 16]; 4];
        let mut cq = [[0u32; 4]; 4];
        let mut payloads = [[0x41u8; PAGE], [0x42u8; PAGE]];
        let c = Config {
            mmio: regs.as_mut_ptr() as u64, stride: 4, depth: 4,
            ns: Namespace { nsid: 1, block_size: 512, block_count: 200 },
            count: 1,
        };
        let mut buffers = [None; RUNTIME_SLOTS];
        for (i, page) in payloads.iter_mut().enumerate() {
            let mut pages = [None; RUNTIME_PAGES];
            pages[0] = Some(Dma { phys: (i as u64 + 1) * 4096, virt: page.as_mut_ptr() as u64 });
            buffers[i] = Some(RuntimeDma { pages, count: 1, list: None });
        }
        *TEST_LANE.lock() = Some(Lane {
            queue: Queue {
                sq: Dma { phys: 0, virt: sq.as_mut_ptr() as u64 },
                cq: Dma { phys: 0, virt: cq.as_mut_ptr() as u64 },
                tail: 0, head: 0, phase: true, pending: None,
            },
            buffers, pending: [None; RUNTIME_SLOTS], cid: u16::MAX,
        });
        let runs = [
            BlockExtent { first_sector: 31, bytes: 512 },
            BlockExtent { first_sector: 88, bytes: PAGE },
        ];
        let mut out = [0u8; PAGE + 512];
        for failed in [false, true] {
            let mut io = PendingIo {
                c, claims: [Some(TEST_LANE.lock()), None, None, None],
                reader: Some(Reader::acquire(false).unwrap()), runs: &runs,
                read: Some(&mut out), write: None, cursor: Cursor::default(),
            };
            io.submit_wave().unwrap();
            let i = if failed { 2 } else { 0 };
            assert_eq!(io.submitted_bytes(), PAGE + 512);
            assert_eq!((sq[i][10], sq[i + 1][10]), (31, 88));
            assert_eq!((sq[i][12], sq[i + 1][12]), (0, 7));
            assert_eq!(regs[0x1000/4 + 2], (i as u32 + 2) % 4);
            assert!(TEST_LANE.try_lock().is_none());
            // Complete the second extent first, while the first is live.
            cq[i] = [0, 0, 1 << 16, (sq[i + 1][0] >> 16) | (1 << 16) | ((failed as u32) << 17)];
            cq[i + 1] = [0, 0, 1 << 16, (sq[i][0] >> 16) | (1 << 16)];
            assert_eq!(io.wait().is_err(), failed);
            assert_eq!(&out[..512], &[0x41; 512]);
            if !failed { assert_eq!(&out[512..], &[0x42; PAGE]); }
            assert_eq!(regs[0x1000/4 + 3], (i as u32 + 2) % 4);
            assert!(!TEST_LANE.lock().as_ref().unwrap().has_pending());
        }
        assert!(!TEST_LANE.lock().take().unwrap().queue.phase);
    }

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
