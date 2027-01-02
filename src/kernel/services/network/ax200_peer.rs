//! Discrete 22000-family unassociated peer / TX queue provisioning.
//! Original wire encoders from Intel interface facts (Linux v6.12
//! fw/api/{phy-ctxt,binding,sta,txq,datapath}.h). No TX descriptors are
//! published, no data doorbell is written and no key is installed.
use super::{ax200_scan::Profile,ax200_hcmd::{Command,u16_at,u32_at}};
// AX200 (22000) TVQM: management rings use 16 entries; the normal data
// ring uses the transport maximum of 256. The scheduler pointer is 8-bit,
// independent of the ring's number of allocated descriptors.
pub const MANAGEMENT_ENTRIES:usize=16;
pub const DATA_ENTRIES:usize=256;
const PAGE:usize=super::ax200_context::PAGE;
const TFD_BYTES:usize=super::ax200_context::TX_DESCRIPTOR_BYTES;
const MANAGEMENT_PAGES:usize=MANAGEMENT_ENTRIES*TFD_BYTES/PAGE;
const DATA_PAGES:usize=DATA_ENTRIES*TFD_BYTES/PAGE;
pub const EXTRA_PAGES:usize=1+MANAGEMENT_PAGES+1+DATA_PAGES+1+1;
pub fn ring_entries(management:bool)->usize{if management{MANAGEMENT_ENTRIES}else{DATA_ENTRIES}}
pub fn ring_slot(pointer:u16,management:bool)->usize{usize::from(pointer)&(ring_entries(management)-1)}
/// All indexes are relative to the same owned contiguous staging span.
/// Firmware occupies [0, command); no queue may overlap the firmware map.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct DmaLayout{pub command:usize,pub management:usize,pub management_bc:usize,pub data:usize,pub data_bc:usize,pub payload:usize}
impl DmaLayout{
    pub fn from_total(total:usize)->Option<Self>{
        let command=total.checked_sub(EXTRA_PAGES)?;
        if command<super::ax200_context::FW_FIRST||total>super::ax200_context::MAX_PAGES{return None;}
        let management=command+1;
        let management_bc=management+MANAGEMENT_PAGES;
        let data=management_bc+1;
        let data_bc=data+DATA_PAGES;
        Some(Self{command,management,management_bc,data,data_bc,payload:data_bc+1})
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
// The current station path negotiates legacy, SISO, 20 MHz traffic,
// without QoS or block-ack. Both ADD and MODIFY keep all aggregation
// disabled. For discrete AX200 ADD_STA v12 the MAC/LMAC and link
// station type are zero; station ID 1 is owned by this peer session.
fn sta_base()->[u8;48]{
    let mut b=[0;48];put16(&mut b,2,0xffff);
    b[16]=1;put32(&mut b,24,(3<<26)|(3<<28)|(1<<17));
    b
}
pub fn sta(bssid:[u8;6],_p:Profile)->[u8;48]{
    let mut b=sta_base();b[8..14].copy_from_slice(&bssid);b
}
/// ADD_STA MODIFY after an infrastructure AP accepted our association.
/// Match the non-QoS iwlwifi station-update ABI: no address on MODIFY,
/// modify_mask=0, no aggregation transition, and no remote station AID.
/// The AID assigned to *our* interface belongs in MAC_CONTEXT_CMD only.
/// Enabling AMPDU here would require an allocated TID queue and a
/// negotiated block-ack session, neither of which exists yet.
pub fn sta_associated(p:Profile)->Result<[u8;48]>{
    admit(p)?;
    let mut b=sta_base();b[0]=1;
    Ok(b)
}
pub fn queue_tid(p:Profile,tfd:u64,bc:u64,tid:u8,out:&mut[u8;36])->Result<(Command,usize)>{
    let management=match tid{15=>true,0=>false,_=>return Err("peer-queue-tid-invalid")};
    let bytes=(ring_entries(management)*TFD_BYTES)as u64;
    if tfd==0||bc==0||tfd%PAGE as u64!=0||bc%PAGE as u64!=0||tfd.checked_add(bytes)!=Some(bc)||bc.checked_add(PAGE as u64).is_none_or(|end|end>1u64<<39){return Err("peer-queue-address-invalid");}
    let size_code=ring_entries(management).trailing_zeros()-3;
    out.fill(0);
    if p.queue_version==3{
        // operation ADD=0, station mask, TID and log2(entries)-3
        put32(out,4,1<<1);out[8]=tid;put32(out,16,size_code);put64(out,20,bc);put64(out,28,tfd);
        Ok((Command::QueueV3,36))
    }else if matches!(p.queue_version,0|UNKNOWN){
        out[0]=1;out[1]=tid;put16(out,2,1);put32(out,4,size_code);put64(out,8,bc);put64(out,16,tfd);
        Ok((Command::QueueLegacy,24))
    }else{Err("peer-queue-api-unsupported")}
}
pub fn queue(p:Profile,tfd:u64,bc:u64,out:&mut[u8;36])->Result<(Command,usize)>{queue_tid(p,tfd,bc,15,out)}
/// Preserve the actual firmware reply, including ambiguous legacy flags.
/// The AX200 API-72 host path is gated at firmware startup. Linux v6.1's
/// iwl_txq_alloc_response uses response shape and unique queue ownership,
/// not the flags field, to admit a TX queue. Our observed legacy reply has
/// flag bit 0 set and a valid queue ID. Admit only that exact flag pattern
/// provisionally; it is not proof that the firmware can transmit.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct QueueResponse{pub len:usize,pub id:u16,pub flags:u16,pub pointer:u16,pub reserved:u16,pub tid:u8,pub api:u8}
impl QueueResponse{
    pub fn capture(b:&[u8],tid:u8,api:u8)->Self{
        let word=|at:usize|b.get(at..at+2).map_or(0,|v|u16_at(v,0));
        Self{len:b.len(),id:word(0),flags:word(2),pointer:word(4),reserved:word(6),tid,api}
    }
    pub fn legacy_flag_one(self)->bool{
        self.api==0&&matches!(self.tid,0|15)&&self.flags==1&&self.reserved==0
    }
    pub fn decode(self)->Result<(u16,u16)>{
        if self.len!=8{return Err("peer-queue-response-size");}
        if !matches!(self.api,0|3)||!matches!(self.tid,0|15){return Err("peer-queue-response-api");}
        // Queue zero belongs to the host command transport. AX200 has
        // 512 scheduler queues and a 256-entry hardware pointer space.
        if self.id==0||self.id>=512{return Err("peer-queue-id-invalid");}
        if self.flags!=0&&!self.legacy_flag_one(){return Err("peer-queue-firmware-flags");}
        Ok((self.id,self.pointer&255))
    }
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
        assert_eq!(l.management_bc,l.management+1);
        assert_eq!(l.data,l.management_bc+1);
        assert_eq!(l.data_bc,l.data+16);
        assert_eq!(l.payload,l.data_bc+1);
        assert_eq!(EXTRA_PAGES,21);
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
        let mut q=[0;36];assert_eq!(queue(p(),0x10000,0x11000,&mut q).unwrap(),(Command::QueueV3,36));
        assert_eq!(u32_at(&q,4),2);assert_eq!(q[8],15);assert_eq!(u32_at(&q,16),1);
        let legacy=Profile{queue_version:UNKNOWN,..p()};
        assert_eq!(queue(legacy,0x10000,0x11000,&mut q).unwrap(),(Command::QueueLegacy,24));
        assert_eq!(&q[..8],&[1,15,1,0,1,0,0,0]);
        assert_eq!(queue_tid(p(),0x10000,0x20000,0,&mut q).unwrap(),(Command::QueueV3,36));
        assert_eq!(u32_at(&q,16),5);
        assert_eq!(queue_tid(legacy,0x10000,0x20000,0,&mut q).unwrap(),(Command::QueueLegacy,24));
        assert_eq!(u32_at(&q,4),5);
        assert!(queue_tid(p(),0x10000,0x12000,15,&mut q).is_err());
        assert!(queue_tid(p(),0x10000,0x12000,0,&mut q).is_err());
        assert_eq!(ring_slot(255,true),15);assert_eq!(ring_slot(255,false),255);
    }
    #[test]fn infrastructure_station_update_v12(){
        let ap=[0x02,0x11,0x22,0x33,0x44,0x55];
        let add=sta(ap,p());
        let update=sta_associated(p()).unwrap();
        assert_eq!(&add[8..14],&ap);
        assert_eq!(add[0],0);
        // Exact 48-byte ABI fixture. No BSSID, no AID, no TID state
        // change, no keys, no aggregation or firmware queue masks.
        let mut expected=[0u8;48];
        expected[0]=1;expected[2]=0xff;expected[3]=0xff;
        expected[16]=1;expected[26]=0x02;expected[27]=0x3c;
        assert_eq!(update,expected);
        assert_eq!(u16_at(&update,2),0xffff);
        assert_eq!(update[17],0);
        assert_eq!(u16_at(&update,36),0);
        assert_eq!(u32_at(&update,24),0x3c020000);
        assert!(sta_associated(Profile{sta_version:11,..p()}).is_err());
        assert!(sta_associated(Profile{mld:true,..p()}).is_err());
    }
    #[test]fn queue_response(){
        let parse=|b:&[u8]|QueueResponse::capture(b,15,3);
        assert_eq!(parse(&[4,0,0,0,7,1,9,0]).decode(),Ok((4,7)));
        assert_eq!(parse(&[4,0,1,0,0,0,0,0]).decode(),Err("peer-queue-firmware-flags"));
        assert_eq!(parse(&[4,0,0,0]).decode(),Err("peer-queue-response-size"));
        assert_eq!(parse(&[0;8]).decode(),Err("peer-queue-id-invalid"));
        assert_eq!(parse(&[0,2,0,0,0,0,0,0]).decode(),Err("peer-queue-id-invalid"));
        // Exact response observed on AX200 API 72, legacy TID 15.
        let observed=[1,0,1,0,0,0,0,0];
        let q=QueueResponse::capture(&observed,15,0);
        assert!(q.legacy_flag_one());
        assert_eq!(q.decode(),Ok((1,0)));
        // Same compatibility policy for the data queue, not a hard-coded ID.
        assert_eq!(QueueResponse::capture(&[2,0,1,0,255,0,0,0],0,0).decode(),Ok((2,255)));
        assert_eq!(QueueResponse::capture(&observed,15,3).decode(),Err("peer-queue-firmware-flags"));
        assert_eq!(QueueResponse::capture(&[1,0,3,0,0,0,0,0],15,0).decode(),Err("peer-queue-firmware-flags"));
        assert_eq!(QueueResponse::capture(&[1,0,1,0,0,0,1,0],15,0).decode(),Err("peer-queue-firmware-flags"));
        assert_eq!(QueueResponse::capture(&[0,0,1,0,0,0,0,0],15,0).decode(),Err("peer-queue-id-invalid"));
        assert_eq!(QueueResponse::capture(&[0,2,1,0,0,0,0,0],15,0).decode(),Err("peer-queue-id-invalid"));
        assert_eq!(QueueResponse::capture(&observed,1,0).decode(),Err("peer-queue-response-api"));
    }
}
