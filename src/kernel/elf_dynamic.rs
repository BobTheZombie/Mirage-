//! Restricted ELF64 RELA relocation mechanism for future dynamic linking.
//! Does not map ELF files, resolve dynamic symbols or execute an interpreter.
//! Callers supply a private, not-yet-executable staging image and validated
//! writable PT_LOAD ranges. All records are checked before any mutation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelocationError { Format, Unsupported, Bounds, Overflow, Duplicate }
#[derive(Clone, Copy)]
pub struct WritableRange {
    /// Relative virtual address, not a file offset.
    pub start: u64,
    pub len: u64,
}
const RELA_BYTES:usize=24;
const R_X86_64_NONE:u32=0;
const R_X86_64_RELATIVE:u32=8;
const USER_LIMIT:u64=0x0000_8000_0000_0000;

fn word(b:&[u8])->u64{u64::from_le_bytes(b.try_into().expect("fixed ELF word"))}
fn relocation(entry:&[u8],bias:u64,origin:u64,len:usize,ranges:&[WritableRange])
    ->Result<Option<(usize,u64)>,RelocationError>{
    let target=word(&entry[..8]);
    let info=word(&entry[8..16]);
    let addend=word(&entry[16..24]) as i64;
    let kind=info as u32;
    if kind==R_X86_64_NONE{return Ok(None);}
    if kind!=R_X86_64_RELATIVE||info>>32!=0{return Err(RelocationError::Unsupported);}
    let end=target.checked_add(8).ok_or(RelocationError::Overflow)?;
    if !ranges.iter().any(|r|target>=r.start&&r.start.checked_add(r.len).map_or(false,|x|end<=x)){
        return Err(RelocationError::Bounds);
    }
    let at=usize::try_from(target.checked_sub(origin).ok_or(RelocationError::Bounds)?)
        .map_err(|_|RelocationError::Bounds)?;
    if at.checked_add(8).map_or(true,|e|e>len){return Err(RelocationError::Bounds);}
    let value=if addend>=0{bias.checked_add(addend as u64)}else{bias.checked_sub(addend.unsigned_abs())}
        .ok_or(RelocationError::Overflow)?;
    if value>=USER_LIMIT{return Err(RelocationError::Bounds);}
    Ok(Some((at,value)))
}
/// Apply symbol-free relative relocations into private staging memory. Reject
/// non-relative entries, overlaps and relocations outside writable segments.
/// 'origin' is the ELF virtual address corresponding to image byte zero;
/// 'bias' is the runtime ELF load bias. The input table must be independent
/// of the image, so relocation cannot modify the records being interpreted.
pub fn apply_relative_rela(image:&mut [u8],origin:u64,bias:u64,rela:&[u8],writable:&[WritableRange])
    ->Result<(),RelocationError>{
    extern crate alloc;
    use alloc::collections::BTreeMap;
    if rela.len()%RELA_BYTES!=0||bias>=USER_LIMIT{return Err(RelocationError::Format);}
    let mut writes=BTreeMap::new();
    for entry in rela.chunks_exact(RELA_BYTES){
        if let Some((at,value))=relocation(entry,bias,origin,image.len(),writable)?{
            if writes.range(..=at).next_back().map_or(false,|(&p,_)|p+8>at)||
               writes.range(at..).next().map_or(false,|(&p,_)|p<at+8){
                return Err(RelocationError::Duplicate);
            }
            writes.insert(at,value);
        }
    }
    for (at,value) in writes{image[at..at+8].copy_from_slice(&value.to_le_bytes());}
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    fn rela(offset:u64,kind:u64,addend:i64)->[u8;24]{
        let mut r=[0;24];r[..8].copy_from_slice(&offset.to_le_bytes());
        r[8..16].copy_from_slice(&kind.to_le_bytes());r[16..].copy_from_slice(&addend.to_le_bytes());r
    }
    #[test]
    fn relative_uses_64_bit_bias_and_signed_addend(){
        let mut b=[0;32];let w=[WritableRange{start:0x2000,len:32}];
        let bias=0x0000_5555_0000_0000;
        apply_relative_rela(&mut b,0x2000,bias,&rela(0x2008,8,-16),&w).unwrap();
        assert_eq!(word(&b[8..16]),bias-16);
    }
    #[test]
    fn invalid_record_never_partially_applies(){
        let mut b=[0xaa;32];let w=[WritableRange{start:0x2000,len:16}];
        let mut r=[0;48];r[..24].copy_from_slice(&rela(0x2000,8,4));
        r[24..].copy_from_slice(&rela(0x2010,8,8));
        assert_eq!(apply_relative_rela(&mut b,0x2000,0x400000,&r,&w),Err(RelocationError::Bounds));
        assert_eq!(b,[0xaa;32]);
        assert_eq!(apply_relative_rela(&mut b,0x2000,0x400000,&rela(0x2000,6,0),&w),Err(RelocationError::Unsupported));
    }
    #[test]
    fn overlapping_writes_rejected(){
        let mut b=[0;32];let w=[WritableRange{start:0,len:32}];
        let mut r=[0;48];r[..24].copy_from_slice(&rela(0,8,4));r[24..].copy_from_slice(&rela(4,8,8));
        assert_eq!(apply_relative_rela(&mut b,0,0x400000,&r,&w),Err(RelocationError::Duplicate));
        assert_eq!(b,[0;32]);
    }
}
