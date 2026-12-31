//! ACPI fixed hardware and processor-idle metadata. Parsing never accesses
//! a register. ACPI 6.5 section 5.2.9 and 6.6 section 8.4.
use super::{AcpiError, le_u16, le_u32, le_u64, parse_sdt_header};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Gas {
    pub space:u8, pub width:u8, pub offset:u8, pub access:u8, pub address:u64,
}
impl Gas {
    pub fn parse(b:&[u8])->Result<Self,AcpiError>{
        if b.len()<12{return Err(AcpiError::Truncated);}
        Ok(Self{space:b[0],width:b[1],offset:b[2],access:b[3],address:le_u64(b,4)?})
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct AcpiEnable { pub port:u16, pub value:u8 }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct PowerInfo {
    pub dsdt:u64, pub facs:u64, pub profile:u8, pub sci:u16,
    pub flags:Option<u32>, pub boot_arch:Option<u16>,
    pub acpi_enable:Option<AcpiEnable>,
    pub c2_latency_us:Option<u16>, pub c3_latency_us:Option<u16>,
    pub pm1a_control:Option<Gas>, pub pm1b_control:Option<Gas>,
    pub pm_timer:Option<Gas>, pub gpe0:Option<Gas>, pub gpe1:Option<Gas>,
    pub reset:Option<(Gas,u8)>, pub sleep_control:Option<Gas>, pub sleep_status:Option<Gas>,
}
impl PowerInfo{
    pub fn hardware_reduced(self)->bool{self.flags.is_some_and(|v|v&(1<<20)!=0)}
    pub fn low_power_s0(self)->bool{self.flags.is_some_and(|v|v&(1<<21)!=0)}
}
pub fn parse_power_info(raw:&[u8])->Result<PowerInfo,AcpiError>{
    let h=parse_sdt_header(raw)?;
    if &h.signature!=b"FACP"{return Err(AcpiError::BadSignature);}
    if h.length<52{return Err(AcpiError::InvalidLength);}
    let b=&raw[..h.length as usize];
    let flags=le_u32(b,112).ok();
    let extended=|off|le_u64(b,off).ok().filter(|&v|v!=0);
    let gas=|off:usize|b.get(off..off+12).and_then(|x|Gas::parse(x).ok()).filter(|g|g.address!=0);
    let reduced=flags.is_some_and(|v|v&(1<<20)!=0);
    let block=|ext:usize,legacy:usize,length:usize|{
        if reduced{return None;}
        gas(ext).or_else(||{
            let address=le_u32(b,legacy).ok()? as u64;
            let width=b.get(length)?.checked_mul(8)?;
            (address!=0&&width!=0).then_some(Gas{space:1,width,offset:0,access:0,address})
        })
    };
    let reset=if flags.is_some_and(|v|v&(1<<10)!=0){
        gas(116).zip(b.get(128).copied())
    }else{None};
    // SMI_CMD is a 32-bit I/O address; ACPI_ENABLE is its byte command.
    // A zero command/address means no legacy-to-ACPI transition is available.
    let acpi_enable=if !reduced{
        le_u32(b,48).ok().filter(|&v|v!=0&&v<=u16::MAX as u32)
            .zip(b.get(52).copied().filter(|&v|v!=0))
            .map(|(port,value)|AcpiEnable{port:port as u16,value})
    }else{None};
    Ok(PowerInfo{
        dsdt:extended(140).unwrap_or(le_u32(b,40)? as u64),
        facs:extended(132).unwrap_or(le_u32(b,36)? as u64),
        profile:b[45],sci:le_u16(b,46)?,flags,boot_arch:le_u16(b,109).ok(),acpi_enable,
        c2_latency_us:if reduced{None}else{le_u16(b,96).ok()},
        c3_latency_us:if reduced{None}else{le_u16(b,98).ok()},
        pm1a_control:block(172,64,89),pm1b_control:block(184,68,89),
        pm_timer:block(208,76,91),gpe0:block(220,80,92),gpe1:block(232,84,93),
        reset,sleep_control:gas(244),sleep_status:gas(256),
    })
}

/// A deliberately restricted, firmware-described I/O-only power transition.
/// Memory and PCI GAS spaces require separate mapping/ownership support.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum PowerPlan {
    Reset { port:u16, value:u8 },
    S5 { a:u16, b:Option<u16>, type_a:u8, type_b:u8, enable:Option<AcpiEnable> },
}
fn io_port(g:Gas,width:u8)->Option<u16>{
    let access=if width==8{1}else{2};
    if g.space!=1 || g.offset!=0 || g.width!=width ||
       (g.access!=0 && g.access!=access) || g.address==0 ||
       g.address>u16::MAX as u64 ||
       (width==16 && (g.address&1!=0 || g.address==u16::MAX as u64)){
        return None;
    }
    Some(g.address as u16)
}
pub fn reset_plan(power:PowerInfo)->Option<PowerPlan>{
    let (g,value)=power.reset?;
    Some(PowerPlan::Reset{port:io_port(g,8)?,value})
}
pub fn s5_plan(power:PowerInfo,type_a:u64,type_b:u64)->Option<PowerPlan>{
    if power.hardware_reduced() || type_a>7 || type_b>7{return None;}
    let a=io_port(power.pm1a_control?,16)?;
    let b=match power.pm1b_control{Some(g)=>Some(io_port(g,16)?),None=>None};
    if b==Some(a){return None;}
    // Do not use a command address overlapping a PM1 control register.
    let enable=power.acpi_enable.filter(|e|{
        e.port!=a && e.port!=a+1 &&
        b.map_or(true,|port|e.port!=port && e.port!=port+1)
    });
    Some(PowerPlan::S5{a,b,type_a:type_a as u8,type_b:type_b as u8,enable})
}
/// PM1 GBL_RLS and SLP_EN are write-only. Preserve readable unrelated bits,
/// but never echo either write-only trigger during the preparatory write.
pub fn pm1_sleep_value(previous:u16,sleep_type:u8,enable:bool)->u16{
    (previous & !((7<<10)|(1<<13)|(1<<2))) |
    (((sleep_type as u16)&7)<<10) | if enable{1<<13}else{0}
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct MadtSummary {
    pub enabled_lapic:u32,pub enabled_x2apic:u32,pub ioapic:u32,
    pub overrides:u32,pub lapic_address:u64,
}
pub fn summarize_madt(raw:&[u8])->Result<MadtSummary,AcpiError>{
    let h=super::parse_madt(raw)?;
    let n=le_u32(raw,4)? as usize;let b=&raw[..n];
    let mut v=MadtSummary{enabled_lapic:0,enabled_x2apic:0,ioapic:0,overrides:0,lapic_address:h.lapic_address as u64};
    let mut i=44;
    while i<n{
        let len=*b.get(i+1).ok_or(AcpiError::Truncated)? as usize;
        if len<2{return Err(AcpiError::InvalidLength);}
        let e=b.get(i..i+len).ok_or(AcpiError::Truncated)?;
        match e[0]{
            0=>{if len<8{return Err(AcpiError::InvalidLength);}if le_u32(e,4)?&1!=0{v.enabled_lapic+=1;}},
            1=>{if len<12{return Err(AcpiError::InvalidLength);}v.ioapic+=1;},
            2=>{if len<10{return Err(AcpiError::InvalidLength);}v.overrides+=1;},
            5=>{if len<12{return Err(AcpiError::InvalidLength);}v.lapic_address=le_u64(e,4)?;},
            9=>{if len<16{return Err(AcpiError::InvalidLength);}if le_u32(e,8)?&1!=0{v.enabled_x2apic+=1;}},
            _=>{},
        }
        i+=len;
    }
    Ok(v)
}

#[cfg(test)]
mod tests{
    use super::*;
    use alloc::{vec,vec::Vec};
    fn table(sig:&[u8;4],len:usize)->Vec<u8>{
        let mut b=vec![0;len];b[..4].copy_from_slice(sig);b[4..8].copy_from_slice(&(len as u32).to_le_bytes());b
    }
    fn seal(b:&mut [u8]){b[9]=0;b[9]=0u8.wrapping_sub(b.iter().fold(0u8,|a,v|a.wrapping_add(*v)));}
    #[test]fn fadt_prefers_extended_pointers_and_blocks(){
        let mut b=table(b"FACP",276);
        b[40..44].copy_from_slice(&0x1234u32.to_le_bytes());b[140..148].copy_from_slice(&0x1_0000_1000u64.to_le_bytes());
        b[64..68].copy_from_slice(&0x404u32.to_le_bytes());b[89]=2;
        b[172]=1;b[173]=16;b[175]=2;b[176..184].copy_from_slice(&0x880u64.to_le_bytes());
        b[112..116].copy_from_slice(&((1u32<<10)|(1<<21)).to_le_bytes());
        b[116]=1;b[117]=8;b[119]=1;b[120..128].copy_from_slice(&0xcf9u64.to_le_bytes());b[128]=6;
        seal(&mut b);
        let p=parse_power_info(&b).unwrap();
        assert_eq!(p.dsdt,0x1_0000_1000);assert_eq!(p.pm1a_control.unwrap().address,0x880);
        assert_eq!(p.reset.unwrap().1,6);assert!(p.low_power_s0());
        b[112..116].copy_from_slice(&(1u32<<20).to_le_bytes());seal(&mut b);
        let p=parse_power_info(&b).unwrap();assert!(p.hardware_reduced());assert!(p.pm1a_control.is_none());assert!(p.reset.is_none());
    }
    #[test]fn fadt_short_revision_does_not_read_past_declared_length(){
        let mut b=table(b"FACP",52);b[40..44].copy_from_slice(&0xabcd_u32.to_le_bytes());seal(&mut b);
        let p=parse_power_info(&b).unwrap();assert_eq!(p.dsdt,0xabcd);assert_eq!(p.flags,None);
        assert_eq!(p.pm_timer,None);assert_eq!(p.c2_latency_us,None);
    }
    #[test]fn io_power_plans_reject_unsupported_and_conflicting_registers(){
        let mut b=table(b"FACP",276);
        b[64..68].copy_from_slice(&0x404u32.to_le_bytes());b[89]=2;
        b[112..116].copy_from_slice(&(1u32<<10).to_le_bytes());
        b[116]=1;b[117]=8;b[119]=1;b[120..128].copy_from_slice(&0xcf9u64.to_le_bytes());b[128]=6;
        seal(&mut b);
        let mut p=parse_power_info(&b).unwrap();
        assert_eq!(reset_plan(p),Some(PowerPlan::Reset{port:0xcf9,value:6}));
        assert_eq!(s5_plan(p,5,5),Some(PowerPlan::S5{a:0x404,b:None,type_a:5,type_b:5,enable:None}));
        assert!(s5_plan(p,8,0).is_none());
        p.pm1b_control=p.pm1a_control;assert!(s5_plan(p,5,5).is_none());
        let (mut g,v)=p.reset.unwrap();g.space=0;p.reset=Some((g,v));assert!(reset_plan(p).is_none());
        assert_eq!(pm1_sleep_value(0x3c05,5,false),0x1401);
        assert_eq!(pm1_sleep_value(0x3c05,5,true),0x3401);
    }
    #[test]fn s5_enable_requires_valid_firmware_command(){
        let mut b=table(b"FACP",276);
        b[64..68].copy_from_slice(&0x404u32.to_le_bytes());b[89]=2;
        b[48..52].copy_from_slice(&0xb2u32.to_le_bytes());b[52]=0xa1;
        seal(&mut b);
        let p=parse_power_info(&b).unwrap();
        assert_eq!(s5_plan(p,5,0),Some(PowerPlan::S5{a:0x404,b:None,type_a:5,type_b:0,
            enable:Some(AcpiEnable{port:0xb2,value:0xa1})}));
        for bad in [0,0x404,0x405,0x1_0000]{
            b[48..52].copy_from_slice(&(bad as u32).to_le_bytes());seal(&mut b);
            let p=parse_power_info(&b).unwrap();
            assert!(matches!(s5_plan(p,5,0),Some(PowerPlan::S5{enable:None,..})));
        }
    }
    #[test]fn madt_x2apic_and_bad_entry(){
        let mut b=table(b"APIC",60);b[44]=9;b[45]=16;b[52]=1;seal(&mut b);
        assert_eq!(summarize_madt(&b).unwrap().enabled_x2apic,1);
        b[45]=0;seal(&mut b);assert!(summarize_madt(&b).is_err());
    }
}
