//! Narrow AX200 22000 station TX/RX interface. Original wire encoders.
//! References: Intel fw/api/tx.h, rs.h, time-event.h, mac.h, rx.h,
//! pcie/tx-gen2.c (Linux v6.12). No raw firmware command interface.
use super::{ax200_scan::Bss,ax200_hcmd::{u16_at,u32_at},ax200_context::{self as ctx,TX_DESCRIPTOR_BYTES}};
pub const MAX_FRAME:usize=1800;
pub const SNAP:[u8;6]=[0xaa,0xaa,3,0,0,0];
type Result<T>=core::result::Result<T,&'static str>;
fn p16(b:&mut[u8],i:usize,v:u16){b[i..i+2].copy_from_slice(&v.to_le_bytes());}
fn p32(b:&mut[u8],i:usize,v:u32){b[i..i+4].copy_from_slice(&v.to_le_bytes());}
fn p64(b:&mut[u8],i:usize,v:u64){b[i..i+8].copy_from_slice(&v.to_le_bytes());}
/// Only WPA2-PSK/CCMP with PMF not required. No mixed TKIP fallback.
pub fn rsn_psk(b:&[u8])->bool{
    if b.len()<18||u16_at(b,0)!=1||b[2..6]!=[0,15,172,4]{return false;}
    let pc=u16_at(b,6)as usize;
    let Some(mut at)=8usize.checked_add(pc*4)else{return false;};
    if pc==0||at+2>b.len()||!b[8..at].chunks_exact(4).any(|c|c==[0,15,172,4]){return false;}
    let ac=u16_at(b,at)as usize;at+=2;
    let Some(end)=at.checked_add(ac*4)else{return false;};
    if ac==0||end>b.len()||!b[at..end].chunks_exact(4).any(|c|c==[0,15,172,2]){return false;}
    if b.len()==end{return true;}
    b.len()>=end+2&&u16_at(b,end)&(1<<6)==0
}
pub const RSN:[u8;22]=[48,20,1,0,0,15,172,4,1,0,0,15,172,4,1,0,0,15,172,2,0,0];
fn header(out:&mut[u8],fc:u16,mac:[u8;6],bssid:[u8;6],seq:u16){
    out[..24].fill(0);p16(out,0,fc);out[4..10].copy_from_slice(&bssid);
    out[10..16].copy_from_slice(&mac);out[16..22].copy_from_slice(&bssid);p16(out,22,(seq&0xfff)<<4);
}
pub fn auth(mac:[u8;6],bssid:[u8;6],seq:u16)->[u8;30]{
    let mut f=[0;30];header(&mut f,0xb0,mac,bssid,seq);p16(&mut f,26,1);f
}
pub fn assoc(mac:[u8;6],b:Bss,seq:u16,out:&mut[u8;128])->Result<usize>{
    if b.len==0||b.rate_len==0||b.beacon_int==0||b.security!=0&&(!b.psk||b.security!=3){return Err("association-profile-unsupported");}
    out.fill(0);header(out,0,mac,b.bssid,seq);
    p16(out,24,(b.capability&0x0431)|1);p16(out,26,10);
    let mut at=28;out[at]=0;out[at+1]=b.len;at+=2;out[at..at+b.len as usize].copy_from_slice(&b.ssid[..b.len as usize]);at+=b.len as usize;
    let count=b.rate_len as usize;let first=count.min(8);
    out[at]=1;out[at+1]=first as u8;at+=2;out[at..at+first].copy_from_slice(&b.rates[..first]);at+=first;
    if count>first{out[at]=50;out[at+1]=(count-first)as u8;at+=2;out[at..at+count-first].copy_from_slice(&b.rates[first..count]);at+=count-first;}
    if b.security==3{out[at..at+RSN.len()].copy_from_slice(&RSN);at+=RSN.len();}
    Ok(at)
}
pub fn response(frame:&[u8],mac:[u8;6],bssid:[u8;6],auth:bool)->Option<Result<u16>>{
    if frame.len()<30||frame[4..10]!=mac||frame[10..16]!=bssid||frame[16..22]!=bssid||u16_at(frame,0)&0x4703!=0{return None;}
    if auth{
        if u16_at(frame,0)&0xfc!=0xb0||u16_at(frame,24)!=0||u16_at(frame,26)!=2{return None;}
        Some(if u16_at(frame,28)==0{Ok(0)}else{Err("ap-authentication-rejected")})
    }else{
        if u16_at(frame,0)&0xfc!=0x10{return None;}
        let aid=u16_at(frame,28)&0x3fff;
        Some(if u16_at(frame,26)==0&&(1..=2007).contains(&aid){Ok(aid)}else{Err("ap-association-rejected")})
    }
}
pub fn time_event()->[u8;36]{
    let mut b=[0;36];p32(&mut b,4,1);p32(&mut b,16,500);p32(&mut b,24,1);
    p32(&mut b,28,9800);b[32]=1;p16(&mut b,34,0x803);b
}
/// API 72 SESSION_PROTECTION_CMD v1 (MAC_CONF group 3, command 5).
/// BSS MAC context zero/color zero, association configuration zero, ADD,
/// 900 ms converted to TU. No repeat or interval for association.
pub fn session_protection()->[u8;24]{
    let mut b=[0;24];p32(&mut b,4,1);p32(&mut b,12,900_000/1024);b
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ProtectionNotice{Started,Ended,Denied}
/// Notification v2 has four little-endian u32 values:
/// MAC ID, status, start, configuration ID. Match our only MAC and
/// association configuration before using it as proof of radio time.
pub fn protection_notice(b:&[u8])->Option<ProtectionNotice>{
    if b.len()!=16||u32_at(b,0)!=0||u32_at(b,12)!=0{return None;}
    match (u32_at(b,4),u32_at(b,8)){
        (1,1)=>Some(ProtectionNotice::Started),
        (1,0)=>Some(ProtectionNotice::Ended),
        (0,0|1)=>Some(ProtectionNotice::Denied),
        _=>None
    }
}
/// Three transfer buffers: 20-byte command prefix (device scratch),
/// 28-byte command/MAC remainder, body. No DMA outside owned page.
pub fn tx(frame:&[u8],queue:u16,index:u16,rate:u32,base:u64,
          buf:&mut[u8;2048])->Result<([u8;TX_DESCRIPTOR_BYTES],u16)>{
    if !(25..=MAX_FRAME).contains(&frame.len())||queue==0||queue>=512||index>=256||base%4096!=0{return Err("tx-buffer-invalid");}
    buf.fill(0);buf[0]=0x1c;p16(buf,2,((queue&31)<<8)|index);p16(buf,4,frame.len()as u16);
    p32(buf,8,3); // explicit host rate; encryption disabled (software CCMP)
    p32(buf,20,rate);buf[24..48].copy_from_slice(&frame[..24]);buf[48..48+frame.len()-24].copy_from_slice(&frame[24..]);
    let mut tfd=ctx::command_descriptor(base,20).map_err(|_|"tx-tfd-address")?;
    for (i,(offset,len)) in [(20,28),(48,frame.len()-24)].into_iter().enumerate(){
        ctx::command_descriptor(base+offset as u64,len as u16).map_err(|_|"tx-tfd-address")?;
        let at=12+i*10;p16(&mut tfd,at,len as u16);p64(&mut tfd,at+2,base+offset as u64);
    }
    p16(&mut tfd,0,3);Ok((tfd,frame.len().div_ceil(4)as u16))
}
pub fn tx_result(payload:&[u8],q:u16,next:u16)->Option<u8>{
    // The SCD reports a 12-bit SSN, while 22000 consumes pointers in
    // a 256-entry space. Match the queue and normalized consumer index.
    if payload.len()!=48||payload[0]!=1||u16_at(payload,36)!=q||next>=256||u32_at(payload,44)&255!=u32::from(next){return None;}
    Some(payload[40])
}
/// RX descriptor v1: never take corrupt/padded/aggregated frames or
/// ciphertext already transformed by firmware into the software cipher path.
pub fn rx(payload:&[u8],ch:u8)->Option<&[u8]>{
    if payload.len()<72||payload[34]!=ch||u32_at(payload,12)&3!=3||payload[3]&0x60!=0||u32_at(payload,12)&(1<<11)!=0{return None;}
    let len=u16_at(payload,0)as usize;
    if !(24..=MAX_FRAME).contains(&len)||len>payload.len()-48{return None;}
    Some(&payload[48..48+len])
}
pub fn data_rx(f:&[u8],mac:[u8;6],ap:[u8;6])->bool{
    if f.len()<32||f[10..16]!=ap||f[4..10]!=mac&&f[4]&1==0{return false;}
    let fc=u16_at(f,0);
    // Non-QoS data only, from DS, no fragmentation or HT control.
    if fc&0x87ff!=0x0208||f[22]&15!=0{return false;}
    fc&0x4000!=0||(f[24..30]==SNAP&&f[30..32]==[0x88,0x8e]&&f[4..10]==mac)
}
pub fn data_tx(f:&[u8],mac:[u8;6],ap:[u8;6])->bool{
    if f.len()<32||f.len()>MAX_FRAME||f[4..10]!=ap||f[10..16]!=mac||f[22]&15!=0||u16_at(f,0)&0x87ff!=0x0108{return false;}
    u16_at(f,0)&0x4000!=0||(f[24..30]==SNAP&&f[30..32]==[0x88,0x8e]&&f[16..22]==ap)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn session_protection_wire(){
        assert_eq!(session_protection(),[0,0,0,0,1,0,0,0,0,0,0,0,0x6e,3,0,0,0,0,0,0,0,0,0,0]);
        let mut n=[0u8;16];p32(&mut n,4,1);p32(&mut n,8,1);
        assert_eq!(protection_notice(&n),Some(ProtectionNotice::Started));
        p32(&mut n,8,0);assert_eq!(protection_notice(&n),Some(ProtectionNotice::Ended));
        p32(&mut n,4,0);assert_eq!(protection_notice(&n),Some(ProtectionNotice::Denied));
        p32(&mut n,0,1);assert_eq!(protection_notice(&n),None);
        assert_eq!(protection_notice(&n[..15]),None);
    }
    #[test]fn completion_matching(){
        let mut b=[0;48];b[0]=1;p16(&mut b,36,1);b[40]=1;p32(&mut b,44,0x100);
        assert_eq!(tx_result(&b,1,0),Some(1));
        assert_eq!(tx_result(&b,2,0),None);
        assert_eq!(tx_result(&b,1,1),None);
        assert_eq!(tx_result(&b[..47],1,0),None);
        b[0]=2;assert_eq!(tx_result(&b,1,0),None);
    }
    #[test]fn frames(){
        let a=[2,1,2,3,4,5];let b=[4,1,2,3,4,5];let f=auth(a,b,2);
        let mut tmp=[0;2048];let (t,bc)=tx(&f,1,31,0x4000,0x2000,&mut tmp).unwrap();
        assert_eq!(bc,8);assert_eq!(u16_at(&t,0),3);assert_eq!(tmp[0],0x1c);assert_eq!(u16_at(&tmp,2),0x11f);
        tx(&f,1,255,0x4000,0x2000,&mut tmp).unwrap();assert_eq!(u16_at(&tmp,2),0x1ff);
        assert!(rsn_psk(&RSN[2..]));let mut x=RSN;x[20]=64;assert!(!rsn_psk(&x[2..]));
    }
}
