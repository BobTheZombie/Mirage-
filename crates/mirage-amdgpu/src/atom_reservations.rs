//! Read-only VFCT and ATOM VRAM reservations. No ATOM bytecode executes.
//! All addresses in the reservation tables are offsets into local VRAM.
//! Format provenance: docs/AMDGPU-STAGE3.md.
use crate::memory::Extent;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Error { Missing,Malformed,Unsupported,Ambiguous,Range,NoDriverRegion,Overlap }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Reservations {
    pub revision:(u8,u8),
    pub firmware:Extent,
    pub driver:Extent,
}
fn u16_at(b:&[u8],i:usize)->Result<u16,Error>{
    Ok(u16::from_le_bytes(b.get(i..i.checked_add(2).ok_or(Error::Malformed)?)
        .ok_or(Error::Malformed)?.try_into().map_err(|_|Error::Malformed)?))
}
fn u32_at(b:&[u8],i:usize)->Result<u32,Error>{
    Ok(u32::from_le_bytes(b.get(i..i.checked_add(4).ok_or(Error::Malformed)?)
        .ok_or(Error::Malformed)?.try_into().map_err(|_|Error::Malformed)?))
}
/// ACPI VFCT contains one or more PCI-matched GOP VBIOS images. Do not
/// mistake the trailing library image for a ROM or accept a duplicate.
pub fn vfct_rom(b:&[u8],bus:u8,device:u8,function:u8)->Result<&[u8],Error>{
    if b.len()<76 || b.get(..4)!=Some(b"VFCT") ||
        u32_at(b,4)? as usize!=b.len() ||
        b.iter().fold(0u8,|a,&v|a.wrapping_add(v))!=0 {
        return Err(Error::Malformed);
    }
    let mut offset=u32_at(b,52)? as usize;
    let lib=u32_at(b,56)? as usize;
    let end=if lib==0{b.len()}else{lib};
    if offset<76||offset>=end||end>b.len(){return Err(Error::Malformed);}
    let mut found=None;
    for _ in 0..64 {
        if offset==end{return found.ok_or(Error::Missing);}
        let header_end=offset.checked_add(28).filter(|&e|e<=end).ok_or(Error::Malformed)?;
        let h=&b[offset..header_end];
        let len=u32_at(h,24)? as usize;
        let next=header_end.checked_add(len).filter(|&e|e<=end).ok_or(Error::Malformed)?;
        if u32_at(h,0)?==bus as u32 && u32_at(h,4)?==device as u32
            && u32_at(h,8)?==function as u32 && u16_at(h,12)?==0x1002
            && u16_at(h,14)?==0x1636 {
            if len==0{return Err(Error::Malformed);}
            if found.is_some(){return Err(Error::Ambiguous);}
            found=Some(&b[header_end..next]);
        }
        offset=next;
    }
    Err(Error::Malformed)
}
fn table(b:&[u8],offset:usize,min:usize)->Result<&[u8],Error>{
    if offset<0x4a{return Err(Error::Malformed);}
    let bytes=u16_at(b,offset)? as usize;
    if bytes<min{return Err(Error::Malformed);}
    b.get(offset..offset.checked_add(bytes).ok_or(Error::Malformed)?).ok_or(Error::Malformed)
}
fn end(e:Extent)->Result<u64,Error>{e.base.checked_add(e.bytes).ok_or(Error::Range)}
fn overlap(a:Extent,b:Extent)->Result<bool,Error>{
    Ok(a.bytes!=0 && b.bytes!=0 && a.base<end(b)? && b.base<end(a)?)
}
/// Parse posted ATOM reservations. On v2.1 the driver size is a scratch
/// requirement, not a requirement that firmware donate GPU memory.
pub fn reservations(rom:&[u8],total:u64)->Result<Reservations,Error>{
    if total==0||total>64u64<<30||rom.get(..2)!=Some(&[0x55,0xaa]){
        return Err(Error::Malformed);
    }
    let hdr=table(rom,u16_at(rom,0x48)? as usize,34)?;
    if hdr.get(4..8)!=Some(b"ATOM")||hdr[2]!=2||hdr[3]!=2{return Err(Error::Unsupported);}
    let master=table(rom,u16_at(hdr,32)? as usize,28)?;
    if master[2]!=2||master[3]!=1{return Err(Error::Unsupported);}
    let off=u16_at(master,4+11*2)? as usize;
    if off==0{return Err(Error::Missing);}
    let usage=table(rom,off,12)?;
    // The upper address bits can encode VRAM-operation flags. Bounds on
    // converted offsets reject those flags rather than interpreting them.
    let rev=(usage[2],usage[3]);
    let fw=Extent{base:u64::from(u32_at(usage,4)?)<<10,bytes:u64::from(u16_at(usage,8)?)<<10};
    let driver=match rev {
        (2,1)=>{
            let size=u64::from(u16_at(usage,10)?)<<10;
            // A zero-size firmware area at address zero is valid on APUs.
            // Do not turn a CPU scratch request into a fictitious VRAM range.
            if fw.base<size { Extent{base:0,bytes:0} }
            else { Extent{base:fw.base.checked_sub(size).ok_or(Error::Range)?,bytes:size} }
        }
        (2,2)=>{
            if usage.len()<20{return Err(Error::Malformed);}
            Extent{base:u64::from(u32_at(usage,12)?)<<10,bytes:u64::from(u32_at(usage,16)?)<<10}
        }
        _=>return Err(Error::Unsupported),
    };
    // Zero-sized reservations are legitimate, but neither they nor a scratch
    // size alone admit any hardware memory. The caller must prove UMA ownership.
    if end(fw)?>total||end(driver)?>total{return Err(Error::Range);}
    if overlap(fw,driver)?{return Err(Error::Overlap);}
    Ok(Reservations{revision:rev,firmware:fw,driver})
}

