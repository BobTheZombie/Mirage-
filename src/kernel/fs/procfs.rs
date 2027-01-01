//! Native read-only diagnostic namespace above the disk root.
//! Snapshot creation runs on the BSP, never borrowing runtime state across CPUs.
extern crate alloc;

use self::alloc::vec::Vec;
use core::fmt::{self, Write};
use super::{CStat, DirEntry, File, InodeId, InodeKind, InodeMetadata, OpenFlags, Path, Permissions, Stat, VfsError};
use crate::kernel::{Kernel, RootFileSystem, memory, time::KERNEL_TIME, cpu};
use crate::arch::x86_64;

const INODE_BASE: u64 = 0xffff_fffd_0000_0000;
const DEVICE: u64 = 0x9fa0;
const MAX_SNAPSHOT: usize = 96 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub(crate) enum Node {
    Root = 1, Meminfo, Uptime, Cpuinfo, Interrupts, Mtss, Qfs, Kernel, Restart, Rng, AmdPstate, CpuFreq, Acpi, AcpiNamespace, CpuIdle, Graphics, Audio, Input, Network, Dma,
}
const ROOT_CHILDREN: &[(Node, &str)] = &[
    (Node::Meminfo,"meminfo"), (Node::Uptime,"uptime"), (Node::Cpuinfo,"cpuinfo"),
    (Node::Interrupts,"interrupts"), (Node::Mtss,"mtss"), (Node::Qfs,"qfs"),
    (Node::Kernel,"kernel"), (Node::Rng,"rng"), (Node::AmdPstate,"amd_pstate"), (Node::CpuFreq,"cpufreq"), (Node::Acpi,"acpi"), (Node::AcpiNamespace,"acpi_namespace"), (Node::CpuIdle,"cpuidle"), (Node::Graphics,"graphics"), (Node::Audio,"audio"), (Node::Input,"input"), (Node::Network,"network"), (Node::Dma,"dma"),
];
const KERNEL_CHILDREN: &[(Node, &str)] = &[(Node::Restart,"restart")];

