//! Intel AX200 firmware preparation, not a device transport.
//! No DMA or register writes are issued here.
pub const AX200_VENDOR:u16=0x8086;
pub const AX200_DEVICE:u16=0x2723;
pub const AX200_FIRMWARE:&str="iwlwifi-cc-a0-72.ucode";
pub const AX200_PNVM:&str="iwlwifi-cc-a0.pnvm";
pub const fn matches(vendor:u16,device:u16,class:u8,subclass:u8)->bool{
    vendor==AX200_VENDOR && device==AX200_DEVICE && class==2 && subclass==0x80
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum FirmwareError { Truncated, InvalidMagic, InvalidLength }
fn le(b:&[u8])->u32{u32::from_le_bytes(b[..4].try_into().unwrap())}
pub struct Firmware<'a>{pub version:u32,records:&'a[u8]}
#[derive(Debug,PartialEq,Eq)]
pub struct Tlv<'a>{pub kind:u32,pub bytes:&'a[u8]}
impl<'a> Firmware<'a>{
    pub fn parse(b:&'a[u8])->Result<Self,FirmwareError>{
        // Intel TLV ucode header: zero, magic, 64-byte human string, version,
        // build, reserved u64. Records are padded to 4 bytes.
        if b.len()<88{return Err(FirmwareError::Truncated);}
        if le(b)!=0 || le(&b[4..])!=0x0a4c5749{return Err(FirmwareError::InvalidMagic);}
        let f=Self{version:le(&b[72..]),records:&b[88..]};
        let mut count=0;for record in f.records(){record?;count+=1;}
        if count==0{return Err(FirmwareError::InvalidLength);}
        Ok(f)
    }
    pub fn records(&self)->Records<'a>{Records(self.records)}
}
pub struct Records<'a>(&'a[u8]);
impl<'a> Iterator for Records<'a>{
    type Item=Result<Tlv<'a>,FirmwareError>;
    fn next(&mut self)->Option<Self::Item>{
        let b=self.0;if b.is_empty(){return None;}
        self.0=&[];
        if b.len()<8{return Some(Err(FirmwareError::Truncated));}
        let n=le(&b[4..]) as usize;
        let Some(padded)=n.checked_add(3).map(|x|x&!3) else{return Some(Err(FirmwareError::InvalidLength));};
        if padded>b.len()-8{return Some(Err(FirmwareError::Truncated));}
        self.0=&b[8+padded..];Some(Ok(Tlv{kind:le(b),bytes:&b[8..8+n]}))
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn ax200_and_tlv(){
        assert!(matches(0x8086,0x2723,2,0x80));assert!(!matches(0x8086,0x2725,2,0x80));
        let mut b=[0u8;100];b[4..8].copy_from_slice(&0x0a4c5749u32.to_le_bytes());
        b[88..92].copy_from_slice(&19u32.to_le_bytes());b[92..96].copy_from_slice(&3u32.to_le_bytes());
        b[96..99].copy_from_slice(b"abc");let f=Firmware::parse(&b).unwrap();
        assert_eq!(f.records().next().unwrap().unwrap().bytes,b"abc");
        assert!(Firmware::parse(&b[..99]).is_err());
    }
}
