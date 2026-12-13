//! Minimal ACPI MADT discovery for x86_64 hardware interrupt bring-up.

use crate::arch::x86_64::boot::BootInfo;
use core::{mem, ptr};

const RSDP_SIGNATURE: &[u8; 8] = b"RSD PTR ";
const MADT_SIGNATURE: &[u8; 4] = b"APIC";
const MAX_LOCAL_APICS: usize = 32;
const MAX_IO_APICS: usize = 8;
const MAX_ISO: usize = 16;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct RsdpV1 {
    signature: [u8; 8],
    checksum: u8,
    oem_id: [u8; 6],
    revision: u8,
    rsdt_address: u32,
}
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct RsdpV2 {
    v1: RsdpV1,
    length: u32,
    xsdt_address: u64,
    extended_checksum: u8,
    reserved: [u8; 3],
}
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct SdtHeader {
    signature: [u8; 4],
    length: u32,
    revision: u8,
    checksum: u8,
    oem_id: [u8; 6],
    oem_table_id: [u8; 8],
    oem_revision: u32,
    creator_id: u32,
    creator_revision: u32,
}
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct MadtHeader {
    sdt: SdtHeader,
    local_apic_address: u32,
    flags: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MadtLocalApic {
    pub processor_id: u8,
    pub apic_id: u8,
    pub flags: u32,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MadtIoApic {
    pub id: u8,
    pub address: u32,
    pub gsi_base: u32,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MadtInterruptOverride {
    pub bus: u8,
    pub source_irq: u8,
    pub gsi: u32,
    pub flags: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MadtInfo {
    pub local_apic_address: u64,
    pub flags: u32,
    local_apics: [Option<MadtLocalApic>; MAX_LOCAL_APICS],
    local_apic_count: usize,
    io_apics: [Option<MadtIoApic>; MAX_IO_APICS],
    io_apic_count: usize,
    overrides: [Option<MadtInterruptOverride>; MAX_ISO],
    override_count: usize,
}

impl MadtInfo {
    pub const fn empty(local_apic_address: u64, flags: u32) -> Self {
        Self {
            local_apic_address,
            flags,
            local_apics: [None; MAX_LOCAL_APICS],
            local_apic_count: 0,
            io_apics: [None; MAX_IO_APICS],
            io_apic_count: 0,
            overrides: [None; MAX_ISO],
            override_count: 0,
        }
    }
    pub const fn local_apics(&self) -> &[Option<MadtLocalApic>; MAX_LOCAL_APICS] {
        &self.local_apics
    }
    pub const fn local_apic_count(&self) -> usize {
        self.local_apic_count
    }
    pub const fn io_apics(&self) -> &[Option<MadtIoApic>; MAX_IO_APICS] {
        &self.io_apics
    }
    pub const fn io_apic_count(&self) -> usize {
        self.io_apic_count
    }
    pub const fn interrupt_overrides(&self) -> &[Option<MadtInterruptOverride>; MAX_ISO] {
        &self.overrides
    }
    pub const fn interrupt_override_count(&self) -> usize {
        self.override_count
    }
    pub fn override_for_irq(&self, irq: u8) -> Option<MadtInterruptOverride> {
        let mut i = 0;
        while i < self.override_count {
            if let Some(e) = self.overrides[i] {
                if e.source_irq == irq {
                    return Some(e);
                }
            }
            i += 1;
        }
        None
    }
    fn push_local_apic(&mut self, e: MadtLocalApic) {
        if self.local_apic_count < MAX_LOCAL_APICS {
            self.local_apics[self.local_apic_count] = Some(e);
            self.local_apic_count += 1;
        }
    }
    fn push_io_apic(&mut self, e: MadtIoApic) {
        if self.io_apic_count < MAX_IO_APICS {
            self.io_apics[self.io_apic_count] = Some(e);
            self.io_apic_count += 1;
        }
    }
    fn push_override(&mut self, e: MadtInterruptOverride) {
        if self.override_count < MAX_ISO {
            self.overrides[self.override_count] = Some(e);
            self.override_count += 1;
        }
    }
}

pub fn discover(boot_info: &BootInfo) -> Option<MadtInfo> {
    unsafe { discover_inner(boot_info.rsdp?.0, boot_info.hhdm_offset?) }
}
unsafe fn discover_inner(rsdp_physical: u64, hhdm: u64) -> Option<MadtInfo> {
    let rsdp = phys_ptr::<RsdpV1>(rsdp_physical, hhdm);
    let r1 = read_unaligned(rsdp)?;
    if &r1.signature != RSDP_SIGNATURE || !checksum_ok(rsdp as *const u8, mem::size_of::<RsdpV1>())
    {
        return None;
    }
    let mut root = r1.rsdt_address as u64;
    let mut xsdt = false;
    if r1.revision >= 2 {
        let r2 = read_unaligned(phys_ptr::<RsdpV2>(rsdp_physical, hhdm))?;
        if r2.length as usize >= mem::size_of::<RsdpV2>()
            && checksum_ok(rsdp as *const u8, r2.length as usize)
            && r2.xsdt_address != 0
        {
            root = r2.xsdt_address;
            xsdt = true;
        }
    }
    find_madt(root, hhdm, xsdt)
}
unsafe fn find_madt(root_physical: u64, hhdm: u64, xsdt: bool) -> Option<MadtInfo> {
    let hp = phys_ptr::<SdtHeader>(root_physical, hhdm);
    let h = read_unaligned(hp)?;
    let len = h.length as usize;
    if len < mem::size_of::<SdtHeader>() || !checksum_ok(hp as *const u8, len) {
        return None;
    }
    let es = if xsdt { 8usize } else { 4usize };
    let count = (len - mem::size_of::<SdtHeader>()) / es;
    let base = (hp as usize + mem::size_of::<SdtHeader>()) as *const u8;
    let mut i = 0;
    while i < count {
        let phys = if xsdt {
            ptr::read_unaligned(base.add(i * es) as *const u64)
        } else {
            ptr::read_unaligned(base.add(i * es) as *const u32) as u64
        };
        let thp = phys_ptr::<SdtHeader>(phys, hhdm);
        if let Some(th) = read_unaligned(thp) {
            let tl = th.length as usize;
            if th.signature == *MADT_SIGNATURE
                && tl >= mem::size_of::<MadtHeader>()
                && checksum_ok(thp as *const u8, tl)
            {
                return parse_madt(phys, hhdm);
            }
        }
        i += 1;
    }
    None
}
unsafe fn parse_madt(madt_physical: u64, hhdm: u64) -> Option<MadtInfo> {
    let mp = phys_ptr::<MadtHeader>(madt_physical, hhdm);
    let m = read_unaligned(mp)?;
    let table_len = m.sdt.length as usize;
    let mut info = MadtInfo::empty(m.local_apic_address as u64, m.flags);
    let mut off = mem::size_of::<MadtHeader>();
    let base = mp as *const u8;
    while off + 2 <= table_len {
        let ty = ptr::read_unaligned(base.add(off));
        let len = ptr::read_unaligned(base.add(off + 1)) as usize;
        if len < 2 || off + len > table_len {
            break;
        }
        match ty {
            0 if len >= 8 => info.push_local_apic(MadtLocalApic {
                processor_id: ptr::read_unaligned(base.add(off + 2)),
                apic_id: ptr::read_unaligned(base.add(off + 3)),
                flags: ptr::read_unaligned(base.add(off + 4) as *const u32),
            }),
            1 if len >= 12 => info.push_io_apic(MadtIoApic {
                id: ptr::read_unaligned(base.add(off + 2)),
                address: ptr::read_unaligned(base.add(off + 4) as *const u32),
                gsi_base: ptr::read_unaligned(base.add(off + 8) as *const u32),
            }),
            2 if len >= 10 => info.push_override(MadtInterruptOverride {
                bus: ptr::read_unaligned(base.add(off + 2)),
                source_irq: ptr::read_unaligned(base.add(off + 3)),
                gsi: ptr::read_unaligned(base.add(off + 4) as *const u32),
                flags: ptr::read_unaligned(base.add(off + 8) as *const u16),
            }),
            5 if len >= 12 => {
                let addr = ptr::read_unaligned(base.add(off + 4) as *const u64);
                if addr != 0 {
                    info.local_apic_address = addr;
                }
            }
            _ => {}
        }
        off += len;
    }
    Some(info)
}
unsafe fn read_unaligned<T: Copy>(p: *const T) -> Option<T> {
    if p.is_null() {
        None
    } else {
        Some(ptr::read_unaligned(p))
    }
}
const fn phys_ptr<T>(physical: u64, hhdm: u64) -> *const T {
    physical.saturating_add(hhdm) as *const T
}
unsafe fn checksum_ok(p: *const u8, len: usize) -> bool {
    let mut sum = 0u8;
    let mut i = 0;
    while i < len {
        sum = sum.wrapping_add(ptr::read_unaligned(p.add(i)));
        i += 1;
    }
    sum == 0
}


// Late ACPI discovery runs after Mirage has replaced the bootloader's page
// tables. Reserved firmware ranges (including the BIOS RSDP) need not be
// mapped in the HHDM. Use a checked read-only mapping for every table, not
// an unchecked physical + HHDM pointer.
#[cfg(all(feature="hw-mtss-clock",target_os="none",not(test),not(feature="emergency-boot")))]
pub(super) fn hpet_address(boot:&BootInfo)->Option<u64>{
    use crate::kernel::mmio::{map_mmio,MmioFlags,PhysAddr};

    fn firmware_bytes(physical:u64,len:usize)->Option<&'static [u8]>{
        if physical==0||len==0||len>65536{return None;}
        let end=physical.checked_add(len as u64)?;
        // Avoid truncation by the x86-64 PTE address mask.
        if end>(1u64<<52){return None;}
        // The mapping is supervisor-only, read-only and NX. map_mmio
        // verifies each page before we construct a slice; the boot-only
        // aliases remain mapped for the lifetime of the kernel.
        let region=map_mmio(PhysAddr(physical),len,MmioFlags::READ).ok()?;
        Some(unsafe{core::slice::from_raw_parts(region.virt.0 as *const u8,len)})
    }

    let physical=boot.rsdp?.0;
    crate::kprintln!("[clock] HPET ACPI discovery RSDP physical={:#x}",physical);
    discover_hpet(physical,firmware_bytes)
}

// Pure bounded table parser, shared with host tests. The callback must
// establish a readable mapping for the entire requested byte span.
#[cfg(any(test,all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"))))]
fn discover_hpet<'a>(
    physical:u64,mut read:impl FnMut(u64,usize)->Option<&'a [u8]>,
)->Option<u64>{
    fn u32_at(bytes:&[u8],offset:usize)->Option<u32>{
        Some(u32::from_le_bytes(bytes.get(offset..offset+4)?.try_into().ok()?))
    }
    fn u64_at(bytes:&[u8],offset:usize)->Option<u64>{
        Some(u64::from_le_bytes(bytes.get(offset..offset+8)?.try_into().ok()?))
    }
    fn checksum(bytes:&[u8])->bool{
        bytes.iter().fold(0u8,|sum,&byte|sum.wrapping_add(byte))==0
    }
    let r1=read(physical,20)?.get(..20)?;
    if r1.get(..8)?!=b"RSD PTR "||!checksum(r1){return None;}
    let mut root=u32_at(r1,16)? as u64;
    let mut width=4;
    if r1[15]>=2{
        // ACPI 2+ is optional if the checked ACPI 1 RSDT is usable.
        if let Some(r2)=read(physical,36).and_then(|b|b.get(..36)){
            if let Some(len)=u32_at(r2,20).map(|n|n as usize).filter(|n|(36..=4096).contains(n)){
                if let Some(full)=read(physical,len).and_then(|b|b.get(..len)){
                    if checksum(full){
                        if let Some(xsdt)=u64_at(full,24).filter(|n|*n!=0){
                            root=xsdt;width=8;
                        }
                    }
                }
            }
        }
    }
    if root==0{return None;}
    let header=read(root,36)?.get(..36)?;
    let len=u32_at(header,4)? as usize;
    let expected=if width==8{b"XSDT"}else{b"RSDT"};
    if header.get(..4)?!=expected||!(36..=65536).contains(&len)||
        (len-36)%width!=0{return None;}
    let table=read(root,len)?.get(..len)?;
    if !checksum(table){return None;}
    // Limit boot-only mappings even for a malformed oversized root list.
    for entry in table[36..].chunks_exact(width).take(1024){
        let address=if width==8{u64_at(entry,0)?}else{u32_at(entry,0)? as u64};
        if address==0{continue;}
        let Some(header)=read(address,36).and_then(|b|b.get(..36))else{continue;};
        if header.get(..4)!=Some(b"HPET".as_slice()){continue;}
        let len=u32_at(header,4)? as usize;
        if !(56..=4096).contains(&len){continue;}
        let Some(raw)=read(address,len).and_then(|b|b.get(..len))else{continue;};
        if !checksum(raw){continue;}
        // GAS: system memory, zero bit offset, naturally aligned address.
        if raw[40]!=0||raw[42]!=0{continue;}
        let base=u64_at(raw,44)?;
        if base!=0&&base&7==0&&base.checked_add(4096).is_some_and(|end|end<=1u64<<52){
            return Some(base);
        }
    }
    None
}

#[cfg(test)]
mod hpet_discovery_tests{
    use super::discover_hpet;

    fn seal(bytes:&mut [u8],offset:usize){
        bytes[offset]=0;
        bytes[offset]=0u8.wrapping_sub(bytes.iter().fold(0u8,|sum,&b|sum.wrapping_add(b)));
    }

    #[test]
    fn late_hpet_discovery_maps_all_spans_and_skips_unreadable_entry(){
        // BIOS RSDP deliberately outside the normal RAM direct map.
        let rsdp_addr=0xf59e0u64;
        // Headers straddle page boundaries.
        let root_addr=0x1feff0u64;
        let hpet_addr=0x200ff0u64;
        let mut rsdp=[0u8;20];
        rsdp[..8].copy_from_slice(b"RSD PTR ");
        rsdp[16..20].copy_from_slice(&(root_addr as u32).to_le_bytes());
        seal(&mut rsdp,8);
        let mut root=[0u8;44];
        root[..4].copy_from_slice(b"RSDT");
        root[4..8].copy_from_slice(&44u32.to_le_bytes());
        root[36..40].copy_from_slice(&0x1234u32.to_le_bytes());
        root[40..44].copy_from_slice(&(hpet_addr as u32).to_le_bytes());
        seal(&mut root,9);
        let mut hpet=[0u8;56];
        hpet[..4].copy_from_slice(b"HPET");
        hpet[4..8].copy_from_slice(&56u32.to_le_bytes());
        hpet[44..52].copy_from_slice(&0xfed00000u64.to_le_bytes());
        seal(&mut hpet,9);
        let read=|address,len|{
            let bytes:&[u8]=if address==rsdp_addr{&rsdp}
                else if address==root_addr{&root}
                else if address==hpet_addr{&hpet}
                else{return None;};
            bytes.get(..len)
        };
        assert_eq!(discover_hpet(rsdp_addr,read),Some(0xfed00000));
        // No direct-map fallback or unchecked dereference on failure.
        assert_eq!(discover_hpet(rsdp_addr,|_,_|None),None);
        assert_eq!(discover_hpet(rsdp_addr,|address,len|
            if address==hpet_addr&&len>36{None}else{read(address,len)}),None);
    }

    #[test]
    fn late_hpet_discovery_rejects_invalid_root_checksum(){
        let mut rsdp=[0u8;20];
        rsdp[..8].copy_from_slice(b"RSD PTR ");
        rsdp[16..20].copy_from_slice(&0x1000u32.to_le_bytes());
        seal(&mut rsdp,8);
        let mut root=[0u8;40];
        root[..4].copy_from_slice(b"RSDT");
        root[4..8].copy_from_slice(&40u32.to_le_bytes());
        root[36..40].copy_from_slice(&0x2000u32.to_le_bytes());
        seal(&mut root,9);
        root[10]^=1;
        assert_eq!(discover_hpet(0xf59e0,|address,len|{
            let bytes:&[u8]=match address{0xf59e0=>&rsdp,0x1000=>&root,_=>panic!("unverified child table")};
            bytes.get(..len)
        }),None);
    }
}
