//! Allocation-free dual-stack packet codec for a future supervised netd.
//! Rejects fragments and unsupported IPv6 extension headers; no routing policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Address { V4([u8;4]), V6([u8;16]) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Truncated, Invalid, Checksum, Unsupported }
#[derive(Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    pub source: Address, pub destination: Address, pub protocol: u8,
    pub hop_limit: u8, pub payload: &'a [u8],
}
fn word(b: &[u8]) -> usize { u16::from_be_bytes([b[0],b[1]]) as usize }
fn sum(bytes: &[u8], mut n: u64) -> u64 {
    for pair in bytes.chunks(2) {
        n += ((pair[0] as u64) << 8) | pair.get(1).copied().unwrap_or(0) as u64;
    }
    n
}
fn fold(mut n: u64) -> u16 {
    while n >> 16 != 0 { n = (n & 65535) + (n >> 16); }
    !(n as u16)
}
pub fn checksum(bytes: &[u8]) -> u16 { fold(sum(bytes,0)) }
pub fn parse(b: &[u8]) -> Result<Packet<'_>, Error> {
    match b.first().ok_or(Error::Truncated)? >> 4 {
        4 => {
            if b.len()<20 { return Err(Error::Truncated); }
            let h=(b[0]&15) as usize*4; let total=word(&b[2..4]);
            if h<20 || total<h { return Err(Error::Invalid); }
            if total>b.len() { return Err(Error::Truncated); }
            if checksum(&b[..h])!=0 { return Err(Error::Checksum); }
            if word(&b[6..8])&0xbfff!=0 { return Err(Error::Unsupported); }
            Ok(Packet {source:Address::V4(b[12..16].try_into().unwrap()),
                destination:Address::V4(b[16..20].try_into().unwrap()),
                protocol:b[9],hop_limit:b[8],payload:&b[h..total]})
        }
        6 => {
            if b.len()<40 { return Err(Error::Truncated); }
            let total=40+word(&b[4..6]);
            if total>b.len() { return Err(Error::Truncated); }
            if !matches!(b[6],6|17|58|59) { return Err(Error::Unsupported); }
            Ok(Packet {source:Address::V6(b[8..24].try_into().unwrap()),
                destination:Address::V6(b[24..40].try_into().unwrap()),
                protocol:b[6],hop_limit:b[7],payload:&b[40..total]})
        }
        _ => Err(Error::Invalid),
    }
}
pub fn encode(src:Address,dst:Address,protocol:u8,hop:u8,payload:&[u8],out:&mut[u8])->Result<usize,Error>{
    let h=match (src,dst) {(Address::V4(_),Address::V4(_))=>20,(Address::V6(_),Address::V6(_))=>40,_=>return Err(Error::Invalid)};
    let n=h+payload.len();
    if payload.len()>65535 || (h==20 && n>65535) {return Err(Error::Invalid);}
    if out.len()<n {return Err(Error::Truncated);}
    out[..h].fill(0);
    match (src,dst) {
        (Address::V4(a),Address::V4(b))=>{
            out[0]=0x45;out[2..4].copy_from_slice(&(n as u16).to_be_bytes());
            out[6]=0x40;out[8]=hop;out[9]=protocol;
            out[12..16].copy_from_slice(&a);out[16..20].copy_from_slice(&b);
            let cs=checksum(&out[..20]);out[10..12].copy_from_slice(&cs.to_be_bytes());
        }
        (Address::V6(a),Address::V6(b))=>{
            if !matches!(protocol,6|17|58|59){return Err(Error::Unsupported);}
            out[0]=0x60;out[4..6].copy_from_slice(&(payload.len() as u16).to_be_bytes());
            out[6]=protocol;out[7]=hop;out[8..24].copy_from_slice(&a);out[24..40].copy_from_slice(&b);
        }
        _=>return Err(Error::Invalid),
    }
    out[h..n].copy_from_slice(payload);Ok(n)
}
pub fn transport_checksum(src:Address,dst:Address,protocol:u8,bytes:&[u8])->Result<u16,Error>{
    if bytes.len()>65535 {return Err(Error::Invalid);}
    let n=match (src,dst){
        (Address::V4(a),Address::V4(b))=>sum(&b,sum(&a,protocol as u64+bytes.len() as u64)),
        (Address::V6(a),Address::V6(b))=>sum(&b,sum(&a,protocol as u64+bytes.len() as u64)),
        _=>return Err(Error::Invalid),
    };
    Ok(fold(sum(bytes,n)))
}
pub fn udp_encode(src:Address,dst:Address,sport:u16,dport:u16,payload:&[u8],out:&mut[u8])->Result<usize,Error>{
    if payload.len()>65527 || dport==0 {return Err(Error::Invalid);}
    let n=8+payload.len();if out.len()<n{return Err(Error::Truncated);}
    out[..2].copy_from_slice(&sport.to_be_bytes());out[2..4].copy_from_slice(&dport.to_be_bytes());
    out[4..6].copy_from_slice(&(n as u16).to_be_bytes());out[6..8].fill(0);out[8..n].copy_from_slice(payload);
    let c=transport_checksum(src,dst,17,&out[..n])?;out[6..8].copy_from_slice(&(if c==0{65535}else{c}).to_be_bytes());Ok(n)
}
pub fn udp_decode<'a>(p:&Packet<'a>)->Result<(u16,u16,&'a[u8]),Error>{
    let b=p.payload;if p.protocol!=17{return Err(Error::Unsupported);}
    if b.len()<8{return Err(Error::Truncated);}
    let n=word(&b[4..6]);if n<8||n!=b.len(){return Err(Error::Invalid);}
    if word(&b[6..8])==0 {if matches!(p.source,Address::V6(_)){return Err(Error::Checksum);}}
    else if transport_checksum(p.source,p.destination,17,b)?!=0{return Err(Error::Checksum);}
    Ok((word(b) as u16,word(&b[2..]) as u16,&b[8..]))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn dual_stack_udp_roundtrip(){
        for (a,b) in [(Address::V4([10,0,0,1]),Address::V4([10,0,0,2])),(Address::V6([1;16]),Address::V6([2;16]))]{
            let mut udp=[0;32];let n=udp_encode(a,b,1234,53,b"abc",&mut udp).unwrap();
            let mut ip=[0;128];let n=encode(a,b,17,64,&udp[..n],&mut ip).unwrap();
            let p=parse(&ip[..n]).unwrap();assert_eq!(udp_decode(&p),Ok((1234,53,&b"abc"[..])));
            ip[n-1]^=1;assert_eq!(udp_decode(&parse(&ip[..n]).unwrap()),Err(Error::Checksum));
            assert_eq!(parse(&ip[..n-1]),Err(Error::Truncated));
        }
    }
}
