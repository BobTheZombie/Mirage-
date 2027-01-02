//! Original byte encoders for AX200 API 72 unified initialization.
//! Small fixed allow-list: no arbitrary commands or firmware key installation.
use super::ax200_context::{RX_ENTRIES,RX_POSTED,TX_ENTRIES};
#[cfg(test)]
use super::ax200_context::PAGE;

pub const TX_SLOT_BYTES:usize=64;
pub const MAX_REPLY:usize=512;
pub const CSR_TX_DOORBELL:u64=0x460;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Command{InitConfig,NvmComplete,NvmInfo,TxAnt,Mcc,AuxSta,ScanConfig,MacContext,ScanRequest,Phy,Binding,PeerSta,QueueLegacy,QueueV3,Rlc,TimeEvent,SessionProtection}
impl Command{
    pub fn id(self)->(u8,u8){match self{Self::InitConfig=>(2,3),Self::NvmComplete=>(12,0),Self::NvmInfo=>(12,2),Self::TxAnt=>(1,0x98),Self::Mcc=>(1,0xc8),Self::AuxSta=>(1,0x18),Self::ScanConfig=>(1,0x0c),Self::MacContext=>(1,0x28),Self::ScanRequest=>(1,0x0d),Self::Phy=>(1,8),Self::Binding=>(1,0x2b),Self::PeerSta=>(1,0x18),Self::QueueLegacy=>(1,0x1d),Self::QueueV3=>(5,0x17),Self::Rlc=>(5,8),Self::TimeEvent=>(1,0x29),Self::SessionProtection=>(3,5)}}
    pub fn encode(self,index:usize)->Option<[u8;12]>{
        if index>=TX_ENTRIES||!matches!(self,Self::InitConfig|Self::NvmComplete|Self::NvmInfo){return None;}
        let (group,opcode)=self.id();
        let mut b=[0;12];
        b[0]=opcode;b[1]=group;b[2..4].copy_from_slice(&(index as u16).to_le_bytes());
        b[4..6].copy_from_slice(&4u16.to_le_bytes()); // reserved and version are zero
        if self==Self::InitConfig{b[8..12].copy_from_slice(&2u32.to_le_bytes());} // IWL_INIT_NVM
        Some(b)
    }
}
/// Long commands use a 20-byte first transfer buffer, followed by one
/// separately described remainder in the same owned, aligned DMA page.
pub fn long_command(cmd:Command,index:usize,body:&[u8],out:&mut [u8])->Option<usize>{
    if index>=TX_ENTRIES||matches!(cmd,Command::InitConfig|Command::NvmComplete|Command::NvmInfo)||body.is_empty()||body.len()>2048||out.len()<8+body.len(){return None;}
    let (group,opcode)=cmd.id();out[..8].fill(0);
    out[0]=opcode;out[1]=group;out[2..4].copy_from_slice(&(index as u16).to_le_bytes());
    out[4..6].copy_from_slice(&(body.len()as u16).to_le_bytes());
    if cmd==Command::Rlc{out[7]=2;}
    out[8..8+body.len()].copy_from_slice(body);Some(8+body.len())
}
pub fn long_descriptor(base:u64,len:usize)->Option<[u8;super::ax200_context::TX_DESCRIPTOR_BYTES]>{
    if base%4096!=0||len==0||len>2056||(base.checked_add(len as u64-1)?>>32)!=(base>>32){return None;}
    let first=len.min(20);
    let mut b=super::ax200_context::command_descriptor(base,first as u16).ok()?;
    if len>first{
        super::ax200_context::command_descriptor(base+first as u64,(len-first)as u16).ok()?;
        b[..2].copy_from_slice(&2u16.to_le_bytes());
        b[12..14].copy_from_slice(&((len-first)as u16).to_le_bytes());
        b[14..22].copy_from_slice(&(base+first as u64).to_le_bytes());
    }
    Some(b)
}
pub fn u16_at(b:&[u8],at:usize)->u16{u16::from_le_bytes([b[at],b[at+1]])}
pub fn u32_at(b:&[u8],at:usize)->u32{u32::from_le_bytes([b[at],b[at+1],b[at+2],b[at+3]])}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Packet{pub group:u8,pub opcode:u8,pub sequence:u16,pub payload:usize,pub padded:usize}
impl Packet{
    /// Common four-byte RX length + short command header. A zero or firmware
    /// invalid-frame sentinel ends a packed receive page.
    pub fn parse(head:&[u8],remaining:usize)->Result<Option<Self>,&'static str>{
        if head.len()<8||remaining<8{return Err("rx-header-short");}
        let raw=u32_at(head,0);
        if raw==0||raw==0x5555_0000{return Ok(None);}
        let size=(raw&0x3fff)as usize;
        if size<4||size>remaining-4{return Err("rx-packet-length-invalid");}
        let padded=(size+4).div_ceil(64)*64;
        if padded>remaining{return Err("rx-packet-alignment-invalid");}
        Ok(Some(Self{group:head[5],opcode:head[4],sequence:u16_at(head,6),payload:size-4,padded}))
    }
    pub fn completes(self,cmd:Command,index:usize)->bool{
        let (group,opcode)=cmd.id();
        self.opcode==opcode&&(self.group==group||(group==1&&self.group==0))&&self.sequence==index as u16
    }
}

