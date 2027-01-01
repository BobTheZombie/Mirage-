//! AX200 (22000-family) firmware self-load context and TFH/RFH wire formats.
//! Encodings only; nothing in this module grants DMA or writes registers.
//! Reference: Intel's dual BSD-3-Clause/GPL-2.0 interface definitions in
//! Linux v6.12 iwl-context-info.h, iwl-fh.h and pcie/rx.c.
//! Original byte-oriented Mirage implementation.
use super::intel_wifi::Firmware;
extern crate alloc;
use self::alloc::vec::Vec;

pub const PAGE:usize=4096;
pub const CONTEXT_BYTES:usize=1792;
pub const RX_ENTRIES:usize=2048; // discrete 22000 HE receive ring
pub const TX_ENTRIES:usize=32;
pub const TX_DESCRIPTOR_BYTES:usize=256;
pub const RX_POSTED:usize=32;
pub const FW_MAP_ENTRIES:usize=64;
pub const MAX_PAGES:usize=510; // one existing AMD-Vi leaf, two guard slots

// Context: page 0; free RBD pages 1-4; used pages 5-6; status 7;
// command TFD pages 8-9; RX buffers 10-41; firmware pages 42 onwards.
pub const FREE_PAGE:usize=1;
pub const USED_PAGE:usize=FREE_PAGE+RX_ENTRIES*8/PAGE;
pub const STATUS_PAGE:usize=USED_PAGE+RX_ENTRIES*4/PAGE;
pub const COMMAND_PAGE:usize=STATUS_PAGE+1;
pub const RX_FIRST:usize=COMMAND_PAGE+TX_ENTRIES*TX_DESCRIPTOR_BYTES/PAGE;
pub const FW_FIRST:usize=RX_FIRST+RX_POSTED;
const LMAC_MAP:usize=704;
const UMAC_MAP:usize=192;
const PAGED_MAP:usize=1216;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Error { Firmware, Separator, Section, Capacity, Address }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Image { Lmac, Umac, Paging }
impl Image { fn index(self)->usize{match self{Self::Lmac=>0,Self::Umac=>1,Self::Paging=>2}} }
#[derive(Clone,Copy,Debug)]
pub struct Section<'a> { pub image:Image, pub device_offset:u32, pub bytes:&'a[u8],pub page:usize }
pub struct Plan<'a>{pub sections:Vec<Section<'a>>,pub pages:usize,pub counts:[usize;3],pub payload_bytes:usize,pub secure:bool}

impl<'a> Plan<'a>{
    pub fn parse(bytes:&'a[u8])->Result<Self,Error>{
        let firmware=Firmware::parse(bytes).map_err(|_|Error::Firmware)?;
        let mut plan=Self{sections:Vec::new(),pages:FW_FIRST,counts:[0;3],payload_bytes:0,secure:false};
        let mut group=Image::Lmac;
        let mut format=None;
        let mut cpu_separator=false;
        let mut paging_separator=false;
        for (i,record) in firmware.records().enumerate(){
            if i>=4096{return Err(Error::Capacity);}
            let record=record.map_err(|_|Error::Firmware)?;
            // Runtime only. Secure runtime (24) includes signed CPU images.
            // Never mix INIT, WOWLAN or secure/nonsecure runtime formats.
            if !matches!(record.kind,19|24){continue;}
            let secure=record.kind==24;
            if format.is_some_and(|old|old!=secure){return Err(Error::Firmware);}
            format=Some(secure);
            let prefix=record.bytes.get(..4).ok_or(Error::Section)?;
            let target=u32::from_le_bytes(prefix.try_into().map_err(|_|Error::Section)?);
            match target{
                0xffff_cccc if group==Image::Lmac&&plan.counts[0]>0=>{
                    group=Image::Umac;cpu_separator=true;continue;
                }
                0xaaaa_bbbb if group==Image::Umac&&plan.counts[1]>0=>{
                    group=Image::Paging;paging_separator=true;continue;
                }
                0xffff_cccc|0xaaaa_bbbb=>return Err(Error::Separator),
                _=>{}
            }
            let payload=&record.bytes[4..];
            if payload.is_empty()||target.checked_add(u32::try_from(payload.len()).map_err(|_|Error::Section)?).is_none(){
                return Err(Error::Section);
            }
            let idx=group.index();
            if plan.counts[idx]>=FW_MAP_ENTRIES{return Err(Error::Capacity);}
            let pages=payload.len().div_ceil(PAGE);
            let end=plan.pages.checked_add(pages).ok_or(Error::Capacity)?;
            if end>MAX_PAGES{return Err(Error::Capacity);}
            plan.sections.try_reserve(1).map_err(|_|Error::Capacity)?;
            plan.sections.push(Section{image:group,device_offset:target,bytes:payload,page:plan.pages});
            plan.pages=end;plan.counts[idx]+=1;
            plan.payload_bytes=plan.payload_bytes.checked_add(payload.len()).ok_or(Error::Capacity)?;
        }
        // AX200 uses two CPU image maps; paging separator may be the last
        // record for a nonpaged image. Empty CPU images are never admitted.
        if !cpu_separator||!paging_separator||plan.counts[0]==0||plan.counts[1]==0{return Err(Error::Separator);}
        plan.secure=format==Some(true);
        Ok(plan)
    }
    /// Candidate device virtual addresses only (not raw CPU pointers).
    /// Every section starts a page boundary, including paging sections.
    pub fn context(&self,base:u64,mac_revision:u16)->Result<[u8;CONTEXT_BYTES],Error>{
        if base==0||base%PAGE as u64!=0||mac_revision==0||mac_revision==u16::MAX{return Err(Error::Address);}
        let addr=|page:usize|->Result<u64,Error>{
            let a=base.checked_add((page*PAGE) as u64).ok_or(Error::Address)?;
            if a>=1u64<<39{return Err(Error::Address);} Ok(a)
        };
        addr(self.pages-1)?;
        let mut out=[0u8;CONTEXT_BYTES];
        // v0 header: revision, version 0, size in dwords.
        out[0..2].copy_from_slice(&mac_revision.to_le_bytes());
        out[4..6].copy_from_slice(&((CONTEXT_BYTES/4)as u16).to_le_bytes());
        // RFH ring exponent 11, long TFD, 4 KiB receive buffers.
        put32(&mut out,8,(RX_ENTRIES.ilog2()<<4)|(1<<8)|(4<<9));
        put64(&mut out,24,addr(FREE_PAGE)?);
        put64(&mut out,32,addr(USED_PAGE)?);
        put64(&mut out,40,addr(STATUS_PAGE)?);
        put64(&mut out,48,addr(COMMAND_PAGE)?);
        out[56]=2; // log2(32)-3
        let mut counts=[0usize;3];
        for section in &self.sections{
            let i=section.image.index();
            let map=match section.image{Image::Lmac=>LMAC_MAP,Image::Umac=>UMAC_MAP,Image::Paging=>PAGED_MAP};
            if counts[i]>=FW_MAP_ENTRIES||section.page<FW_FIRST||
                section.page.checked_add(section.bytes.len().div_ceil(PAGE)).is_none_or(|end|end>self.pages){return Err(Error::Address);}
            put64(&mut out,map+counts[i]*8,addr(section.page)?);
            counts[i]+=1;
        }
        if counts!=self.counts{return Err(Error::Section);}
        Ok(out)
    }
}
fn put32(out:&mut[u8],offset:usize,value:u32){out[offset..offset+4].copy_from_slice(&value.to_le_bytes());}
fn put64(out:&mut[u8],offset:usize,value:u64){out[offset..offset+8].copy_from_slice(&value.to_le_bytes());}