/// A private local VRAM arena, selected from a *separately* proven and
/// quarantined APU UMA aperture. Always leave legacy VGA / pre-OS scratch,
/// the top 16 MiB, the actual boot scanout and all ATOM extents untouched.
/// The caller must also check every physical boot-map entry in the arena.
pub const ARENA_ALIGN:u64=4*1024*1024;
pub const ARENA_BYTES:u64=12*1024*1024;
pub fn local_arena(r:Reservations,fb:Extent,total:u64,start:u64)->Result<Extent,Error>{
    const GUARD:u64=16*1024*1024;
    if fb.bytes==0||end(fb)?>total||end(r.firmware)?>total||end(r.driver)?>total{
        return Err(Error::Range);
    }
    let limit=total.checked_sub(GUARD).ok_or(Error::Range)?;
    let mut at=start.max(GUARD).checked_add(ARENA_ALIGN-1).ok_or(Error::Range)? & !(ARENA_ALIGN-1);
    while at.checked_add(ARENA_BYTES).is_some_and(|e|e<=limit){
        let a=Extent{base:at,bytes:ARENA_BYTES};
        if !overlap(a,fb)?&&!overlap(a,r.firmware)?&&!overlap(a,r.driver)?{
            return Ok(a);
        }
        at=at.checked_add(ARENA_ALIGN).ok_or(Error::Range)?;
    }
    Err(Error::NoDriverRegion)
}

/// Translate the boot framebuffer into a VRAM offset, using independently
/// sized BAR0 or the firmware-reserved CPU physical UMA aperture.
pub fn framebuffer_offset(uma:Extent,bar0:Option<Extent>,fb:Extent)->Result<Extent,Error>{
    if fb.bytes==0{return Err(Error::Range);}
    let convert=|a:Extent|{
        let offset=fb.base.checked_sub(a.base)?;
        (offset.checked_add(fb.bytes)?<=a.bytes && offset+fb.bytes<=uma.bytes)
            .then_some(Extent{base:offset,bytes:fb.bytes})
    };
    match (convert(uma),bar0.and_then(convert)){
        (Some(a),Some(b)) if a!=b=>Err(Error::Ambiguous),
        (Some(a),_)|(_,Some(a))=>Ok(a),
        _=>Err(Error::Range)
    }
}
/// Carve one to three contiguous pages from the declared driver region.
/// Retain the lower 16 MiB (legacy scanout/scratch) and active framebuffer.
/// No general VRAM availability, mapping or DMA ownership is inferred.
pub fn ring_span(r:Reservations,fb:Extent,total:u64,pages:u64)->Result<Extent,Error>{
    if !(1..=3).contains(&pages)||end(fb)?>total||end(r.driver)?>total||end(r.firmware)?>total{
        return Err(Error::Range);
    }
    let mut at=r.driver.base.max(16*1024*1024).checked_add(4095).ok_or(Error::Range)?&!4095;
    let limit=end(r.driver)?;
    if overlap(r.driver,r.firmware)?{return Err(Error::Overlap);}
    let mut span=Extent{base:at,bytes:pages*4096};
    if overlap(span,fb)?{
        at=end(fb)?.checked_add(4095).ok_or(Error::Range)?&!4095;
        span.base=at;
    }
    if at<r.driver.base||end(span)?>limit||overlap(span,fb)?||overlap(span,r.firmware)?{
        return Err(Error::NoDriverRegion);
    }
    Ok(span)
}
/// Preserve the existing one-page PSP ring admission path.
pub fn ring_page(r:Reservations,fb:Extent,total:u64)->Result<Extent,Error>{
    ring_span(r,fb,total,1)
}