/// Track ownership independently of buffer IDs and hardware ring indexes.
/// A completed buffer is republished only after its entire page is read/
/// cleared and its free descriptor is written. Doorbells publish groups of 8.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct RxCursor{pub read:usize,pub write:usize,visible:u64,pending:u64}
impl RxCursor{
    pub fn new()->Self{Self{read:0,write:RX_POSTED,visible:((1u64<<RX_POSTED)-1)<<1,pending:0}}
    pub fn count(self,closed:usize)->Result<usize,&'static str>{
        if closed>=RX_ENTRIES{return Err("rx-closed-index-invalid");}
        let n=(closed+RX_ENTRIES-self.read)%RX_ENTRIES;
        if n>self.visible.count_ones()as usize{return Err("rx-completion-overrun");}
        Ok(n)
    }
    pub fn consume(&mut self,id:usize)->Result<(),&'static str>{
        if id==0||id>RX_POSTED||self.visible&(1u64<<id)==0{return Err("rx-buffer-ownership-invalid");}
        self.visible&=!(1u64<<id);self.read=(self.read+1)%RX_ENTRIES;Ok(())
    }
    /// Call only for a CPU-owned, scrubbed buffer after writing its RBD to
    /// the current free write slot. Return the newly publishable doorbell.
    pub fn repost(&mut self,id:usize)->Result<Option<usize>,&'static str>{
        if id==0||id>RX_POSTED||(self.visible|self.pending)&(1u64<<id)!=0{return Err("rx-buffer-repost-invalid");}
        self.pending|=1u64<<id;self.write=(self.write+1)%RX_ENTRIES;
        if self.write%8==0{
            self.visible|=self.pending;self.pending=0;Ok(Some(self.write))
        }else{Ok(None)}
    }
}
// Firmware channel flags: valid, active-scan, radar, indoor, uniform,
/// and supported 20 MHz bandwidth. Ad-hoc/IBSS permission is independent.
pub fn station_20mhz(flags:u32)->bool{flags&0x1b1==0x101}
pub fn active_20mhz(flags:u32)->bool{station_20mhz(flags)&&flags&8!=0}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct NvmInfo{pub version:u16,pub board:u8,pub addresses:u8,pub sku:u32,pub tx:u32,pub rx:u32,
    pub lar:bool,pub channels:u16,pub valid:u16,pub passive_2g:u16,pub active_2g:u16,pub station_2g:u16}
