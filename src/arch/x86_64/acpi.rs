//! Read-only ACPI firmware service. No AML side effects or interrupt routing.
use crate::arch::x86_64::boot::BootInfo;
use crate::kernel::sync::SpinLock;
use mirage_acpi::{aml::{Namespace,Value,decode_cst},catalog::Catalog,power::summarize_madt};
use core::fmt::Write;

struct Firmware {
    catalog: Catalog<'static>,
    namespace: Namespace<'static>,
}
static FIRMWARE: SpinLock<Option<Firmware>> = SpinLock::new(None);
static STATUS: SpinLock<&'static str> = SpinLock::new("disabled");

#[cfg(all(feature="hw-acpi",target_os="none",not(test),not(feature="emergency-boot")))]
fn firmware_bytes(info:&BootInfo,phys:u64,len:usize,budget:&mut u64)->Option<&'static [u8]>{
    use crate::arch::x86_64::boot::MemoryRegionKind;
    use crate::kernel::mmio::{map_mmio,page_span_len,MmioFlags,PhysAddr};
    if phys==0 || len==0 || len>2*1024*1024{return None;}
    let end=phys.checked_add(len as u64)?;
    if end>1u64<<52{return None;}
    let map=info.memory_map?;
    let mut pos=phys;
    while pos<end {
        let mut next=pos;
        for i in 0..map.len(){
            let Some(e)=map.entry(i) else{continue;};
            if !matches!(e.kind,MemoryRegionKind::Reserved|MemoryRegionKind::AcpiReclaimable|MemoryRegionKind::AcpiNvs|MemoryRegionKind::BootloaderReclaimable){continue;}
            let Some(limit)=e.base.0.checked_add(e.length) else{continue;};
            if pos>=e.base.0 && pos<limit{next=next.max(limit.min(end));}
        }
        if next==pos{return None;}
        pos=next;
    }
    // Charge even failed mappings and header probes; limit kernel VA/PTE usage.
    let (_,_,span)=page_span_len(PhysAddr(phys),len).ok()?;
    *budget=budget.checked_sub(span)?;
    let region=map_mmio(PhysAddr(phys),len,MmioFlags::READ).ok()?;
    Some(unsafe{core::slice::from_raw_parts(region.virt.0 as *const u8,len)})
}
pub(super) fn initialize(info:&BootInfo){
    #[cfg(all(feature="hw-acpi",target_os="none",not(test),not(feature="emergency-boot")))]
    {
        let Some(raw)=info.rsdp.map(|x|x.0) else{*STATUS.lock()="no-rsdp";return;};
        let phys=if raw>=0xffff_8000_0000_0000{
            let Some(p)=info.hhdm_offset.and_then(|off|raw.checked_sub(off)) else{*STATUS.lock()="invalid-rsdp-pointer";return;};p
        }else{raw};
        let mut budget=12*1024*1024;
        let catalog=match Catalog::discover(phys,|a,n|firmware_bytes(info,a,n,&mut budget)){
            Ok(c)=>c,Err(_)=>{*STATUS.lock()="invalid-or-unmapped-root";return;}
        };
        let mut namespace=Namespace::new();
        let dsdt=catalog.power.and_then(|p|catalog.tables.iter().find(|t|t.address==p.dsdt&&&t.header.signature==b"DSDT"));
        if let Some(t)=dsdt{let _=namespace.load_table(t.bytes,t.address);}
        for t in catalog.tables.iter().filter(|t|&t.header.signature==b"SSDT"){
            let _=namespace.load_table(t.bytes,t.address);
        }
        let status=if dsdt.is_some()&&catalog.unavailable==0&&!catalog.limited{"validated"}else{"partial"};
        crate::kprintln!("[ACPI] {} tables={} namespace_objects={} partial_AML_tables={}",status,catalog.tables.len(),namespace.objects.len(),namespace.report.partial_tables);
        *FIRMWARE.lock()=Some(Firmware{catalog,namespace});
        *STATUS.lock()=status;
    }
    #[cfg(not(all(feature="hw-acpi",target_os="none",not(test),not(feature="emergency-boot"))))]
    let _=info;
}
/// Single checksum-validated ACPI VFCT table, if the firmware published it.
/// No AML evaluation or ROM BAR writes.
#[cfg(feature="hw-amdgpu-stage3")]
pub(super) fn vfct()->Option<&'static [u8]>{
    let guard=FIRMWARE.lock();
    let mut tables=guard.as_ref()?.catalog.tables.iter().filter(|t|&t.header.signature==b"VFCT");
    let first=tables.next()?.bytes;
    if tables.next().is_some(){return None;}
    Some(first)
}
pub(super) fn status()->&'static str{*STATUS.lock()}
pub(crate) fn diagnostics(out:&mut impl Write)->core::fmt::Result{
    writeln!(out,"interface: mirage-acpi\nstatus: {}\nmode: bounded-read-only\nregister_access: disabled\naml_execution: disabled",status())?;
    let guard=FIRMWARE.lock();
    let Some(f)=guard.as_ref() else{return Ok(());};
    let c=&f.catalog;
    writeln!(out,"rsdp_revision: {}\nroot_table: {}\ntables: {}\nunavailable_tables: {}\nduplicate_addresses: {}\ncatalog_limited: {}",c.rsdp.revision,core::str::from_utf8(&c.root.header.signature).unwrap_or("????"),c.tables.len(),c.unavailable,c.duplicates,c.limited)?;
    if let Some(p)=c.power {
        writeln!(out,"fadt: dsdt={:#x} facs={:#x} sci={} profile={} hardware_reduced={} low_power_s0={}",p.dsdt,p.facs,p.sci,p.profile,p.hardware_reduced(),p.low_power_s0())?;
        writeln!(out,"fadt_idle_latency_us: c2={:?} c3={:?}",p.c2_latency_us,p.c3_latency_us)?;
        writeln!(out,"fadt_registers (descriptions only): pm1a={:?} pm1b={:?} timer={:?} gpe0={:?} gpe1={:?} reset={:?} sleep_control={:?} sleep_status={:?}",p.pm1a_control,p.pm1b_control,p.pm_timer,p.gpe0,p.gpe1,p.reset,p.sleep_control,p.sleep_status)?;
    }else{writeln!(out,"fadt: unavailable")?;}
    if let Some(m)=c.find(b"APIC").and_then(|t|summarize_madt(t.bytes).ok()){
        writeln!(out,"madt: lapic={} x2apic={} ioapic={} overrides={} lapic_address={:#x}",m.enabled_lapic,m.enabled_x2apic,m.ioapic,m.overrides,m.lapic_address)?;
    }
    writeln!(out,"namespace_objects: {}\nnamespace_report: {:?}",f.namespace.objects.len(),f.namespace.report)?;
    let mut cst=0;let mut printed=0;let mut s5=0;
    let mut thermal=0;let mut hid=0;let mut uid=0;
    for o in &f.namespace.objects{
        match o.path.leaf(){
            Some(k) if &k==b"_CST"=>{
                cst+=1;
                if cst>32||printed>=64{continue;}
                match f.namespace.constant(o).and_then(|v|decode_cst(&v)){
                    Ok(states)=>for s in states.iter().take(64-printed){
                        writeln!(out,"idle_candidate: {} C{} latency_us={} power_mw={} space={:#x} address={:#x} usable=false",o.path,s.kind,s.latency_us,s.power_mw,s.register.space,s.register.address)?;
                        printed+=1;
                    },
                    Err(_)=>writeln!(out,"idle_candidate: {} unresolved",o.path)?,
                }
            },
            Some(k) if &k==b"_S5_"&&s5<8=>{s5+=1;if let Ok(Value::Package(v))=f.namespace.constant(o){
                if let [Value::Integer(a),Value::Integer(b),..]=v.as_slice(){
                    writeln!(out,"s5_description: {} type_a={} type_b={} enabled=false",o.path,a,b)?;
                }
            }},
            Some(k) if &k==b"_HID"=>hid+=1,
            Some(k) if &k==b"_UID"=>uid+=1,
            _=>{},
        }
        if o.kind==mirage_acpi::aml::Kind::ThermalZone{thermal+=1;}
    }
    writeln!(out,"static_discovery: hid_objects={} uid_objects={} thermal_zones={} live_thermal=false",hid,uid,thermal)?;
    writeln!(out,"cst_objects: {}\ncst_candidates_printed: {}\nfirmware_deep_idle: not-enabled",cst,printed)?;
    for t in &c.tables{
        writeln!(out,"table: {} phys={:#x} bytes={} revision={}",if t.header.signature.iter().all(|b|b.is_ascii_graphic()){core::str::from_utf8(&t.header.signature).unwrap_or("????")}else{"????"},t.address,t.header.length,t.header.revision)?;
    }
    Ok(())
}
pub(crate) fn namespace_diagnostics(out:&mut impl Write)->core::fmt::Result{
    writeln!(out,"interface: mirage-acpi-namespace\nstatus: {}\nmode: static-subset",status())?;
    let guard=FIRMWARE.lock();
    let Some(f)=guard.as_ref() else{return Ok(());};
    writeln!(out,"objects: {}\nreport: {:?}",f.namespace.objects.len(),f.namespace.report)?;
    for o in f.namespace.objects.iter().take(512){
        writeln!(out,"{} {} args={} static={} ambiguous={} table={:#x}",o.path,o.kind.label(),o.args,o.static_data.is_some(),o.ambiguous,o.table)?;
    }
    writeln!(out,"omitted_objects: {}",f.namespace.objects.len().saturating_sub(512))
}


/// DMA identity admission must see a complete, checksum-validated root
/// catalog. Absence of a table is useful only if discovery was complete.
#[cfg(feature="hw-hda-playback")]
pub(super) fn dma_remapping_tables()->Option<[Option<&'static [u8]>;2]> {
    let guard=FIRMWARE.lock();
    let c=&guard.as_ref()?.catalog;
    if c.unavailable!=0 || c.limited || c.duplicates!=0 {return None;}
    let mut tables=[None;2];
    for t in &c.tables {
        let i=match &t.header.signature {b"IVRS"=>0,b"DMAR"=>1,_=>continue};
        if tables[i].is_some(){return None;}
        tables[i]=Some(t.bytes);
    }
    Some(tables)
}
