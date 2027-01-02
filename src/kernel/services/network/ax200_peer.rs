//! Discrete 22000-family unassociated peer / TX queue provisioning.
//! Original wire encoders from Intel interface facts (Linux v6.12
//! fw/api/{phy-ctxt,binding,sta,txq,datapath}.h). No TX descriptors are
//! published, no data doorbell is written and no key is installed.
use super::{ax200_scan::Profile,ax200_hcmd::{Command,u16_at,u32_at}};
pub const EXTRA_PAGES:usize=8; // command scratch, management/data TFD and BC, TX payload page
/// All indexes are relative to the same owned contiguous staging span.
/// Firmware occupies [0, command); no queue may overlap the firmware map.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct DmaLayout{pub command:usize,pub management:usize,pub data:usize,pub payload:usize}
impl DmaLayout{
    pub fn from_total(total:usize)->Option<Self>{
        let command=total.checked_sub(EXTRA_PAGES)?;
        if command<super::ax200_context::FW_FIRST||total>super::ax200_context::MAX_PAGES{return None;}
        Some(Self{command,management:command+1,data:command+4,payload:command+7})
    }
    pub fn for_firmware(total:usize,firmware_end:usize)->Option<Self>{
        let layout=Self::from_total(total)?;
        (layout.command==firmware_end).then_some(layout)
    }
}
const UNKNOWN:u8=255;
type Result<T>=core::result::Result<T,&'static str>;
fn put16(b:&mut[u8],at:usize,n:u16){b[at..at+2].copy_from_slice(&n.to_le_bytes());}
fn put32(b:&mut[u8],at:usize,n:u32){b[at..at+4].copy_from_slice(&n.to_le_bytes());}
fn put64(b:&mut[u8],at:usize,n:u64){b[at..at+8].copy_from_slice(&n.to_le_bytes());}
pub fn admit(p:Profile)->Result<()>{
    p.admit()?;
    if p.mld||p.sta_version!=12||p.mac_version!=5||p.config_version!=5{return Err("peer-station-api-unsupported");}
    if !matches!(p.phy_version,1..=6|UNKNOWN){return Err("peer-phy-api-unsupported");}
    if matches!(p.phy_version,3..=6)&&!p.ultra{return Err("peer-phy-channel-layout-unsupported");}
    if !matches!(p.binding_version,1|2|UNKNOWN){return Err("peer-binding-api-unsupported");}
    if !matches!(p.rlc_version,0|1|2|3|UNKNOWN){return Err("peer-rlc-api-unsupported");}
    if !matches!(p.queue_version,0|3|UNKNOWN){return Err("peer-queue-api-unsupported");}
    Ok(())
}
fn chain(rx:u32)->Result<u32>{
    if rx==0||rx&!7!=0{return Err("peer-rx-chain-invalid");}
    let count=rx.count_ones().min(2);
    Ok((rx<<1)|(count<<10)|(count<<12))
}
/// Single 20 MHz 2.4 GHz PHY, context/color 0. Old API uses 4- or 8-byte
/// channel info based on ULTRA_HB; v3+ uses fixed 32-byte payload.
pub fn phy(p:Profile,ch:u8,tx:u32,rx:u32,out:&mut[u8;40])->Result<usize>{
    admit(p)?;if !(1..=11).contains(&ch)||tx==0||tx&!7!=0{return Err("peer-phy-channel-invalid");}
    out.fill(0);put32(out,4,1);let rxchain=chain(rx)?;
    if matches!(p.phy_version,3..=6){
        put32(out,8,ch as u32);out[12]=1;
        if p.rlc_version<2||p.rlc_version==UNKNOWN{put32(out,20,rxchain);}
        Ok(32)
    }else{
        let tail=if p.ultra{put32(out,16,ch as u32);out[20]=1;24}else{out[16]=1;out[17]=ch;20};
        put32(out,tail,tx);put32(out,tail+4,rxchain);Ok(tail+16)
    }
}
pub fn rlc(rx:u32)->Result<[u8;32]>{let mut b=[0;32];put32(&mut b,4,chain(rx)?);Ok(b)}
pub fn binding(p:Profile,out:&mut[u8;28])->usize{
    out.fill(0);put32(out,4,1);put32(out,12,u32::MAX);put32(out,16,u32::MAX);
    if p.binding_cdb{28}else{24}
}
pub fn sta(bssid:[u8;6],p:Profile)->[u8;48]{
    let mut b=[0;48];put16(&mut b,2,0xffff);b[8..14].copy_from_slice(&bssid);
    b[16]=1;put32(&mut b,24,(3<<26)|(3<<28)|(1<<17));
    if p.sta_type{b[35]=0;} // link station; no association ID or key
    b
}
pub fn queue_tid(p:Profile,tfd:u64,bc:u64,tid:u8,out:&mut[u8;36])->Result<(Command,usize)>{
    if tfd==0||bc==0||tfd%4096!=0||bc%4096!=0||tfd.checked_add(8192)!=Some(bc)||bc.checked_add(4096).is_none_or(|end|end>1u64<<39){return Err("peer-queue-address-invalid");}
    out.fill(0);
    if p.queue_version==3{
        // operation ADD=0, station mask, management TID 15, exponent 2
        put32(out,4,1<<1);out[8]=tid;put32(out,16,2);put64(out,20,bc);put64(out,28,tfd);
        Ok((Command::QueueV3,36))
    }else if matches!(p.queue_version,0|UNKNOWN){
        out[0]=1;out[1]=tid;put16(out,2,1);put32(out,4,2);put64(out,8,bc);put64(out,16,tfd);
        Ok((Command::QueueLegacy,24))
    }else{Err("peer-queue-api-unsupported")}
}
pub fn queue(p:Profile,tfd:u64,bc:u64,out:&mut[u8;36])->Result<(Command,usize)>{queue_tid(p,tfd,bc,15,out)}
pub fn queue_reply(b:&[u8])->Result<(u16,u16)>{
    if b.len()!=8||u16_at(b,2)!=0{return Err("peer-queue-response-rejected");}
    let id=u16_at(b,0);let wr=u16_at(b,4);
    if id==0||id>=512||wr>=256||u16_at(b,6)!=0{return Err("peer-queue-response-invalid");}
    Ok((id,wr))
}
pub fn binding_ok(b:&[u8])->bool{b.len()==4&&u32_at(b,0)==0}
pub fn station_ok(b:&[u8])->bool{b.len()==4&&u32_at(b,0)&255==1}
#[cfg(test)]
mod tests{
    use super::*;
    fn p()->Profile{Profile{scan_version:15,config_version:5,sta_version:12,mac_version:5,phy_version:3,rlc_version:2,
        queue_version:3,binding_version:2,umac:true,lar:true,reduced:true,ultra:true,binding_cdb:true,n_channels:67,..Profile::empty()}}
    #[test]fn dma_layout_boot_and_queue_agreement(){
        let firmware_end=369;
        let total=firmware_end+EXTRA_PAGES;
        let l=DmaLayout::for_firmware(total,firmware_end).unwrap();
        assert_eq!(l.command,firmware_end);
        assert_eq!(l.management,l.command+1);
        assert_eq!(l.data,l.management+3);
        assert_eq!(l.payload,l.data+3);
        assert_eq!(l.payload,total-1);
        assert_eq!(DmaLayout::from_total(total),Some(l));
        // The former last-page check mistakes payload for command scratch.
        assert!(DmaLayout::for_firmware(total,total-1).is_none());
        assert!(DmaLayout::for_firmware(total-1,firmware_end).is_none());
        assert!(DmaLayout::from_total(EXTRA_PAGES-1).is_none());
        assert!(DmaLayout::from_total(super::super::ax200_context::MAX_PAGES+1).is_none());
    }
    #[test]fn peer_layout(){
        let mut b=[0;40];assert_eq!(phy(p(),11,3,3,&mut b).unwrap(),32);
        assert_eq!(u32_at(&b,8),11);assert_eq!(b[12],1);assert_eq!(u32_at(&b,20),0);
        assert_eq!(u32_at(&rlc(3).unwrap(),4),0x2806);
        let mut q=[0;36];assert_eq!(queue(p(),0x10000,0x12000,&mut q).unwrap(),(Command::QueueV3,36));
        assert_eq!(u32_at(&q,4),2);assert_eq!(q[8],15);assert_eq!(u32_at(&q,16),2);
        assert_eq!(queue_reply(&[4,0,0,0,7,0,0,0]).unwrap(),(4,7));assert!(queue_reply(&[0;8]).is_err());
    }
}