pub(crate) fn contains(path: &str) -> bool {
    path == "/proc" || path.starts_with("/proc/")
}
impl Node {
    pub(crate) fn lookup(path: &str) -> Result<Self,VfsError> {
        match path {
            "/proc" | "/proc/" => Ok(Self::Root),
            "/proc/meminfo" => Ok(Self::Meminfo),
            "/proc/uptime" => Ok(Self::Uptime),
            "/proc/cpuinfo" => Ok(Self::Cpuinfo),
            "/proc/interrupts" => Ok(Self::Interrupts),
            "/proc/mtss" => Ok(Self::Mtss),
            "/proc/qfs" => Ok(Self::Qfs),
            "/proc/rng" => Ok(Self::Rng),
            "/proc/amd_pstate" => Ok(Self::AmdPstate),
            "/proc/cpufreq" => Ok(Self::CpuFreq),
            "/proc/acpi" => Ok(Self::Acpi),
            "/proc/acpi_namespace" => Ok(Self::AcpiNamespace),
            "/proc/cpuidle" => Ok(Self::CpuIdle),
            "/proc/graphics" => Ok(Self::Graphics),
            "/proc/audio" => Ok(Self::Audio),
            "/proc/input" => Ok(Self::Input),
            "/proc/network" => Ok(Self::Network),
            "/proc/dma" => Ok(Self::Dma),
            "/proc/kernel" | "/proc/kernel/" => Ok(Self::Kernel),
            "/proc/kernel/restart" => Ok(Self::Restart),
            _ => {
                // A descendant of an existing regular file is ENOTDIR.
                let mut cursor=path;
                while let Some((parent,_))=cursor.rsplit_once('/') {
                    if !contains(parent) {break;}
                    if matches!(parent,"/proc/meminfo"|"/proc/uptime"|"/proc/cpuinfo"|"/proc/interrupts"|"/proc/mtss"|"/proc/qfs"|"/proc/rng"|"/proc/amd_pstate"|"/proc/cpufreq"|"/proc/acpi"|"/proc/acpi_namespace"|"/proc/cpuidle"|"/proc/graphics"|"/proc/audio"|"/proc/input"|"/proc/network"|"/proc/dma"|"/proc/kernel/restart") {
                        return Err(VfsError::NotDirectory);
                    }
                    cursor=parent;
                }
                Err(VfsError::NotFound)
            }
        }
    }
    pub(crate) const fn inode(self) -> InodeId { InodeId::new(INODE_BASE + self as u64) }
    pub(crate) fn from_inode(id: InodeId) -> Option<Self> {
        Some(match id.raw().checked_sub(INODE_BASE)? {
            1=>Self::Root, 2=>Self::Meminfo, 3=>Self::Uptime, 4=>Self::Cpuinfo,
            5=>Self::Interrupts, 6=>Self::Mtss, 7=>Self::Qfs, 8=>Self::Kernel, 9=>Self::Restart, 10=>Self::Rng, 11=>Self::AmdPstate, 12=>Self::CpuFreq, 13=>Self::Acpi, 14=>Self::AcpiNamespace, 15=>Self::CpuIdle, 16=>Self::Graphics, 17=>Self::Audio, 18=>Self::Input, 19=>Self::Network, 20=>Self::Dma,
            _=>return None,
        })
    }
    pub(crate) const fn is_dir(self) -> bool { matches!(self,Self::Root|Self::Kernel) }
    pub(crate) const fn metadata(self) -> InodeMetadata {
        let kind = if self.is_dir() { InodeKind::Directory } else { InodeKind::RegularFile };
        let mode = if self.is_dir() {0o555} else {0o444};
        let links = match self { Self::Root=>3, Self::Kernel=>2, _=>1 };
        InodeMetadata::with_links(self.inode(),kind,0,Permissions::new(mode,0,0),links)
    }
    fn dirent(self, name: &str) -> Result<DirEntry,VfsError> {
        DirEntry::new(self.inode(), self.metadata().kind, name)
    }
}
pub(crate) fn lookup(path: Path<'_>) -> Result<InodeMetadata,VfsError> {
    Node::lookup(path.as_str()).map(Node::metadata)
}
pub(crate) fn open(path: Path<'_>, flags: OpenFlags) -> Result<File,VfsError> {
    let node = match Node::lookup(path.as_str()) {
        Ok(n)=>n,
        Err(VfsError::NotFound) if flags.contains(OpenFlags::CREATE)=>return Err(VfsError::ReadOnly),
        Err(e)=>return Err(e),
    };
    if flags.contains(OpenFlags::CREATE) && flags.contains(OpenFlags::EXCLUSIVE) { return Err(VfsError::AlreadyExists); }
    if flags.contains(OpenFlags::DIRECTORY) && !node.is_dir() { return Err(VfsError::NotDirectory); }
    if flags.access_mode().can_write() || flags.contains(OpenFlags::TRUNCATE) {
        return Err(if node.is_dir() {VfsError::IsDirectory} else {VfsError::ReadOnly});
    }
    Ok(File::with_flags(node.inode(),flags).with_path(path))
}
pub(crate) fn c_stat(node: Node) -> CStat {
    let mut stat = CStat::from_kernel(Stat::from_metadata(node.metadata()));
    stat.st_dev = DEVICE;
    stat
}
pub(crate) fn statvfs() -> crate::kernel::MirageStatvfsTyped {
    use crate::kernel::{MirageStatvfs, MirageStatvfsTyped};
    let mut basetype=[0u8;16]; basetype[..4].copy_from_slice(b"proc");
    MirageStatvfsTyped {
        usage: MirageStatvfs { bsize:4096,frsize:4096,blocks:0,bfree:0,bavail:0,
            files:20,ffree:0,favail:0,fsid:DEVICE,flag:1,namemax:super::MAX_COMPONENT_BYTES as u64 },
        fs_type:DEVICE,basetype,
    }
}
pub(crate) fn readdir(node: Node, offset:usize, entries:&mut [DirEntry]) -> Result<usize,VfsError> {
    let children = match node { Node::Root=>ROOT_CHILDREN, Node::Kernel=>KERNEL_CHILDREN, _=>return Err(VfsError::NotDirectory) };
    let mut count=0;
    for &(child,name) in children.iter().skip(offset).take(entries.len()) {
        entries[count]=child.dirent(name)?; count+=1;
    }
    Ok(count)
}
// Prepend the mountpoint; hide an on-disk proc entry, if present.
// Cursor is a logical directory index, so skip hidden entries consistently.
pub(crate) fn root_readdir(
    offset:usize, entries:&mut [DirEntry],
    mut read_disk: impl FnMut(usize,&mut [DirEntry])->Result<usize,VfsError>,
) -> Result<usize,VfsError> {
    if entries.is_empty(){return Ok(0);}
    let mut count=0;
    if offset==0 { entries[0]=Node::Root.dirent("proc")?; count=1; }
    if count==entries.len(){return Ok(count);}
    let mut raw=0usize;
    let mut logical=1usize;
    while count<entries.len() {
        let mut entry=[DirEntry::empty();1];
        if read_disk(raw,&mut entry)?==0 {break;}
        raw=raw.checked_add(1).ok_or(VfsError::InvalidArgument)?;
        if entry[0].name()=="proc" {continue;}
        if logical>=offset {entries[count]=entry[0]; count+=1;}
        logical=logical.checked_add(1).ok_or(VfsError::InvalidArgument)?;
    }
    Ok(count)
}