/// 22000 RFH free descriptor combines a 4 KiB-aligned address and a
/// nonzero 12-bit receive-buffer identifier. IDs are host-owned, not indexes.
pub fn free_descriptor(address:u64,id:u16)->Result<[u8;8],Error>{
    if address==0||address%PAGE as u64!=0||address>=1u64<<39||!(1..=4095).contains(&id){return Err(Error::Address);}
    Ok((address|u64::from(id)).to_le_bytes())
}
/// TFH command descriptor (one transfer buffer). Only exercised offline.
/// A single buffer must not cross a 4 GiB boundary.
pub fn command_descriptor(address:u64,length:u16)->Result<[u8;TX_DESCRIPTOR_BYTES],Error>{
    if address==0||address>=1u64<<39||length==0||length>4092||
        address.checked_add(u64::from(length)-1).is_none_or(|end|end>=1u64<<39||end>>32!=address>>32){return Err(Error::Address);}
    let mut out=[0u8;TX_DESCRIPTOR_BYTES];
    out[..2].copy_from_slice(&1u16.to_le_bytes());
    out[2..4].copy_from_slice(&length.to_le_bytes());
    put64(&mut out,4,address);
    Ok(out)
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::alloc::vec;
    fn rec(b:&mut Vec<u8>,kind:u32,dest:u32,data:&[u8]){
        b.extend(kind.to_le_bytes());b.extend(((data.len()+4)as u32).to_le_bytes());
        b.extend(dest.to_le_bytes());b.extend(data);
        while b.len()%4!=0{b.push(0);}
    }
    fn firmware()->Vec<u8>{
        let mut b=vec![0;88];b[4..8].copy_from_slice(&0x0a4c5749u32.to_le_bytes());
        rec(&mut b,25,0x800000,&[99]); // secure INIT not runtime
        rec(&mut b,24,0x800000,&[1,2,3]);
        rec(&mut b,24,0xffff_cccc,&[]);
        rec(&mut b,24,0x400000,&[4,5]);
        rec(&mut b,24,0xaaaa_bbbb,&[]);
        rec(&mut b,24,0x1000,&[6]);
        b
    }
    #[test]fn secure_runtime_map(){
        let b=firmware();let p=Plan::parse(&b).unwrap();
        assert!(p.secure);assert_eq!(p.counts,[1,1,1]);assert_eq!(p.payload_bytes,6);
        assert_eq!(p.pages,FW_FIRST+3);
        let base=0x20_1000;let c=p.context(base,0x340).unwrap();
        let ptr=|i|u64::from_le_bytes(c[i..i+8].try_into().unwrap());
        assert_eq!(c[4..6],448u16.to_le_bytes());assert_eq!(ptr(24),base+4096);
        assert_eq!(ptr(LMAC_MAP),base+(FW_FIRST*PAGE)as u64);
        assert_eq!(ptr(UMAC_MAP),base+((FW_FIRST+1)*PAGE)as u64);
        assert_eq!(ptr(PAGED_MAP),base+((FW_FIRST+2)*PAGE)as u64);
        assert_eq!(ptr(UMAC_MAP+8),0);
        assert!(p.context(base+1,0x340).is_err());
    }
    #[test]fn malformed_and_descriptors(){
        let mut b=firmware();b.truncate(b.len()-1);assert!(Plan::parse(&b).is_err());
        assert_eq!(free_descriptor(0x2000,3).unwrap(),0x2003u64.to_le_bytes());
        assert!(free_descriptor(0x2001,3).is_err());assert!(free_descriptor(0x2000,0).is_err());
        let c=command_descriptor(0x2000,80).unwrap();
        assert_eq!(&c[..12],&[1,0,80,0,0,32,0,0,0,0,0,0]);
        assert!(command_descriptor(0xffff_fff0,32).is_err());
    }
}