#[cfg(test)]
mod tests{
    use super::*;
    fn set16(b:&mut[u8],i:usize,v:u16){b[i..i+2].copy_from_slice(&v.to_le_bytes());}
    fn set32(b:&mut[u8],i:usize,v:u32){b[i..i+4].copy_from_slice(&v.to_le_bytes());}
    fn rom()->[u8;512]{
        let mut r=[0;512];r[..2].copy_from_slice(&[0x55,0xaa]);set16(&mut r,0x48,0x80);
        set16(&mut r,0x80,34);r[0x82]=2;r[0x83]=2;r[0x84..0x88].copy_from_slice(b"ATOM");
        set16(&mut r,0xa0,0xc0);set16(&mut r,0xc0,28);r[0xc2]=2;r[0xc3]=1;
        set16(&mut r,0xda,0x100);set16(&mut r,0x100,12);r[0x102]=2;r[0x103]=1;
        set32(&mut r,0x104,512*1024-64);set16(&mut r,0x108,64);set16(&mut r,0x10a,16);
        r
    }
    #[test]
    fn reservations_and_nonoverlap(){
        let r=reservations(&rom(),512<<20).unwrap();
        assert_eq!(r.driver,Extent{base:(512<<20)-(80<<10),bytes:16<<10});
        let fb=Extent{base:0,bytes:4<<20};
        assert_eq!(ring_page(r,fb,512<<20).unwrap().base,r.driver.base);
        assert!(ring_page(r,r.driver,512<<20).is_err());
        let mut bad=rom();set32(&mut bad,0x104,0x80000000);
        assert!(reservations(&bad,512<<20).is_err());
        set32(&mut bad,0x104,512*1024);
        assert!(reservations(&bad,512<<20).is_err());
    }
    #[test]
    fn command_span_is_bounded_and_avoids_scanout(){
        let total=512<<20;
        let r=reservations(&rom(),total).unwrap();
        let fb=Extent{base:0,bytes:4<<20};
        assert_eq!(ring_span(r,fb,total,3),Ok(Extent{base:r.driver.base,bytes:12288}));
        assert_eq!(ring_span(r,fb,total,1),ring_page(r,fb,total));
        assert_eq!(ring_span(r,fb,total,0),Err(Error::Range));
        assert_eq!(ring_span(r,fb,total,4),Err(Error::Range));
        let first=Extent{base:r.driver.base,bytes:4096};
        assert_eq!(ring_span(r,first,total,3),Ok(Extent{base:r.driver.base+4096,bytes:12288}));
        let middle=Extent{base:r.driver.base+4096,bytes:4096};
        assert!(ring_page(r,middle,total).is_ok());
        assert_eq!(ring_span(r,middle,total,3),Err(Error::NoDriverRegion));
        let tiny=Reservations{driver:Extent{base:r.driver.base,bytes:4096},..r};
        assert!(ring_page(tiny,fb,total).is_ok());
        assert_eq!(ring_span(tiny,fb,total,3),Err(Error::NoDriverRegion));
    }
    #[test]
    fn vfct_matches_device_and_validates_checksum(){
        let mut b=[0;76+28+512];b[..4].copy_from_slice(b"VFCT");
        let len=b.len() as u32;set32(&mut b,4,len);set32(&mut b,52,76);
        set32(&mut b,76,3);set16(&mut b,88,0x1002);set16(&mut b,90,0x1636);
        set32(&mut b,100,512);b[104..].copy_from_slice(&rom());
        b[9]=0u8.wrapping_sub(b.iter().fold(0u8,|a,&x|a.wrapping_add(x)));
        assert!(reservations(vfct_rom(&b,3,0,0).unwrap(),512<<20).is_ok());
        assert_eq!(vfct_rom(&b,2,0,0),Err(Error::Missing));
        b[104]^=1;assert_eq!(vfct_rom(&b,3,0,0),Err(Error::Malformed));
    }
    #[test]
    fn local_arena_does_not_require_firmware_driver_scratch(){
        let mut b=rom();set32(&mut b,0x104,0);set16(&mut b,0x108,0);set16(&mut b,0x10a,0);
        let total=512<<20;
        let r=reservations(&b,total).unwrap();
        assert_eq!(r.driver.bytes,0);
        let fb=Extent{base:16<<20,bytes:8<<20};
        assert_eq!(local_arena(r,fb,total,0).unwrap().base,24<<20);
        assert!(local_arena(r,fb,total,total-16*1024*1024).is_err());
        let r=Reservations{firmware:Extent{base:24<<20,bytes:4<<20},..r};
        assert_eq!(local_arena(r,fb,total,0).unwrap().base,28<<20);
    }
    #[test]
    fn framebuffer_alias_is_bounded(){
        let uma=Extent{base:0x410000000,bytes:512<<20};
        let bar=Extent{base:0xfae0000000,bytes:512<<20};
        assert_eq!(framebuffer_offset(uma,Some(bar),Extent{base:bar.base+4096,bytes:4096}),
            Ok(Extent{base:4096,bytes:4096}));
        assert!(framebuffer_offset(uma,Some(bar),Extent{base:bar.base+bar.bytes,bytes:4096}).is_err());
    }
}