/// Immutable per-open bytes. The existing descriptor table owns this object
/// until the final dup/fork reference is released or the runtime is reset.
pub(crate) struct Snapshot(Vec<u8>);
impl Snapshot {
    pub(crate) fn len(&self)->usize {self.0.len()}
    pub(crate) fn read(&self, offset:u64, out:&mut [u8])->usize {
        let Ok(start)=usize::try_from(offset) else{return 0;};
        let Some(rest)=self.0.get(start..) else{return 0;};
        let len=rest.len().min(out.len()); out[..len].copy_from_slice(&rest[..len]); len
    }
}
impl Write for Snapshot {
    fn write_str(&mut self,s:&str)->fmt::Result {
        if s.len()>MAX_SNAPSHOT.saturating_sub(self.0.len()) {return Err(fmt::Error);}
        self.0.try_reserve(s.len()).map_err(|_|fmt::Error)?;
        self.0.extend_from_slice(s.as_bytes()); Ok(())
    }
}

pub(crate) fn snapshot<const P:usize,const M:usize>(kernel:&Kernel<P,M>,node:Node)->Result<Snapshot,VfsError> {
    let mut out=Snapshot(Vec::new());
    if node.is_dir(){return Err(VfsError::IsDirectory);}
    render(kernel,node,&mut out).map_err(|_|VfsError::NoSpace)?;
    Ok(out)
}

