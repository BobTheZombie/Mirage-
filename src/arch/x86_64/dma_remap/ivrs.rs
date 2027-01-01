//! Original bounded parser of AMD publication 48882 IVRS/IVHD/IVMD records.
//! PCI segment, requested ID, actual source ID and IOMMU capability identity
//! remain distinct. No firmware flags are applied to hardware here.
extern crate alloc;
use self::alloc::vec::Vec;
type Result<T> = core::result::Result<T, &'static str>;
const MAX_UNITS: usize = 32;
const MAX_RULES: usize = 1024;
const MAX_MEMORY: usize = 128;
fn push<T>(v: &mut Vec<T>, value: T, limit: usize) -> Result<()> {
    if v.len() >= limit { return Err("ivrs-limit"); }
    v.try_reserve(1).map_err(|_| "ivrs-allocation")?;
    v.push(value); Ok(())
}
fn word(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o+1]]) }
fn dword(b: &[u8], o: usize) -> u32 { u32::from_le_bytes(b[o..o+4].try_into().unwrap()) }
fn qword(b: &[u8], o: usize) -> u64 { u64::from_le_bytes(b[o..o+8].try_into().unwrap()) }
pub(super) fn requester(bus: u8, device: u8, function: u8) -> u16 {
    (u16::from(bus)<<8) | (u16::from(device)<<3) | u16::from(function)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Unit {
    pub segment: u16, pub id: u16, pub capability: u16, pub base: u64, pub kind: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rule { start: u16, end: u16, alias: Option<u16>, flags: u8, extended: u32, default: bool }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Special { pub source: u16, pub handle: u8, pub variety: u8, pub flags: u8 }
struct Scope { unit: Unit, rules: Vec<Rule>, special: Vec<Special>, hid_pending: bool }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MemoryRule { pub start_id: u16, pub end_id: u16, pub flags: u8, pub base: u64, pub bytes: u64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Resolution {
    pub unit: Unit, pub source: u16, pub flags: u8, pub extended: u32,
    pub reserved_count: usize, pub special_source: bool,
}
pub(super) struct Topology { scopes: Vec<Scope>, pub memory: Vec<MemoryRule> }
impl Scope {
    fn parse(block: &[u8]) -> Result<Self> {
        let kind=block[0];
        let header=if kind==0x10 {24} else {40};
        if block.len()<header {return Err("ivhd-header");}
        let unit=Unit{kind, segment:word(block,16), id:word(block,4), capability:word(block,6), base:qword(block,8)};
        if unit.base==0 || unit.base&0x3fff!=0 || unit.base>=1<<52 ||
            !(0x40..=0xfc).contains(&unit.capability) || unit.capability&3!=0 {return Err("ivhd-unit-fields");}
        let mut scope=Scope{unit,rules:Vec::new(),special:Vec::new(),hid_pending:false};
        let mut pos=header;
        let mut pending:Option<Rule>=None;
        while pos<block.len() {
            let kind=block[pos];
            if kind==0xf0 && unit.kind==0x40 {
                // Fixed PCI entries precede HID entries. HID namespace matching
                // is not implemented; never admit the entire unit as complete.
                if pending.is_some(){return Err("ivhd-unclosed-range");}
                scope.hid_pending=true; break;
            }
            let len=4usize << (kind>>6);
            let end=pos.checked_add(len).ok_or("ivhd-entry-overflow")?;
            let b=block.get(pos..end).ok_or("ivhd-entry-truncated")?;
            let id=word(b,1);
            let flags=b[3];
            let mut rule=Rule{start:id,end:id,alias:None,flags,extended:0,default:false};
            match kind {
                0x00|0x40 => {} // padding
                0x01 => {
                    if pending.is_some(){return Err("ivhd-nested-range");}
                    rule.start=0; rule.end=u16::MAX; rule.default=true;
                    scope.add(rule)?;
                }
                0x02|0x42|0x46 => {
                    if pending.is_some(){return Err("ivhd-nested-range");}
                    if kind==0x42 {rule.alias=Some(word(b,5));}
                    if kind==0x46 {rule.extended=dword(b,4);}
                    scope.add(rule)?;
                }
                0x03|0x43|0x47 => {
                    if pending.is_some(){return Err("ivhd-nested-range");}
                    if kind==0x43 {rule.alias=Some(word(b,5));}
                    if kind==0x47 {rule.extended=dword(b,4);}
                    pending=Some(rule);
                }
                0x04 => {
                    let mut range=pending.take().ok_or("ivhd-orphan-range-end")?;
                    if id<range.start{return Err("ivhd-reversed-range");}
                    range.end=id; scope.add(range)?;
                }
                0x48 => {
                    if pending.is_some(){return Err("ivhd-nested-range");}
                    if !matches!(b[7],1|2){return Err("ivhd-special-variety");}
                    push(&mut scope.special,Special{source:word(b,5),handle:b[4],variety:b[7],flags},MAX_RULES)?;
                }
                _=>return Err("ivhd-unsupported-entry"),
            }
            pos=end;
        }
        if pending.is_some(){return Err("ivhd-unclosed-range");}
        Ok(scope)
    }
    fn add(&mut self,r:Rule)->Result<()> {
        // ALL is a fallback, not an additional claim overriding specifics.
        for old in &self.rules {
            if old.default==r.default && r.start<=old.end && old.start<=r.end {
                if *old==r{return Ok(());}
                return Err("ivhd-overlapping-scope");
            }
        }
        push(&mut self.rules,r,MAX_RULES)
    }
    fn lookup(&self,id:u16)->Option<Rule> {
        self.rules.iter().find(|r|!r.default&&r.start<=id&&id<=r.end)
            .or_else(||self.rules.iter().find(|r|r.default)).copied()
    }
}
impl Topology {
    pub fn parse(bytes:&[u8])->Result<Self> {
        if bytes.len()<48 || &bytes[..4]!=b"IVRS" || dword(bytes,4) as usize!=bytes.len() ||
            bytes.iter().fold(0u8,|sum,&b|sum.wrapping_add(b))!=0 {return Err("ivrs-header");}
        let mut topology=Self{scopes:Vec::new(),memory:Vec::new()};
        let mut pos=48;
        while pos<bytes.len() {
            let h=bytes.get(pos..pos+4).ok_or("ivrs-block-header")?;
            let len=word(h,2) as usize;
            if len<4{return Err("ivrs-block-length");}
            let end=pos.checked_add(len).ok_or("ivrs-block-overflow")?;
            let b=bytes.get(pos..end).ok_or("ivrs-block-truncated")?;
            match b[0] {
                0x10|0x11|0x40 => {
                    let scope=Scope::parse(b)?;
                    // Firmware may publish alternative formats for the same
                    // IOMMU; use its newest record, never merge duplicate rules.
                    if let Some(old)=topology.scopes.iter_mut().find(|s|s.unit.segment==scope.unit.segment&&
                        s.unit.id==scope.unit.id&&s.unit.capability==scope.unit.capability){
                        if old.unit.base!=scope.unit.base || old.unit.kind==scope.unit.kind {return Err("ivrs-duplicate-unit");}
                        if scope.unit.kind>old.unit.kind {*old=scope;}
                    }else{
                        if topology.scopes.iter().any(|s|s.unit.base==scope.unit.base){return Err("ivrs-duplicate-mmio");}
                        push(&mut topology.scopes,scope,MAX_UNITS)?;
                    }
                }
                0x20|0x21|0x22 => {
                    if b.len()!=32 || b[1]&0xf0!=0{return Err("ivmd-fields");}
                    let (start_id,end_id)=match b[0]{0x20=>(0,u16::MAX),0x21=>(word(b,4),word(b,4)),_=>(word(b,4),word(b,6))};
                    let base=qword(b,16);let bytes=qword(b,24);
                    if start_id>end_id || bytes==0 || base.checked_add(bytes).is_none_or(|e|e>1<<52){return Err("ivmd-range");}
                    push(&mut topology.memory,MemoryRule{start_id,end_id,flags:b[1],base,bytes},MAX_MEMORY)?;
                }
                _=>return Err("ivrs-unsupported-block"),
            }
            pos=end;
        }
        if topology.scopes.is_empty(){return Err("ivrs-no-units");}
        Ok(topology)
    }
    pub fn units(&self)->impl Iterator<Item=Unit>+'_ { self.scopes.iter().map(|s|s.unit) }
    pub fn special(&self)->impl Iterator<Item=(Unit,Special)>+'_ {
        self.scopes.iter().flat_map(|s|s.special.iter().map(move |&d|(s.unit,d)))
    }
    pub fn complete(&self)->bool {self.scopes.iter().all(|s|!s.hid_pending&&s.unit.segment==0)}
    fn scope_for(&self, segment:u16,id:u16)->Result<(&Scope,Rule)> {
        let mut selected=None;
        for scope in &self.scopes {
            if scope.unit.segment!=segment{continue;}
            if let Some(rule)=scope.lookup(id) {
                if selected.is_some(){return Err("ivrs-ambiguous-requester");}
                selected=Some((scope,rule));
            }
        }
        selected.ok_or("ivrs-requester-uncovered")
    }
    pub fn resolve(&self,segment:u16,id:u16)->Result<Resolution>{
        let (scope,initial)=self.scope_for(segment,id)?;
        let mut source=id;
        let mut rule=initial;
        // No dynamic allocation, at most sixteen aliases; reject cycles.
        let mut seen=[0u16;16];
        let mut count=0;
        while let Some(alias)=rule.alias {
            if alias==source {return Err("ivrs-self-alias");}
            if count==seen.len() || seen[..count].contains(&alias) || alias==id{return Err("ivrs-alias-cycle");}
            seen[count]=source;count+=1;
            let (other,next)=self.scope_for(segment,alias)?;
            if other.unit!=scope.unit{return Err("ivrs-cross-unit-alias");}
            source=alias;rule=next;
        }
        let reserved_count=self.memory.iter().filter(|m|
            (m.start_id<=id&&id<=m.end_id)||(m.start_id<=source&&source<=m.end_id)).count();
        Ok(Resolution{unit:scope.unit,source,flags:initial.flags,extended:initial.extended,
            reserved_count,special_source:scope.special.iter().any(|d|d.source==id||d.source==source)})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::alloc::vec;
    fn sample(entries:&[u8])->Vec<u8>{
        let mut b=vec![0;72]; b[..4].copy_from_slice(b"IVRS"); b[48]=0x10;
        b[50..52].copy_from_slice(&((24+entries.len()) as u16).to_le_bytes());
        b[54..56].copy_from_slice(&0x40u16.to_le_bytes());
        b[56..64].copy_from_slice(&0xfdf0_0000u64.to_le_bytes());
        b.extend_from_slice(entries); seal(&mut b); b
    }
    fn seal(b:&mut [u8]) {let n=b.len() as u32;b[4..8].copy_from_slice(&n.to_le_bytes());b[9]=0;
        b[9]=0u8.wrapping_sub(b.iter().fold(0u8,|s,&v|s.wrapping_add(v)));}
    #[test]
    fn select_range_alias_special_and_ivmd() {
        let mut b=sample(&[
            0x03,0,1,0,0x04,0xff,1,0, // 0100-01ff
            0x42,0,2,0,0,0,1,0, // 0200 -> 0100
            0x48,0,0,0,2,0,1,1, // IOAPIC source 0100
        ]);
        let mut m=[0;32];m[0]=0x21;m[1]=7;m[2]=32;m[5]=1;
        m[16..24].copy_from_slice(&0x4000u64.to_le_bytes());m[24..32].copy_from_slice(&4096u64.to_le_bytes());
        b.extend_from_slice(&m);seal(&mut b);
        let t=Topology::parse(&b).unwrap();
        let r=t.resolve(0,requester(2,0,0)).unwrap();
        assert_eq!(r.source,0x100);assert_eq!(r.reserved_count,1);assert!(r.special_source);
        assert_eq!(t.resolve(0,0x1ff).unwrap().source,0x1ff);
        assert!(t.resolve(0,0x201).is_err());
    }
    #[test]
    fn rejects_bad_ranges_and_alias_cycles(){
        assert!(Topology::parse(&sample(&[3,0,2,0,4,0,1,0])).is_err());
        assert!(Topology::parse(&sample(&[3,0,1,0])).is_err());
        let b=sample(&[0x42,0,1,0,0,0,2,0,0x42,0,2,0,0,0,1,0]);
        let t=Topology::parse(&b).unwrap();assert!(t.resolve(0,0x100).is_err());
        let b=sample(&[0x42,0,1,0,0,0,2,0]);assert!(Topology::parse(&b).unwrap().resolve(0,0x100).is_err());
    }
}
