//! Bounded RSDP/SDT catalog. The caller supplies validated read-only firmware
//! mappings; this module never dereferences a physical address itself.
use alloc::vec::Vec;
use super::{AcpiError,Rsdp,SdtHeader,parse_rsdp,parse_sdt_header,le_u32,le_u64};
use super::power::{PowerInfo,parse_power_info};
const MAX_ROOT:usize=64*1024;
const MAX_TABLE:usize=2*1024*1024;
const MAX_TOTAL:usize=8*1024*1024;
const MAX_TABLES:usize=256;
#[derive(Clone,Copy)]
pub struct Table<'a>{pub address:u64,pub header:SdtHeader,pub bytes:&'a [u8]}
pub struct Catalog<'a>{
    pub rsdp:Rsdp,pub root:Table<'a>,pub tables:Vec<Table<'a>>,
    pub power:Option<PowerInfo>,pub unavailable:u32,pub duplicates:u32,pub limited:bool,
}
fn table<'a>(read:&mut impl FnMut(u64,usize)->Option<&'a [u8]>,
    at:u64,max:usize)->Result<Table<'a>,AcpiError>{
    if at==0{return Err(AcpiError::InvalidLength);}
    let h=read(at,36).ok_or(AcpiError::Truncated)?;
    let n=le_u32(h,4)? as usize;
    if !(36..=max).contains(&n){return Err(AcpiError::InvalidLength);}
    let b=read(at,n).and_then(|b|b.get(..n)).ok_or(AcpiError::Truncated)?;
    let header=parse_sdt_header(b)?;
    if header.length as usize!=n{return Err(AcpiError::InvalidLength);}
    Ok(Table{address:at,header,bytes:b})
}
impl<'a> Catalog<'a>{
    pub fn discover(at:u64,mut read:impl FnMut(u64,usize)->Option<&'a [u8]>)->Result<Self,AcpiError>{
        let first=read(at,20).and_then(|b|b.get(..20)).ok_or(AcpiError::Truncated)?;
        let rsdp=if first[15]>=2{
            let head=read(at,36).ok_or(AcpiError::Truncated)?;
            let n=le_u32(head,20)? as usize;
            if !(36..=4096).contains(&n){return Err(AcpiError::InvalidLength);}
            parse_rsdp(read(at,n).and_then(|b|b.get(..n)).ok_or(AcpiError::Truncated)?)?
        }else{parse_rsdp(first)?};
        // Only a valid, correctly-typed, aligned root list is accepted.
        let root_for=|read:&mut _,at,sig:&[u8;4],width|{
            let t=table(read,at,MAX_ROOT)?;
            if &t.header.signature!=sig || (t.bytes.len()-36)%width!=0{return Err(AcpiError::BadSignature);}
            Ok((t,width))
        };
        let (root,width)=rsdp.xsdt_address.filter(|&p|p!=0)
            .and_then(|p|root_for(&mut read,p,b"XSDT",8).ok())
            .map(Ok).unwrap_or_else(||root_for(&mut read,rsdp.rsdt_address as u64,b"RSDT",4))?;
        let mut cat=Self{rsdp,root,tables:Vec::new(),power:None,unavailable:0,duplicates:0,limited:false};
        let mut total=root.bytes.len();
        let count=(root.bytes.len()-36)/width;
        if count>MAX_TABLES{cat.limited=true;}
        cat.tables.try_reserve(count.min(MAX_TABLES)+1).map_err(|_|AcpiError::InvalidLength)?;
        for e in root.bytes[36..].chunks_exact(width).take(MAX_TABLES){
            let addr=if width==8{le_u64(e,0)?}else{le_u32(e,0)? as u64};
            if addr==root.address || cat.tables.iter().any(|t|t.address==addr){cat.duplicates+=1;continue;}
            let remaining=MAX_TOTAL.saturating_sub(total);
            if remaining<36{cat.limited=true;break;}
            match table(&mut read,addr,MAX_TABLE.min(remaining)){
                Ok(t)=>{total+=t.bytes.len();cat.tables.push(t);}
                Err(_)=>cat.unavailable+=1,
            }
        }
        let mut fadts=cat.tables.iter().filter(|t|&t.header.signature==b"FACP");
        if let Some(fadt)=fadts.next(){
            if fadts.next().is_none(){cat.power=parse_power_info(fadt.bytes).ok();}
        }
        if let Some(p)=cat.power{
            if p.dsdt!=0 && !cat.tables.iter().any(|t|t.address==p.dsdt && &t.header.signature==b"DSDT"){
                match table(&mut read,p.dsdt,MAX_TABLE.min(MAX_TOTAL.saturating_sub(total))){
                    Ok(t) if &t.header.signature==b"DSDT"=>cat.tables.push(t),
                    _=>cat.unavailable+=1,
                }
            }
        }
        Ok(cat)
    }
    pub fn find(&self,signature:&[u8;4])->Option<Table<'a>>{
        self.tables.iter().find(|t|&t.header.signature==signature).copied()
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use alloc::{vec,vec::Vec};
    fn sdt(sig:&[u8;4],n:usize)->Vec<u8>{let mut b=vec![0;n];b[..4].copy_from_slice(sig);b[4..8].copy_from_slice(&(n as u32).to_le_bytes());b}
    fn seal(b:&mut [u8],off:usize){b[off]=0;b[off]=0u8.wrapping_sub(b.iter().fold(0u8,|a,v|a.wrapping_add(*v)));}
    #[test]fn catalog_root_dsdt_and_bad_child(){
        let mut rsdp=vec![0;36];rsdp[..8].copy_from_slice(b"RSD PTR ");rsdp[15]=2;rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());rsdp[24..32].copy_from_slice(&0x2000u64.to_le_bytes());seal(&mut rsdp[..20],8);seal(&mut rsdp,32);
        let mut root=sdt(b"XSDT",60);root[36..44].copy_from_slice(&0x3000u64.to_le_bytes());root[44..52].copy_from_slice(&0x3000u64.to_le_bytes());root[52..60].copy_from_slice(&0x5000u64.to_le_bytes());seal(&mut root,9);
        let mut fadt=sdt(b"FACP",148);fadt[140..148].copy_from_slice(&0x4000u64.to_le_bytes());seal(&mut fadt,9);
        let mut dsdt=sdt(b"DSDT",36);seal(&mut dsdt,9);
        let bad=sdt(b"SSDT",36);
        let read=|a,n|{let b=&match a{0x1000=>&rsdp,0x2000=>&root,0x3000=>&fadt,0x4000=>&dsdt,0x5000=>&bad,_=>return None}[..];b.get(..n)};
        let c=Catalog::discover(0x1000,read).unwrap();
        assert_eq!(c.tables.len(),2);assert_eq!(c.duplicates,1);assert_eq!(c.unavailable,1);
        assert_eq!(c.find(b"DSDT").unwrap().address,0x4000);
    }
    #[test]fn catalog_falls_back_to_valid_rsdt(){
        let mut r=[0u8;36];r[..8].copy_from_slice(b"RSD PTR ");r[15]=2;
        r[16..20].copy_from_slice(&0x2000u32.to_le_bytes());r[20..24].copy_from_slice(&36u32.to_le_bytes());
        r[24..32].copy_from_slice(&0x3000u64.to_le_bytes());seal(&mut r[..20],8);seal(&mut r,32);
        let mut root=sdt(b"RSDT",36);seal(&mut root,9);
        let bad=sdt(b"XSDT",36);
        let c=Catalog::discover(0x1000,|a,n|match a{0x1000=>r.get(..n),0x2000=>root.get(..n),0x3000=>bad.get(..n),_=>None}).unwrap();
        assert_eq!(c.root.header.signature,*b"RSDT");
    }
    #[test]fn catalog_never_follows_invalid_root(){
        let mut r=[0u8;20];r[..8].copy_from_slice(b"RSD PTR ");r[16..20].copy_from_slice(&0x2000u32.to_le_bytes());seal(&mut r,8);
        let mut root=sdt(b"RSDT",40);root[36..40].copy_from_slice(&0x3000u32.to_le_bytes()); // bad checksum
        assert!(Catalog::discover(0x1000,|a,n|match a{0x1000=>r.get(..n),0x2000=>root.get(..n),_=>panic!("bad root followed")}).is_err());
    }
}