fn render<const P:usize,const M:usize>(kernel:&Kernel<P,M>,node:Node,out:&mut Snapshot)->fmt::Result {
    match node {
        Node::Meminfo=>{
            let p=memory::physical_stats();
            let h=memory::heap_stats();
            let a=memory::stats();
            let free=(p.free_frame_count as u64).saturating_mul(memory::PAGE_SIZE as u64)/1024;
            writeln!(out,"MemTotal:       {:>12} kB",p.total_usable_bytes/1024)?;
            writeln!(out,"MemFree:        {:>12} kB",free)?;
            // Conservative lower bound; reclaimable cache accounting is not implemented.
            writeln!(out,"MemAvailable:   {:>12} kB",free)?;
            writeln!(out,"MemMapTotal:    {:>12} kB",p.total_memory_map_bytes/1024)?;
            writeln!(out,"Reserved:       {:>12} kB",p.reserved_bytes/1024)?;
            writeln!(out,"KernelImage:    {:>12} kB",p.kernel_bytes/1024)?;
            writeln!(out,"BootModules:    {:>12} kB",p.module_bytes/1024)?;
            writeln!(out,"HeapCommitted:  {:>12} kB",h.committed_bytes/1024)?;
            writeln!(out,"HeapReserved:   {:>12} kB",h.reserved_bytes/1024)?;
            writeln!(out,"HeapAllocated:  {:>12} kB",a.allocated_bytes/1024)?;
            writeln!(out,"HeapPeak:       {:>12} kB",a.peak_allocated_bytes/1024)?;
            let (enabled,hits,misses,retained,bypass)=memory::cpu_alloc_cache_stats();
            writeln!(out,"CpuAllocCacheEnabled: {}\nCpuAllocCacheHits: {}\nCpuAllocCacheMisses: {}\nCpuAllocCacheRetainedBytes: {}\nCpuAllocCacheBypass: {}",enabled,hits,misses,retained,bypass)?;
            writeln!(out,"FramesFree:     {}",p.free_frame_count)?;
            writeln!(out,"FramesUsed:     {}",p.used_frame_count)
        }
        Node::Uptime=>{
            let ns=KERNEL_TIME.now().as_nanos();
            let idle=(0..cpu::MAX_CORES).map(|c|x86_64::diagnostic_cpu_time(c).1 as u128).sum::<u128>();
            writeln!(out,"{}.{:02} {}.{:02}",ns/1_000_000_000,(ns/10_000_000)%100,idle/1_000_000_000,(idle/10_000_000)%100)
        }
        Node::Cpuinfo=>{
            #[cfg(target_arch="x86_64")]
            {
                use core::arch::x86_64::__cpuid;
                // CPUID queried on BSP; do not claim per-AP feature probing.
                #[allow(unused_unsafe)]
                let (basic,features,ext)=unsafe{(__cpuid(0),__cpuid(1),__cpuid(0x80000000))};
                let mut vendor=[0u8;12];
                vendor[..4].copy_from_slice(&basic.ebx.to_le_bytes());
                vendor[4..8].copy_from_slice(&basic.edx.to_le_bytes());
                vendor[8..].copy_from_slice(&basic.ecx.to_le_bytes());
                let vendor=core::str::from_utf8(&vendor).unwrap_or("unknown");
                let mut brand=[0u8;48];
                if ext.eax>=0x80000004 {
                    for i in 0..3 {
                        #[allow(unused_unsafe)]
                        let r=unsafe{__cpuid(0x80000002+i as u32)};
                        for (j,reg) in [r.eax,r.ebx,r.ecx,r.edx].iter().enumerate(){
                            brand[i*16+j*4..i*16+j*4+4].copy_from_slice(&reg.to_le_bytes());
                        }
                    }
                }
                let brand=core::str::from_utf8(&brand).unwrap_or("unknown").trim_matches('\0').trim();
                let base_family=(features.eax>>8)&15;
                let family=base_family+if base_family==15{(features.eax>>20)&255}else{0};
                let model=((features.eax>>4)&15)+if matches!(base_family,6|15){((features.eax>>16)&15)<<4}else{0};
                for (id,_) in kernel.core_states.iter().enumerate().filter(|(_,s)|s.online) {
                    writeln!(out,"processor\t: {}\nvendor_id\t: {}\ncpu family\t: {}\nmodel\t\t: {}\nmodel name\t: {}\nstepping\t: {}\ncpuid source\t: BSP\n",id,vendor,family,model,if brand.is_empty(){"unknown"}else{brand},features.eax&15)?;
                }
            }
            #[cfg(not(target_arch="x86_64"))]
            for (id,_) in kernel.core_states.iter().enumerate().filter(|(_,s)|s.online) {
                writeln!(out,"processor\t: {}\n",id)?;
            }
            Ok(())
        }
        Node::Interrupts=>{
            writeln!(out,"controller: {:?}",x86_64::irq::controller())?;
            writeln!(out,"pit_ticks: {}",x86_64::timer_ticks())?;
            writeln!(out,"external_irq_count: {}",x86_64::irq::external_irq_count())?;
            writeln!(out,"scope: common Rust IDT dispatch; total includes unattributed traps")?;
            write!(out,"vector total")?;
            for (id,_) in kernel.core_states.iter().enumerate().filter(|(_,s)|s.online){write!(out," CPU{}",id)?;}
            writeln!(out)?;
            for v in 0..=255u8 {
                let count=x86_64::idt::interrupt_vector_count(v);
                if count!=0 || x86_64::irq::is_external_irq_vector(v) {
                    write!(out,"0x{:02x}: {}",v,count)?;
                    for (id,_) in kernel.core_states.iter().enumerate().filter(|(_,s)|s.online){write!(out," {}",x86_64::idt::cpu_vector_count(id,v))?;}
                    writeln!(out)?;
                }
            }
            Ok(())
        }
        Node::Mtss=>{
            writeln!(out,"runtime_generation: {}",kernel.runtime_generation())?;
            writeln!(out,"initialized: {}",kernel.mtss_initialized)?;
            let hardware=kernel.mtss_hardware_status();
            writeln!(out,"hardware_state: {}\nreference_irqs: {}\ntimer_ready: {}\npreemption_ready: {}\nuser_preemptions: {}\npreempted_cpus: {}\nall_executors_observed: {}",
                hardware.state(), hardware.reference_irqs, hardware.timer_ready(),
                hardware.preemption_ready(), hardware.user_preemptions,
                hardware.preempted_cpus, hardware.all_executors_observed())?;
            writeln!(out,"scheduler_ticks: {}",kernel.mtss_ticks)?;
            writeln!(out,"batch_window_quanta: {}\nbatch_compute_streak: {}\nbatch_admission_ns: {}\nbatch_execution_ns: {}\nbatch_completion_ns: {}",
                kernel.mtss_batch_window_limit,kernel.mtss_batch_compute_streak,
                kernel.mtss_batch_admission_ns,kernel.mtss_batch_execution_ns,kernel.mtss_batch_completion_ns)?;
            writeln!(out,"timer_target_hz: {}",x86_64::clock::MTSS_TIMER_HZ)?;
            writeln!(out,"pit_divisor: {}",x86_64::clock::PIT_DIVISOR)?;
            let tsc=x86_64::clock::tsc_frequency();
            writeln!(out,"clock_timestamp_unit: nanoseconds (hardware)\nprivate_mapping_edits: {}\nbsp_syscall_service_ns: {}",x86_64::paging::private_mapping_edits(),x86_64::bsp_syscall_ns())?;
            #[cfg(all(feature="hw-smp-next",target_os="none",not(feature="emergency-boot"),not(test)))]
            {let (requested,completed)=x86_64::diagnostic_tlb();writeln!(out,"tlb_requested_generation: {}\ntlb_completed_generation: {}",requested,completed)?;}
            writeln!(out,"clocksource: {}\ntsc_frequency_hz: {}\nap_oneshot_enabled: {}",x86_64::clock::clocksource_name(),tsc,cfg!(feature="hw-mtss-clock"))?;
            writeln!(out,"tsc_status: {}\nhpet_period_fs: {}",x86_64::clock::tsc_status(),x86_64::clock::hpet_period_fs())?;
            writeln!(out,"xstate_mask: {:#x}",x86_64::diagnostic_xstate_mask())?;
            let (sleeps,timers,next)=kernel.timers.diagnostic_deadlines();
            let (futexes,futex_next)=kernel.futexes.diagnostic_deadlines();
            writeln!(out,"sleep_deadlines: {}\nprocess_timer_deadlines: {}\nfutex_deadlines: {}",sleeps,timers,futexes)?;
            let next=match(next,futex_next){(Some(a),Some(b))=>Some(a.min(b)),(a,b)=>a.or(b)};
            if let Some(d)=next{writeln!(out,"next_deadline_ns: {}",d)?;}
            else{writeln!(out,"next_deadline_ns: none")?;}
            writeln!(out,"online_cpus: {}",kernel.core_states.iter().filter(|s|s.online).count())?;
            writeln!(out,"executor_capacity: {}",cpu::MAX_CORES)?;
            writeln!(out,"processes: {}",kernel.process_table.iter().flatten().count())?;
            writeln!(out,"threads: {}",kernel.thread_table.iter().flatten().count())?;
            writeln!(out,"work_steals: {}\nremote_work_steals: {}\nroot_write_waits: {}",kernel.mtss_scheduler.work_steals(),kernel.mtss_scheduler.remote_work_steals(),x86_64::paging::root_write_waits())?;
            writeln!(out,"queued_runnable: {}",kernel.mtss_scheduler.runnable_count())?;
            #[cfg(all(feature="qfs-mtss-workers",target_os="none",not(feature="emergency-boot"),not(test)))]
            writeln!(out,"owned_storage_active: {}",x86_64::owned_storage_active())?;
            #[cfg(all(feature="hw-mtss-kthreads",target_os="none",not(feature="emergency-boot"),not(test)))]
            writeln!(out,"kernel_workers_active: {}",x86_64::kthreads::active())?;
            writeln!(out,"io_wait_slots: {}",kernel.io_wait_slots.count())?;
            #[cfg(feature="qfs-mtss-workers")]
            writeln!(out,"storage_wait_slots: {}",kernel.storage_wait_slots.count())?;
            #[cfg(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test)))]
            {
                writeln!(out,"hardware_local_quantum_continuations: {}",x86_64::local_continuations())?;
                let (migrations,peak)=x86_64::diagnostic_smp_totals();
                let (wakes,fallbacks)=x86_64::diagnostic_wakes();
                writeln!(out,"hardware_wake_ipis: {}\nhardware_wake_fallbacks: {}",wakes,fallbacks)?;
                let (suppressed,batches,singletons)=x86_64::diagnostic_coordination();
                writeln!(out,"hardware_wake_suppressed: {}\nhardware_batches: {}\nhardware_singleton_batches: {}",suppressed,batches,singletons)?;
                writeln!(out,"hardware_lifetime_migrations: {}\nhardware_lifetime_peak_parallel: {}",migrations,peak)?;
            }
            for (id,state) in kernel.core_states.iter().enumerate().filter(|(_,s)|s.online) {
                let (user,idle)=x86_64::diagnostic_cpu_time(id);
                writeln!(out,"cpu{}_runtime_user_preemptions: {}",id,kernel.mtss_cpu_preemptions(id))?;
                #[cfg(all(feature="hw-mtss-kthreads",target_os="none",not(feature="emergency-boot"),not(test)))]
                {let (queued,slices,preemptions,completed)=x86_64::kthreads::diagnostic(id);writeln!(out,"cpu{}_kthreads: queued={} slices={} preemptions={} completed={}",id,queued,slices,preemptions,completed)?;}
                writeln!(out,"cpu{}_fast_getpid: {}",id,x86_64::diagnostic_fast_getpid(id))?;
                #[cfg(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test)))]
                writeln!(out,"cpu{}_numa_node: {}",id,x86_64::executor_node(id))?;
                #[cfg(all(feature="hw-mtss-pmu",target_os="none",not(feature="emergency-boot"),not(test)))]
                {let (mode,tsc,instructions,cycles)=x86_64::perf::diagnostic(id);writeln!(out,"cpu{}_perf: mode={} tsc_ticks={} instructions={} core_cycles={}",id,mode,tsc,instructions,cycles)?;}
                let (waits,yields,pid)=x86_64::diagnostic_polling(id);
                writeln!(out,"cpu{}_poll: wait4_nohang={} yield={} last_poll_pid={}",id,waits,yields,pid)?;
                write!(out,"cpu{}: dispatch_cycles={} idle_cycles={} user_ns={} hlt_idle_ns={} queued={}",id,state.local_ticks,state.idle_ticks,user,idle,kernel.mtss_scheduler.queued_on(id))?;
                #[cfg(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test)))]
                {
                    let (dispatch,preempt,local)=x86_64::diagnostic_cpu_counts(id);
                    if id!=0{write!(out," lapic_reload={}",x86_64::diagnostic_timer_reload(id))?;}
                    #[cfg(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test)))]
                    {let (deadline,oneshot)=x86_64::diagnostic_timer_arms(id);write!(out," tsc_deadline_arms={} lapic_oneshot_arms={}",deadline,oneshot)?;}
                    write!(out," hw_lifetime_dispatches={} hw_lifetime_preemptions={}",dispatch,preempt)?;
                    if let Some(local)=local {write!(out," hw_lifetime_local_syscalls={}",local)?;}
                }
                #[cfg(all(feature="qfs-mtss-workers",target_os="none",not(feature="emergency-boot"),not(test)))]
                {
                    let (jobs,ns)=x86_64::diagnostic_storage_work(id);
                    write!(out," storage_jobs={} storage_ns={}",jobs,ns)?;
                }
                writeln!(out)?;
            }
            writeln!(out,"syscall_histogram:")?;
            for n in 0..x86_64::SYSCALL_BUCKETS {
                let count=x86_64::diagnostic_syscall_count(n);
                if count!=0{writeln!(out,"  {} {:?}: {}",n,crate::kernel::syscall::SyscallNumber::from_raw(n as u64),count)?;}
            }
            writeln!(out,"  out_of_range: {}",x86_64::diagnostic_other_syscalls())
        }
        Node::Qfs=>{
            match &kernel.root_fs {
                RootFileSystem::Qfs(qfs)=>{
                    use super::FileSystem;
                    let sb=qfs.super_block();
                    writeln!(out,"root_filesystem: qfs\nblock_backed: {}\nread_only: {}\ndevice_id: {}\nsector_size: {}\nvolume_sectors: {}",qfs.block_device().is_some(),sb.read_only,sb.device,sb.block_size,sb.total_blocks)?;
                    if let Some((total,free,inodes,free_inodes))=qfs.usage(){
                        writeln!(out,"data_sectors: {}\nfree_data_sectors: {}\ninodes: {}\nfree_inodes: {}",total,free,inodes,free_inodes)?;
                    } else {writeln!(out,"allocation_accounting: unavailable")?;}
                    let (a,b,c,d,e)=qfs.cached_table_counts();
                    writeln!(out,"cached_book_headers: {}\ncached_book_index: {}\ncached_chapter_index: {}\ncached_inode_records: {}\ncached_journal_records: {}",a,b,c,d,e)?;
                    #[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
                    {let (submitted,completed,elapsed)=x86_64::qfs_background_diagnostics();writeln!(out,"background_submitted: {}\nbackground_completed: {}\nbackground_execution_ns: {}",submitted,completed,elapsed)?;}
                    #[cfg(feature="nvme-parallel-io")]
                    for lane in 0..4{if let Some((submitted,completed,peak,lists))=x86_64::nvme::runtime_queue_diagnostics(lane){
                        writeln!(out,"nvme_queue{}: submitted={} completed={} peak_depth={} prp_list_commands={}",lane+1,submitted,completed,peak,lists)?;
                    }}
                    let (pending,sequential)=qfs.diagnostic_pending();
                    if let Some((slots,bytes,error))=pending {writeln!(out,"writeback_pending_slots: {}\nwriteback_pending_bytes: {}\nwriteback_error: {}",slots,bytes,error)?;}
                    else {writeln!(out,"writeback: disabled")?;}
                    if let Some((bytes,error))=sequential {writeln!(out,"sequential_pending_bytes: {}\nsequential_error: {}",bytes,error)?;}
                    else {writeln!(out,"sequential_staging: disabled")?;}
                    #[cfg(feature="qfs-performance")]
                    {let (writes,merges,commits,bytes)=qfs.diagnostic_staging();writeln!(out,"staged_writes: {}\nstaged_merges: {}\nstaged_commits: {}\nstaged_committed_bytes: {}",writes,merges,commits,bytes)?;}
                    Ok(())
                }
                RootFileSystem::Ext4(_)=>writeln!(out,"root_filesystem: ext4\nqfs_root: unavailable"),
            }
        }
        Node::Rng=>x86_64::rng::diagnostics(out),
        Node::AmdPstate=>x86_64::pstate::diagnostics(out),
        Node::CpuFreq=>x86_64::cpufreq::diagnostics(out),
        Node::Acpi=>x86_64::acpi::diagnostics(out),
        Node::AcpiNamespace=>x86_64::acpi::namespace_diagnostics(out),
        Node::CpuIdle=>x86_64::cpuidle::diagnostics(out),
        Node::Graphics=>crate::kernel::graphics::diagnostics(out),
        Node::Audio=>crate::kernel::audio::diagnostics(out),
        Node::Input=>crate::kernel::input::diagnostics(out),
        Node::Dma=>crate::kernel::dma::diagnostics(out),
        Node::Network=>crate::kernel::services::network::diagnostics(out,
            kernel.service_owner(crate::kernel::services::registry::ServiceId::Networkd).is_some()),
        Node::Restart=>{
            writeln!(out,"runtime_generation: {}",kernel.runtime_generation())?;
            writeln!(out,"restart_pending: {}",kernel.runtime_restart_pending())?;
            writeln!(out,"mode: same-image-runtime")?;
            writeln!(out,"full_boot_enabled: {}",cfg!(feature="full-boot"))?;
            writeln!(out,"mtss_initialized: {}",kernel.mtss_initialized)?;
            writeln!(out,"runtime_image_present: {}",kernel.boot_runtime_image.is_some())?;
            writeln!(out,"pid1_syscall_seen: {}",kernel.pid1_syscall_seen)?;
            writeln!(out,"uptime_ns: {}",KERNEL_TIME.now().as_nanos())
        }
        _=>Err(fmt::Error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn namespace_is_read_only_and_stable() {
        let p=Path::new("/proc/meminfo").unwrap();
        let node=Node::lookup(p.as_str()).unwrap();
        assert_eq!(Node::from_inode(node.inode()),Some(node));
        assert_eq!(node.metadata().permissions.bits(),0o444);
        assert_eq!(open(p,OpenFlags::WRONLY).err(),Some(VfsError::ReadOnly));
        assert_eq!(open(p,OpenFlags::DIRECTORY).err(),Some(VfsError::NotDirectory));
        assert_eq!(Node::lookup("/proc/meminfo/x"),Err(VfsError::NotDirectory));
        assert_eq!(Node::lookup("/proc/missing"),Err(VfsError::NotFound));
        let mut entries=[DirEntry::empty();17];
        assert_eq!(readdir(Node::Root,0,&mut entries).unwrap(),17);
        for path in ["/proc/audio","/proc/input","/proc/network","/proc/dma"] { let n=Node::lookup(path).unwrap(); assert_eq!(Node::from_inode(n.inode()),Some(n)); }
        assert_eq!(readdir(Node::Kernel,0,&mut entries).unwrap(),1);
        assert_eq!(entries[0].name(),"restart");
    }
    #[test]
    fn snapshot_partial_reads_and_eof() {
        let mut s=Snapshot(Vec::new());
        write!(&mut s,"abcdef").unwrap();
        let mut buf=[0u8;3];
        assert_eq!(s.read(0,&mut buf),3);assert_eq!(&buf,b"abc");
        assert_eq!(s.read(3,&mut buf),3);assert_eq!(&buf,b"def");
        assert_eq!(s.read(6,&mut buf),0);
        assert_eq!(s.read(u64::MAX,&mut buf),0);
    }
    #[test]
    fn mountpoint_listing_shadows_disk_proc() {
        let disk=["a","proc","b"];
        let mut out=[DirEntry::empty();3];
        let n=root_readdir(0,&mut out,|i,e|{
            if let Some(name)=disk.get(i){e[0]=DirEntry::new(InodeId::new(10+i as u64),InodeKind::Directory,name)?;Ok(1)}else{Ok(0)}
        }).unwrap();
        assert_eq!(n,3);
        assert_eq!([out[0].name(),out[1].name(),out[2].name()],["proc","a","b"]);
    }
    #[test]
    fn final_descriptor_close_releases_snapshot() {
        let mut table=super::super::FileTable::<2>::new();
        let file=open(Path::new("/proc/uptime").unwrap(),OpenFlags::RDONLY).unwrap();
        let id=table.insert_proc_snapshot(file,Snapshot(Vec::new())).unwrap();
        table.increment_ref_count(id).unwrap();
        assert!(table.close(id).unwrap().is_none());
        assert!(table.proc_snapshot(id).is_some());
        assert!(table.close(id).unwrap().is_some());
        assert!(table.proc_snapshot(id).is_none());
    }
}