impl NvmInfo{
    pub fn parse(b:&[u8])->Result<Self,&'static str>{
        // API v3: 51 16-bit channel profiles. v4: 110 32-bit profiles.
        let (count,offset,width)=match b.len(){
            128=>(51,24,2),468=>{let n=u32_at(b,24)as usize;if n>110{return Err("nvm-channel-count-invalid");}(n,28,4)},
            _=>return Err("nvm-response-length-invalid"),
        };
        let mut valid=0;let mut passive_2g=0;let mut active_2g=0;let mut station_2g=0;
        for i in 0..count{
            let at=offset+i*width;
            let flags=if width==2{u32::from(u16_at(b,at))}else{u32_at(b,at)};
            if flags&1!=0{valid+=1;if i<11{passive_2g|=1<<i;}}
            if i<11{if station_20mhz(flags){station_2g|=1<<i;}if active_20mhz(flags){active_2g|=1<<i;}}
        }
        let out=Self{version:u16_at(b,4),board:b[6],addresses:b[7],sku:u32_at(b,8),tx:u32_at(b,12),rx:u32_at(b,16),
            lar:u32_at(b,20)!=0,channels:count as u16,valid,passive_2g,active_2g,station_2g};
        if u32_at(b,0)&1!=0||out.version==0||out.addresses==0||out.sku&3==0||out.tx==0||out.rx==0||out.valid==0{
            return Err("nvm-capabilities-incomplete");
        }
        Ok(out)
    }
}
pub fn mac_from_csr(first:u32,second:u32)->Option<[u8;6]>{
    if first==u32::MAX||second==u32::MAX{return None;}
    let a=first.to_be_bytes();let b=second.to_be_bytes();
    let m=[a[0],a[1],a[2],a[3],b[2],b[3]];
    (m[0]&1==0&&m!=[0;6]&&m!=[255;6]).then_some(m)
}
pub fn pnvm_required(payload:&[u8])->Result<bool,&'static str>{
    // v3/v4 have no SKU ID; v5/v6 have 12 SKU bytes after the v4 body.
    match payload.len(){68|116=>Ok(false),128|144=>Ok(payload[116..128].iter().any(|&x|x!=0)),_=>Err("alive-api-shape-unknown")}
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn command_and_matching(){
        let b=Command::InitConfig.encode(5).unwrap();assert_eq!(b,[3,2,5,0,4,0,0,0,2,0,0,0]);
        let h=[4,0,0,0,3,2,5,0];let p=Packet::parse(&h,PAGE).unwrap().unwrap();
        assert!(p.completes(Command::InitConfig,5));assert!(!p.completes(Command::InitConfig,4));
        let mut h=h;h[7]=128;assert!(!Packet::parse(&h,PAGE).unwrap().unwrap().completes(Command::InitConfig,5));
        assert!(Packet::parse(&[255;8],PAGE).is_err());assert!(Command::NvmInfo.encode(32).is_none());
    }
    #[test]fn extended_command(){
        let mut b=[0;128];let n=long_command(Command::ScanRequest,7,&[1;32],&mut b).unwrap();
        assert_eq!(n,40);assert_eq!(&b[..8],&[0x0d,1,7,0,32,0,0,0]);
        let d=long_descriptor(0x2000,n).unwrap();
        assert_eq!(u16_at(&d,0),2);assert_eq!(u16_at(&d,2),20);assert_eq!(u16_at(&d,12),20);
        assert_eq!(u32_at(&d,14),0x2014);assert!(long_descriptor(0x2001,n).is_none());
        let n=long_command(Command::SessionProtection,21,&[0;24],&mut b).unwrap();
        assert_eq!(n,32);assert_eq!(&b[..8],&[5,3,21,0,24,0,0,0]);
        let p=Packet::parse(&[4,0,0,0,5,3,21,0],PAGE).unwrap().unwrap();
        assert!(p.completes(Command::SessionProtection,21));
        assert!(!p.completes(Command::TimeEvent,21));
    }
    #[test]fn owned_rx_repost_and_wrap(){
        let mut r=RxCursor::new();assert_eq!(r.count(8),Ok(8));
        for i in 1..=8{
            r.consume(i).unwrap();assert!(r.consume(i).is_err());
            assert_eq!(r.repost(i).unwrap(),if i==8{Some(40)}else{None});
        }
        assert_eq!(r.count(8),Ok(0));assert!(r.count(41).is_err());
        let mut r=RxCursor{read:2040,write:2040,visible:((1u64<<8)-1)<<1,pending:0};
        assert_eq!(r.count(0),Ok(8));
        for i in 1..=8{r.consume(i).unwrap();assert_eq!(r.repost(i).unwrap(),if i==8{Some(0)}else{None});}
        assert_eq!(r.read,0);
    }
    #[test]fn station_channel_permissions(){
        assert!(station_20mhz(0x101));assert!(active_20mhz(0x109));
        assert!(!active_20mhz(0x101));assert!(!station_20mhz(0x1));
        assert!(!station_20mhz(0x111));assert!(!station_20mhz(0x121));
        assert!(!station_20mhz(0x181));assert!(!station_20mhz(0x100));
    }
    #[test]fn validate_nvm_and_mac(){
        let mut p=[0;468];p[4]=1;p[7]=1;p[8]=3;p[12]=3;p[16]=3;p[24]=1;p[28]=1;
        let n=NvmInfo::parse(&p).unwrap();assert_eq!(n.valid,1);assert_eq!(n.channels,1);
        p[24]=111;assert!(NvmInfo::parse(&p).is_err());assert!(NvmInfo::parse(&p[..300]).is_err());
        assert_eq!(mac_from_csr(0x0011_2233,0x4455),Some([0,0x11,0x22,0x33,0x44,0x55]));
        assert!(mac_from_csr(0xffff_ffff,0xffff_ffff).is_none());
        assert_eq!(pnvm_required(&[0;68]),Ok(false));assert!(pnvm_required(&[0;70]).is_err());
    }
}
