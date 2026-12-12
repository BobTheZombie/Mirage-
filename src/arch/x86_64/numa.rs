//! Bounded ACPI SRAT discovery and logical CPU locality. Firmware tables are
//! explicitly mapped read-only; absence or malformed input leaves UMA policy.
use crate::arch::x86_64::boot::{BootInfo,MemoryRegionKind};
use crate::kernel::{mmio::{map_mmio,MmioFlags,PhysAddr},sync::SpinLock};
use mirage_mtss::mtss::MAX_EXECUTORS;

const MAX_TABLE_BYTES:usize=1024*1024;
const MAX_MEMORY_RANGES:usize=128;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct CpuAffinity{apic:u32,node:u32}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct MemoryAffinity{base:u64,length:u64,node:u32}
#[derive(Clone,Copy)]
struct Topology{
    cpus:[Option<CpuAffinity>;MAX_EXECUTORS],
    memory:[Option<MemoryAffinity>;MAX_MEMORY_RANGES],
}
impl Topology{
    const fn empty()->Self{Self{cpus:[None;MAX_EXECUTORS],memory:[None;MAX_MEMORY_RANGES]}}
    fn add_cpu(&mut self,apic:u32,node:u32)->Option<()>{
        if let Some(existing)=self.cpus.iter().flatten().find(|c|c.apic==apic){
            return (existing.node==node).then_some(());
        }
        *self.cpus.iter_mut().find(|s|s.is_none())?=Some(CpuAffinity{apic,node});Some(())
    }
    fn add_memory(&mut self,base:u64,length:u64,node:u32)->Option<()>{
        if length==0{return Some(());}
        base.checked_add(length)?;
        *self.memory.iter_mut().find(|s|s.is_none())?=Some(MemoryAffinity{base,length,node});Some(())
    }
    fn node(&self,apic:u32)->Option<u32>{self.cpus.iter().flatten().find(|c|c.apic==apic).map(|c|c.node)}
}
static TOPOLOGY:SpinLock<Topology>=SpinLock::new(Topology::empty());
fn u32_at(b:&[u8],i:usize)->Option<u32>{Some(u32::from_le_bytes(b.get(i..i+4)?.try_into().ok()?))}
fn u64_at(b:&[u8],i:usize)->Option<u64>{Some(u64::from_le_bytes(b.get(i..i+8)?.try_into().ok()?))}
fn checksum(b:&[u8])->bool{b.iter().fold(0u8,|a,v|a.wrapping_add(*v))==0}
fn parse_srat(bytes:&[u8])->Option<Topology>{
    if bytes.len()<48 || bytes.get(..4)?!=b"SRAT" || u32_at(bytes,4)? as usize!=bytes.len() || !checksum(bytes){return None;}
    let mut topology=Topology::empty();
    let mut off=48;
    while off<bytes.len(){
        let length=*bytes.get(off+1)? as usize;
        if length<2{return None;}
        let entry=bytes.get(off..off.checked_add(length)?)?;
        match entry[0] {
            0 if length>=16 => {
                if u32_at(entry,4)?&1!=0{
                    let node=entry[2] as u32|((entry[9] as u32)<<8)|((entry[10] as u32)<<16)|((entry[11] as u32)<<24);
                    topology.add_cpu(entry[3] as u32,node)?;
                }
            }
            2 if length>=24 => {
                if u32_at(entry,12)?&1!=0{topology.add_cpu(u32_at(entry,8)?,u32_at(entry,4)?)?;}
            }
            1 if length>=40 => {
                if u32_at(entry,28)?&1!=0{topology.add_memory(u64_at(entry,8)?,u64_at(entry,16)?,u32_at(entry,2)?)?;}
            }
            _=>{}
        }
        off+=length;
    }
    Some(topology)
}
// Accept only firmware-owned ranges represented in the boot map. Do not
// dereference an arbitrary firmware pointer in the kernel direct map.
fn firmware_bytes(info:&BootInfo,phys:u64,len:usize)->Option<&'static [u8]>{
    if phys==0||len==0||len>MAX_TABLE_BYTES{return None;}
    let end=phys.checked_add(len as u64)?;
    let map=info.memory_map?;
    let mut pos=phys;
    while pos<end{
        let mut next=pos;
        for i in 0..map.len(){
            let Some(e)=map.entry(i) else{continue;};
            if !matches!(e.kind,MemoryRegionKind::Reserved|MemoryRegionKind::AcpiReclaimable|MemoryRegionKind::AcpiNvs|MemoryRegionKind::BootloaderReclaimable){continue;}
            let Some(limit)=e.base.0.checked_add(e.length) else{continue;};
            if pos>=e.base.0 && pos<limit{next=next.max(limit.min(end));}
        }
        if next==pos{return None;}pos=next;
    }
    let mapped=map_mmio(PhysAddr(phys),len,MmioFlags::READ).ok()?;
    Some(unsafe{core::slice::from_raw_parts(mapped.virt.0 as *const u8,len)})
}
fn table(info:&BootInfo,phys:u64)->Option<&'static [u8]>{
    let header=firmware_bytes(info,phys,36)?;
    let len=u32_at(header,4)? as usize;
    if len<36{return None;}
    let b=firmware_bytes(info,phys,len)?;
    checksum(b).then_some(b)
}
fn discover_inner(info:&BootInfo)->Option<Topology>{
    let raw=info.rsdp?.0;
    let phys=if raw>=0xffff_8000_0000_0000{raw.checked_sub(info.hhdm_offset?)?}else{raw};
    let r=firmware_bytes(info,phys,20)?;
    if r.get(..8)?!=b"RSD PTR "||!checksum(r){return None;}
    let mut root=u32_at(r,16)? as u64;
    let mut width=4;
    if r[15]>=2 {
        if let Some(ext)=firmware_bytes(info,phys,36){
            let len=u32_at(ext,20)? as usize;
            if (36..=4096).contains(&len){
                if let Some(full)=firmware_bytes(info,phys,len){
                    if checksum(full){let xsdt=u64_at(full,24)?;if xsdt!=0{root=xsdt;width=8;}}
                }
            }
        }
    }
    let root=table(info,root)?;
    if (width==8 && root.get(..4)?!=b"XSDT")||(width==4&&root.get(..4)?!=b"RSDT"){return None;}
    if (root.len()-36)%width!=0{return None;}
    for entry in root[36..].chunks_exact(width).take(1024){
        let phys=if width==8{u64_at(entry,0)?}else{u32_at(entry,0)? as u64};
        let Some(header)=firmware_bytes(info,phys,36)else{continue;};
        if header.get(..4)==Some(&b"SRAT"[..]){return parse_srat(table(info,phys)?);}
    }
    None
}
pub(super) fn discover(info:&BootInfo){
    if let Some(t)=discover_inner(info){
        let cpus=t.cpus.iter().flatten().count();
        let memory=t.memory.iter().flatten().count();
        *TOPOLOGY.lock()=t;
        crate::kprintln!("[NUMA] SRAT CPU affinities={} memory ranges={}",cpus,memory);
    }else{crate::kprintln!("[NUMA] SRAT unavailable; using UMA scheduler domain");}
}
pub(super) fn node_for_apic(id:u32)->u32{TOPOLOGY.lock().node(id).unwrap_or(0)}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn parses_xapic_x2apic_and_memory_affinity(){
        let mut b=[0u8;128];
        b[..4].copy_from_slice(b"SRAT");
        b[4..8].copy_from_slice(&128u32.to_le_bytes());
        b[48]=0;b[49]=16;b[50]=3;b[51]=7;b[52]=1;
        b[64]=2;b[65]=24;b[68..72].copy_from_slice(&9u32.to_le_bytes());
        b[72..76].copy_from_slice(&1024u32.to_le_bytes());b[76]=1;
        b[88]=1;b[89]=40;b[90..94].copy_from_slice(&9u32.to_le_bytes());
        b[96..104].copy_from_slice(&0x100000u64.to_le_bytes());
        b[104..112].copy_from_slice(&0x200000u64.to_le_bytes());b[116]=1;
        b[9]=0u8.wrapping_sub(b.iter().fold(0u8,|a,v|a.wrapping_add(*v)));
        let t=parse_srat(&b).unwrap();
        assert_eq!(t.node(7),Some(3));assert_eq!(t.node(1024),Some(9));
        assert_eq!(t.memory[0].unwrap().length,0x200000);
        b[49]=0;assert!(parse_srat(&b).is_none());
    }
}
