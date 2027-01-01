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
struct Scope { unit: Unit, rules: Vec<Rule>, special: Vec<Special>, hid_sources: Vec<u16> }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MemoryRule { pub start_id: u16, pub end_id: u16, pub flags: u8, pub base: u64, pub bytes: u64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Resolution {
    pub unit: Unit, pub source: u16, pub flags: u8, pub extended: u32,
    pub reserved_count: usize, pub special_source: bool,
}
pub(super) struct Topology { scopes: Vec<Scope>, pub memory: Vec<MemoryRule> }
impl Rule {
    fn covers(self,id:u16)->bool { self.start<=id&&id<=self.end }
    fn span(self)->u16 {self.end-self.start}
    fn strictly_contains(self,other:Self)->bool {
        self.start<=other.start&&self.end>=other.end&&self.span()>other.span()
    }
    fn same_settings(self,other:Self,id:u16)->bool {
        self.alias.unwrap_or(id)==other.alias.unwrap_or(id)&&self.flags==other.flags&&self.extended==other.extended
    }
}
impl Unit {
    fn parse_header(block:&[u8])->Result<Self>{
        let kind=block[0];
        let header=if kind==0x10 {24} else {40};
        if block.len()<header {return Err("ivhd-header");}
        let unit=Unit{kind, segment:word(block,16), id:word(block,4), capability:word(block,6), base:qword(block,8)};
        if unit.base==0 || unit.base&0x3fff!=0 || unit.base>=1<<52 ||
            !(0x40..=0xfc).contains(&unit.capability) || unit.capability&3!=0 {return Err("ivhd-unit-fields");}
        Ok(unit)
    }
    fn same_identity(self,other:Self)->bool {
        self.segment==other.segment&&self.id==other.id&&self.capability==other.capability
    }
}
impl Scope {
    fn parse(block: &[u8],unit:Unit) -> Result<Self> {
        let mut scope=Scope{unit,rules:Vec::new(),special:Vec::new(),hid_sources:Vec::new()};
        let mut pos=if unit.kind==0x10 {24} else {40};
        let mut variable=false;
        let mut pending:Option<Rule>=None;
        while pos<block.len() {
            let kind=block[pos];
            if kind==0xf0 && unit.kind==0x40 {
                // The ACPI namespace binding is still unsupported, but the
                // hardware source ID is explicit in each variable entry.
                // Reserve every such source against PCI DMA admission.
                if pending.is_some(){return Err("ivhd-unclosed-range");}
                let h=block.get(pos..pos+22).ok_or("ivhd-hid-truncated")?;
                let uid_len=usize::from(h[21]);
                if !(match h[20]{0=>uid_len==0,1=>(1..=8).contains(&uid_len),2=>uid_len>0,_=>false}){
                    return Err("ivhd-hid-uid-format");
                }
                let end=pos.checked_add(22+uid_len).ok_or("ivhd-entry-overflow")?;
                if end>block.len(){return Err("ivhd-hid-truncated");}
                if !scope.hid_sources.contains(&word(h,1)){push(&mut scope.hid_sources,word(h,1),MAX_RULES)?;}
                variable=true;pos=end;continue;
            }
            if variable{
                // Only padding may follow variable-length HID records.
                if block[pos..].iter().all(|&v|v==0){break;}
                return Err("ivhd-fixed-after-hid");
            }
            if kind>=0x80{return Err("ivhd-unsupported-entry");}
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
        // Real firmware can repeat or nest coverage. Keep distinct rules
        // for per-requester resolution; do not discard the whole table.
        if self.rules.contains(&r){return Ok(());}
        push(&mut self.rules,r,MAX_RULES)
    }
    fn lookup(&self,id:u16)->Result<Option<Rule>> {
        let specific=self.rules.iter().any(|r|!r.default&&r.covers(id));
        let matching=self.rules.iter().copied().filter(|r|r.covers(id)&&r.default!=specific);
        let Some(best)=matching.clone().min_by_key(|r|(r.span(),r.start,r.end,r.alias.is_some()))else{return Ok(None);};
        for r in matching{
            if r.same_settings(best,id){continue;}
            // Compatibility policy for actual firmware, NOT a claim that
            // overlapping incompatible records are mandated by the spec.
            // A contained specific record can override a broader direct
            // range. Never replace an explicit incompatible alias claim.
            if r.strictly_contains(best)&&(r.alias.is_none()||r.alias==best.alias){continue;}
            return Err("ivhd-requester-conflicting-scope");
        }
        Ok(Some(best))
    }
    fn reserved_source(&self,id:u16)->bool {
        self.hid_sources.contains(&id)||self.special.iter().any(|d|d.source==id)
    }
}

impl Topology {
    pub fn parse(bytes:&[u8])->Result<Self> {
        if bytes.len()<48 || &bytes[..4]!=b"IVRS" || dword(bytes,4) as usize!=bytes.len() ||
            bytes.iter().fold(0u8,|sum,&b|sum.wrapping_add(b))!=0 {return Err("ivrs-header");}
        let mut topology=Self{scopes:Vec::new(),memory:Vec::new()};
        // Select the authoritative format using validated headers first.
        // Older duplicate encodings cannot invalidate a newer IVHD merely
        // because their device-entry coverage differs.
        let mut selected:Vec<(Unit,&[u8])>=Vec::new();
        let mut pos=48;
        while pos<bytes.len() {
            let h=bytes.get(pos..pos+4).ok_or("ivrs-block-header")?;
            let len=word(h,2) as usize;
            if len<4{return Err("ivrs-block-length");}
            let end=pos.checked_add(len).ok_or("ivrs-block-overflow")?;
            let b=bytes.get(pos..end).ok_or("ivrs-block-truncated")?;
            match b[0] {
                0x10|0x11|0x40 => {
                    let unit=Unit::parse_header(b)?;
                    if let Some(old)=selected.iter_mut().find(|entry|entry.0.same_identity(unit)){
                        if old.0.base!=unit.base{return Err("ivrs-duplicate-unit");}
                        if old.0.kind==unit.kind{
                            if old.1!=b{return Err("ivrs-duplicate-unit");}
                        }else if unit.kind>old.0.kind{*old=(unit,b);}
                    }else{
                        if selected.iter().any(|entry|entry.0.base==unit.base){return Err("ivrs-duplicate-mmio");}
                        push(&mut selected,(unit,b),MAX_UNITS)?;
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
        for (unit,b) in selected{
            push(&mut topology.scopes,Scope::parse(b,unit)?,MAX_UNITS)?;
        }
        if topology.scopes.is_empty(){return Err("ivrs-no-units");}
        Ok(topology)
    }
    pub fn units(&self)->impl Iterator<Item=Unit>+'_ { self.scopes.iter().map(|s|s.unit) }
    pub fn special(&self)->impl Iterator<Item=(Unit,Special)>+'_ {
        self.scopes.iter().flat_map(|s|s.special.iter().map(move |&d|(s.unit,d)))
    }
    // PCI-specific read/identity admission may reserve HID source IDs
    // without implementing global ACPI namespace/translated-domain policy.
    pub fn pci_complete(&self)->bool{self.scopes.iter().all(|s|s.unit.segment==0)}
    pub fn complete(&self)->bool{self.pci_complete()&&self.scopes.iter().all(|s|s.hid_sources.is_empty())}
    pub fn hid_source_count(&self)->usize{self.scopes.iter().map(|s|s.hid_sources.len()).sum()}
    pub fn overlapping_pairs(&self)->usize{
        self.scopes.iter().map(|s|s.rules.iter().enumerate().map(|(i,r)|
            s.rules[..i].iter().filter(|old|old.default==r.default&&old.start<=r.end&&r.start<=old.end).count()
        ).sum::<usize>()).sum()
    }
    // For an unresolved *observed* PCI function, consider every raw alias
    // claim. Unknown alias chains cannot justify an exclusive DMA grant.
    pub fn may_share_source(&self,segment:u16,id:u16,target:u16)->bool{
        if id==target{return true;}
        for scope in &self.scopes{
            if scope.unit.segment!=segment{continue;}
            for r in scope.rules.iter().filter(|r|r.covers(id)){
                if let Some(alias)=r.alias{
                    if alias==target||self.resolve(segment,alias).map_or(true,|resolved|resolved.source==target){return true;}
                }
            }
        }
        false
    }
    fn scope_for(&self, segment:u16,id:u16)->Result<(&Scope,Rule)> {
        let mut selected=None;
        for scope in &self.scopes {
            if scope.unit.segment!=segment{continue;}
            if let Some(rule)=scope.lookup(id)? {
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
        let involved=|start:u16,end:u16| {
            (start<=id&&id<=end)||(start<=source&&source<=end)||
                seen[..count].iter().any(|&rid|start<=rid&&rid<=end)
        };
        let reserved_count=self.memory.iter().filter(|m|involved(m.start_id,m.end_id)).count();
        Ok(Resolution{unit:scope.unit,source,flags:initial.flags,extended:initial.extended,
            reserved_count,special_source:self.scopes.iter().filter(|s|s.unit.segment==segment)
                .any(|s|s.reserved_source(id)||s.reserved_source(source)||
                    seen[..count].iter().any(|&rid|s.reserved_source(rid)))})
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
    fn equivalent_overlapping_ranges_and_selects() {
        // Generic 0000-ffff plus a redundant range and explicit ID.
        let b=sample(&[
            3,0,0,0,4,255,255,0,
            3,0,2,0,4,255,3,0,
            2,0,2,0,
        ]);
        let t=Topology::parse(&b).unwrap();
        assert_eq!(t.overlapping_pairs(),3);
        assert_eq!(t.resolve(0,0x200).unwrap().source,0x200);
        assert_eq!(t.resolve(0,0x500).unwrap().source,0x500);
    }
    #[test]
    fn explicit_overrides_broad_direct_range() {
        let b=sample(&[
            3,0,0,0,4,255,255,0,
            2,0,2,4,
            0x42,1,2,0,0,0,2,0,
        ]);
        let t=Topology::parse(&b).unwrap();
        assert_eq!(t.resolve(0,0x200).unwrap().flags,4);
        assert_eq!(t.resolve(0,0x201).unwrap().source,0x200);
        assert_eq!(t.resolve(0,0x202).unwrap().source,0x202);
    }
    #[test]
    fn conflicting_claim_is_local_and_aliases_stay_conservative() {
        let b=sample(&[
            3,0,0,0,4,255,255,0,
            0x42,8,1,0,0,0,2,0,
            0x42,8,1,0,0,0,3,0,
        ]);
        let t=Topology::parse(&b).unwrap();
        assert_eq!(t.resolve(0,0x108),Err("ivhd-requester-conflicting-scope"));
        assert_eq!(t.resolve(0,0x200).unwrap().source,0x200);
        assert!(t.may_share_source(0,0x108,0x200));
        assert!(!t.may_share_source(0,0x108,0x400));
        // An unrelated crossing range with incompatible attributes must
        // not acquire order-dependent precedence.
        let b=sample(&[3,0,1,1,4,255,2,0,3,0,2,2,4,255,3,0]);
        let t=Topology::parse(&b).unwrap();
        assert!(t.resolve(0,0x200).is_err());
        assert_eq!(t.resolve(0,0x300).unwrap().flags,2);
    }
    fn append_alt(b:&mut Vec<u8>,kind:u8,entries:&[u8]){
        let mut h=[0u8;40];h[0]=kind;
        h[2..4].copy_from_slice(&((40+entries.len())as u16).to_le_bytes());
        h[6..8].copy_from_slice(&0x40u16.to_le_bytes());
        h[8..16].copy_from_slice(&0xfdf0_0000u64.to_le_bytes());
        b.extend(h);b.extend_from_slice(entries);seal(b);
    }
    #[test]
    fn newest_format_selected_before_entry_parsing(){
        // Older record with a malformed range is not the chosen format.
        let mut b=sample(&[3,0,1,0]);
        append_alt(&mut b,0x11,&[2,0,2,0]);
        let t=Topology::parse(&b).unwrap();
        assert_eq!(t.units().count(),1);
        assert_eq!(t.resolve(0,0x200).unwrap().unit.kind,0x11);
    }
    #[test]
    fn hid_source_reserved_without_disabling_unrelated_pci(){
        let mut b=sample(&[2,0,2,0]);
        let mut entries=vec![1,0,0,0]; // all fallback
        let mut h=[0u8;22];h[0]=0xf0;h[1..3].copy_from_slice(&0x100u16.to_le_bytes());
        h[4..12].copy_from_slice(b"AMDI0001");
        entries.extend(h);
        append_alt(&mut b,0x40,&entries);
        let t=Topology::parse(&b).unwrap();
        assert!(t.pci_complete());assert!(!t.complete());
        assert_eq!(t.hid_source_count(),1);
        assert!(t.resolve(0,0x100).unwrap().special_source);
        assert!(!t.resolve(0,0x200).unwrap().special_source);
        let mut b=sample(&[2,0,2,0]);
        entries[25]=4; // UID length without payload, inconsistent format.
        append_alt(&mut b,0x40,&entries);
        assert!(Topology::parse(&b).is_err());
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
