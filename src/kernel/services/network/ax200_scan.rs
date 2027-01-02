//! Receive-only AX200 UMAC discovery. Original Mirage wire codecs, based on
//! the Intel interface definitions in Linux v6.12 (fw/api/scan.h, rx.h,
//! nvm-reg.h, mac.h and fw/file.h). No TX frame, key, or raw command ABI.
use super::{ax200_hcmd::{u16_at,u32_at,station_20mhz,active_20mhz},intel_wifi::Firmware};
pub const MAX_SCAN_BODY:usize=2048;
pub const MAX_BSS:usize=16;
const UNKNOWN:u8=255;
type Result<T>=core::result::Result<T,&'static str>;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ProtectionApi{SessionV1,LegacyTimeEvent}
#[derive(Clone,Copy)]
pub struct Profile{
    pub scan_version:u8,pub config_version:u8,pub sta_version:u8,
    pub mcc_version:u8,pub mac_version:u8,pub n_channels:u8,
    pub ext_channels:bool,pub adaptive:bool,pub adaptive2:bool,
    pub sta_type:bool,pub lar:bool,pub umac:bool,pub wifi_mcc:bool,
    pub mcc_ax:bool,pub reduced:bool,
    pub phy_version:u8,pub binding_version:u8,pub rlc_version:u8,pub queue_version:u8,
    pub ultra:bool,pub binding_cdb:bool,pub mld:bool,pub tx_version:u8,pub tx_response:u8,
    pub session_prot:bool,pub session_prot_cmd:u8,pub session_prot_notif:u8,
    pub time_event_cmd:u8,pub time_event_notif:u8,
}
impl Profile{
    pub const fn empty()->Self{Self{scan_version:UNKNOWN,config_version:UNKNOWN,sta_version:UNKNOWN,mcc_version:UNKNOWN,mac_version:UNKNOWN,
        n_channels:0,ext_channels:false,adaptive:false,adaptive2:false,sta_type:false,lar:false,umac:false,wifi_mcc:false,mcc_ax:false,reduced:false,phy_version:UNKNOWN,binding_version:UNKNOWN,rlc_version:UNKNOWN,queue_version:UNKNOWN,ultra:false,binding_cdb:false,mld:false,tx_version:UNKNOWN,tx_response:UNKNOWN,
        session_prot:false,session_prot_cmd:UNKNOWN,session_prot_notif:UNKNOWN,time_event_cmd:UNKNOWN,time_event_notif:UNKNOWN}}
    pub fn parse(blob:&[u8])->Result<Self>{
        let fw=Firmware::parse(blob).map_err(|_|"scan-firmware-invalid")?;
        let mut p=Self::empty();let mut versions=false;let mut wide=[false;9];
        for rec in fw.records(){
            let r=rec.map_err(|_|"scan-firmware-tlv-invalid")?;
            match r.kind{
                29|30=>{
                    if r.bytes.len()!=8{return Err("scan-capability-tlv-shape");}
                    let index=u32_at(r.bytes,0);let bits=u32_at(r.bytes,4);
                    if r.kind==29{
                        if index==0{p.sta_type|=bits&(1<<30)!=0;p.wifi_mcc|=bits&(1<<9)!=0;}
                        if index==1{p.adaptive|=bits&1!=0;p.adaptive2|=bits&(1<<10)!=0;p.reduced|=bits&(1<<24)!=0;p.ext_channels|=bits&(1<<26)!=0;}
                    }else{
                        if index==0{p.lar|=bits&(1<<1)!=0;p.umac|=bits&(1<<2)!=0;p.wifi_mcc|=bits&(1<<29)!=0;}
                        if index==1{p.binding_cdb|=bits&(1<<7)!=0;p.ultra|=bits&(1<<16)!=0;p.session_prot|=bits&(1<<22)!=0;}
                        if index==2{p.mcc_ax|=bits&(1<<25)!=0;}
                        if index==3{p.mld|=bits&(1<<14)!=0;}
                    }
                }
                31=>{if r.bytes.len()!=4{return Err("scan-channel-tlv-shape");}let n=u32_at(r.bytes,0);if n>67||n==0{return Err("scan-channel-capacity");}p.n_channels=n as u8;}
                48=>{
                    if versions||r.bytes.len()%4!=0{return Err("scan-command-version-tlv-shape");}
                    versions=true;
                    for v in r.bytes.chunks_exact(4){
                        if v[1]==3{
                            match v[0]{5=>p.session_prot_cmd=v[2],0xfb=>p.session_prot_notif=v[3],_=>{}}
                            continue;
                        }
                        if v[1]==5{
                            match v[0]{8=>p.rlc_version=v[2],0x17=>p.queue_version=v[2],_=>{}}
                            continue;
                        }
                        if v[1]!=0&&v[1]!=1{continue;}
                        if v[0]==0x29{p.time_event_cmd=v[2];continue;}
                        if v[0]==0x2a{p.time_event_notif=v[3];continue;}
                        if v[0]==0x1c{if v[1]==1||p.tx_version==UNKNOWN{p.tx_version=v[2];p.tx_response=v[3];}continue;}
                        let (i,slot)=match v[0]{0x0c=>(0,&mut p.config_version),0x0d=>(1,&mut p.scan_version),0x18=>(2,&mut p.sta_version),
                            0xc8=>(3,&mut p.mcc_version),0x28=>(4,&mut p.mac_version),8=>(5,&mut p.phy_version),0x2b=>(6,&mut p.binding_version),_=>continue};
                        let ver=if v[0]==0xc8{v[3]}else{v[2]};
                        if ver==UNKNOWN||wide[i]&&v[1]==0{continue;}
                        if *slot!=UNKNOWN&&wide[i]==(v[1]==1)&&*slot!=ver{return Err("scan-command-version-conflict");}
                        *slot=ver;wide[i]=v[1]==1;
                    }
                }
                _=>{}
            }
        }
        Ok(p)
    }
    /// Refuse firmware where the reduced scan configuration or unassociated
    /// station context is not defined by this implementation.
    pub fn admit(self)->Result<()>{
        if !self.umac||!self.lar||!self.reduced{return Err("scan-reduced-umac-lar-required");}
        if !matches!(self.config_version,3..=5|UNKNOWN){return Err("scan-config-version-unsupported");}
        // The discrete 22000-family uses MAC_CONTEXT_CMD (0x28) and the
        // same 148-byte legacy station payload for its advertised v5.
        // Linux v6.12 mvm/mac-ctxt.c always sends this fixed wire size.
        if !matches!(self.mac_version,0|1|5|UNKNOWN){return Err("scan-mac-version-unsupported");}
        if !matches!(self.sta_version,8..=12|UNKNOWN){return Err("scan-station-version-unsupported");}
        if !matches!(self.scan_version,8|9|12|14|15|UNKNOWN){return Err("scan-request-version-unsupported");}
        if matches!(self.scan_version,8|9|UNKNOWN)&&(!self.adaptive2||self.n_channels<11){return Err("scan-legacy-layout-unverified");}
        Ok(())
    }
    /// Firmware advertises capability 54 for the new MAC_CONF session
    /// command. Never fall back to the obsolete command when that bit is
    /// set or the old API is absent; fail before programming a peer.
    pub fn protection_api(self)->Result<ProtectionApi>{
        if self.session_prot{
            if self.session_prot_cmd==1&&self.session_prot_notif==2{Ok(ProtectionApi::SessionV1)}
            else{Err("association-session-protection-api-unsupported")}
        }else if self.time_event_cmd==2&&matches!(self.time_event_notif,1|2){
            Ok(ProtectionApi::LegacyTimeEvent)
        }else{Err("association-time-event-api-unsupported")}
    }
    pub fn aux_needed(self)->bool{self.sta_version<12||self.sta_version==UNKNOWN}
}
fn put16(b:&mut[u8],at:usize,n:u16){b[at..at+2].copy_from_slice(&n.to_le_bytes())}
fn put32(b:&mut[u8],at:usize,n:u32){b[at..at+4].copy_from_slice(&n.to_le_bytes())}

// Query the device's existing/default profile. A location update may only
// come from a firmware CHUB notification, never a user-selected country.
pub fn mcc_query(p:Profile)->[u8;28]{let mut b=[0;28];b[..2].copy_from_slice(&0x5a5au16.to_le_bytes());b[2]=if p.wifi_mcc{0x10}else{0};b}
fn country_valid(c:u16)->bool{c==0x3030||(c!=0x5a5a&&c.to_be_bytes().iter().all(|x|x.is_ascii_uppercase()))}
pub fn mcc_notification(bytes:&[u8])->Option<(u16,u8)>{
    if bytes.len()!=4{return None;}
    let country=u16_at(bytes,0);let source=bytes[2];
    // Firmware-owned location sources only. No host override or test mode.
    (country_valid(country)&&matches!(source,1|2|4|5|7)).then_some((country,source))
}
pub fn mcc_location(hint:(u16,u8))->[u8;28]{
    let mut b=[0;28];put16(&mut b,0,hint.0);b[2]=hint.1;b
}
#[derive(Clone,Copy)]
pub struct Regulatory{pub country:u16,pub channels:u16,pub active:u16,pub station:u16}
pub fn regulatory(p:Profile,b:&[u8])->Result<Regulatory>{
    let header=if p.mcc_version>=8&&p.mcc_version!=UNKNOWN{24}else if p.mcc_ax{20}else{16};
    if b.len()<header||u32_at(b,0)>1{return Err("scan-regulatory-response-rejected");}
    let count=u32_at(b,header-4)as usize;
    if count<11||count>110||b.len()!=header+count*4{return Err("scan-regulatory-profile-shape");}
    let country=u16_at(b,4);
    let c=if country==0{0x3030}else{country};
    if !country_valid(c){return Err("scan-regulatory-country-invalid");}
    let mut channels=0;let mut active=0;let mut station=0;
    for i in 0..11{let f=u32_at(b,header+i*4);if f&1!=0{channels|=1<<i;}if station_20mhz(f){station|=1<<i;}if active_20mhz(f){active|=1<<i;}}
    if channels==0{return Err("scan-regulatory-no-channels");}
    Ok(Regulatory{country:c,channels,active,station})
}
/// No active-probe or beaconing permission is inferred from passive
/// discovery. In world roaming, a freshly heard infrastructure AP on
/// non-DFS channels 1–11 can be joined as a station; both NVM and firmware
/// must permit this 20 MHz channel, with no radar/indoor/uniform condition.
pub fn station_admit(reg:Regulatory,nvm_station:u16,b:Bss)->Result<&'static str>{
    if !(1..=11).contains(&b.channel){return Err("association-channel-outside-2g");}
    if !b.infrastructure_beacon{return Err("association-infrastructure-beacon-required");}
    let bit=1u16<<(b.channel-1);
    if nvm_station&bit==0{return Err("association-nvm-station-channel-denied");}
    if reg.station&bit==0{return Err("association-mcc-station-channel-denied");}
    if reg.active&bit!=0{return Ok("mcc-active-station");}
    if reg.country==0x3030{return Ok("world-beacon-station");}
    Err("association-mcc-active-channel-denied")
}

pub fn aux_station(p:Profile)->[u8;48]{
    // No data queue. All TIDs disabled. Internal station id 1, aux MAC 4.
    let mut b=[0;48];put16(&mut b,2,0xffff);put32(&mut b,4,4);
    b[16]=1;if p.sta_type{b[35]=4;}b
}
pub fn config(p:Profile,tx:u32,rx:u32)->[u8;12]{
    let mut b=[0;12];b[2]=if p.aux_needed(){1}else if p.config_version<5{255}else{0};
    put32(&mut b,4,tx);put32(&mut b,8,rx);b
}
pub fn mac_context(mac:[u8;6])->[u8;148]{
    let mut b=[0;148];put32(&mut b,4,1);put32(&mut b,8,5);
    b[16..22].copy_from_slice(&mac);b[24..30].fill(255);
    put32(&mut b,32,15);put32(&mut b,36,0x15);
    put32(&mut b,52,(1<<2)|(1<<6)); // group and foreign beacons
    put32(&mut b,132,10); // station listen interval; is_assoc remains zero
    b
}
/// Build strictly passive, single-iteration scan with no probe template,
/// directed SSIDs, EBS/passive-to-active change, or extended band requests.
/// Only channels 1..11 in the intersection of NVM and regulatory profiles.
pub fn request(p:Profile,uid:u32,channels:u16,out:&mut[u8;MAX_SCAN_BODY])->Result<usize>{
    p.admit()?;if channels==0||channels&!0x7ff!=0{return Err("scan-channel-mask-invalid");}
    out.fill(0);
    let count=channels.count_ones()as u8;
    let modern=matches!(p.scan_version,12|14|15);
    let (start,schedule,size,band)=if modern{
        let v12=p.scan_version==12;
        // 8 outer bytes, general params 36, channel params 4+67*8,
        // v12 has a further 16-byte adaptive override bitmap, schedule 12,
        // probe params = 532+4+20*34+8*4+16*6 bytes.
        let chan_len=4+67*8+(if v12{16}else{0});
        let sched=44+chan_len;
        put32(out,0,uid);put32(out,4,6);
        put16(out,8,(1<<1)|(1<<6)|(1<<11)); // PASS_ALL, RX chains, FORCE_PASSIVE
        out[12]=10;out[13]=10; // active dwell unused in passive scan
        // Initialized defaults for the v15 general/channel structures;
        // adaptive dwell remains disabled by the flags.
        out[14]=2;out[15]=8;out[16]=10;put16(out,18,300);
        if v12{out[46]=10;}else{out[46]=10;out[47]=2;}
        put32(out,36,6);out[40]=110;out[41]=110;
        out[45]=count;
        (48,sched,sched+12+532+4+680+32+96,true)
    }else{
        // Older adaptive-dwell v8/v9 UMAC header; legacy flags differ.
        let sched=52+usize::from(p.n_channels)*8;
        let tail=12+(if p.ext_channels{532}else{528})+680;
        put32(out,4,uid);put32(out,8,6);
        put16(out,12,(1<<2)|(1<<3)); // PASS_ALL, PASSIVE
        out[16]=10;out[17]=10;put32(out,40,6);
        out[44]=110;out[45]=110;out[49]=count;
        (52,sched,sched+tail,p.ext_channels)
    };
    if size>out.len(){return Err("scan-request-too-large");}
    out[schedule+2]=1; // one, and only one, scan iteration
    let mut at=start;
    for i in 0..11{if channels&(1<<i)!=0{
        out[at+4]=(i+1)as u8;
        if band{out[at+5]=1;out[at+6]=1;}else{out[at+5]=1;} // PHY_BAND_24=1
        at+=8;
    }}
    Ok(size)
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Bss{pub bssid:[u8;6],pub ssid:[u8;32],pub len:u8,pub channel:u8,pub dbm:i16,pub security:u8,pub capability:u16,pub beacon_int:u16,pub dtim:u8,pub dtim_count:u8,pub tsf:u64,pub gp2:u32,pub rates:[u8;12],pub rate_len:u8,pub psk:bool,pub infrastructure_beacon:bool}
impl Bss{pub const EMPTY:Self=Self{bssid:[0;6],ssid:[0;32],len:0,channel:0,dbm:-128,security:0,capability:0,beacon_int:0,dtim:0,dtim_count:0,tsf:0,gp2:0,rates:[0;12],rate_len:0,psk:false,infrastructure_beacon:false};}
/// AX200 RX descriptor V1 tail, then unencrypted beacon/probe-response.
/// Invalid/CRC-bad/non-management frames never enter the scan cache.
pub fn beacon(payload:&[u8],channels:u16)->Option<Bss>{
    const DESC:usize=48;
    if payload.len()<DESC+36||u32_at(payload,12)&3!=3||payload[3]&0x60!=0{return None;}
    let len=u16_at(payload,0)as usize;let channel=payload[34];
    if !(1..=11).contains(&channel)||channels&(1<<(channel-1))==0||len<36||len>payload.len()-DESC{return None;}
    let frame=&payload[DESC..DESC+len];
    let fc=u16_at(frame,0);
    if !matches!(fc&0x00fc,0x0080|0x0050)||fc&0x4303!=0{return None;}
    let bssid:[u8;6]=frame[16..22].try_into().ok()?;
    if bssid[0]&1!=0||bssid==[0;6]{return None;}
    let mut b=Bss{bssid,channel,security:if u16_at(frame,34)&0x10!=0{1}else{0},..Bss::EMPTY};
    b.capability=u16_at(frame,34);
    b.infrastructure_beacon=fc&0xfc==0x80&&b.capability&3==1&&frame[4..10]==[255;6]&&frame[10..16]==bssid;
    b.beacon_int=u16_at(frame,32);b.tsf=u64::from_le_bytes(frame[24..32].try_into().ok()?);b.gp2=u32_at(payload,36);
    let a=payload[32];let c=payload[33];let e=if a==0{c}else if c==0{a}else{a.min(c)};
    if (1..=127).contains(&e){b.dbm=-(e as i16);}
    let mut at=36;let mut saw=false;
    while at<frame.len(){
        if frame.len()-at<2{return None;}
        let id=frame[at];let n=frame[at+1]as usize;at+=2;
        if n>frame.len()-at{return None;}
        let ie=&frame[at..at+n];at+=n;
        if id==0{
            if saw||n>32{return None;}saw=true;b.len=n as u8;b.ssid[..n].copy_from_slice(ie);
        }else if id==1||id==50{
            for &rate in ie{if [2,4,11,22,12,18,24,36,48,72,96,108].contains(&(rate&127))&&!b.rates[..b.rate_len as usize].contains(&rate)&&b.rate_len<12{b.rates[b.rate_len as usize]=rate;b.rate_len+=1;}}
        }else if id==5&&n>=4&&ie[1]>0&&ie[0]<ie[1]{b.dtim_count=ie[0];b.dtim=ie[1];}
        else if id==48&&n>=2&&u16_at(ie,0)==1{b.security=3;b.psk=super::ax200_connect::rsn_psk(ie);}
        else if id==221&&n>=6&&ie[..4]==[0,0x50,0xf2,1]&&b.security<2{b.security=2;}
    }
    saw.then_some(b)
}
#[derive(Clone,Copy)]
pub struct Cache{pub entries:[Bss;MAX_BSS],pub count:usize}
impl Cache{
    pub const fn new()->Self{Self{entries:[Bss::EMPTY;MAX_BSS],count:0}}
    pub fn insert(&mut self,mut b:Bss){
        if let Some(prev)=self.entries[..self.count].iter_mut().find(|x|x.bssid==b.bssid){
            if b.len==0{b.ssid=prev.ssid;b.len=prev.len;}
            if prev.infrastructure_beacon&&!b.infrastructure_beacon{
                if prev.len==0&&b.len!=0{prev.ssid=b.ssid;prev.len=b.len;}
                return;
            }
            *prev=b;
        }else if self.count<MAX_BSS{self.entries[self.count]=b;self.count+=1;}
        else if let Some(weak)=self.entries.iter_mut().min_by_key(|x|x.dbm){if b.dbm>weak.dbm{*weak=b;}}
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    fn prof()->Profile{Profile{scan_version:12,config_version:5,sta_version:12,mac_version:1,mcc_version:4,n_channels:51,umac:true,lar:true,reduced:true,mcc_ax:true,..Profile::empty()}}
    #[test]fn passive_request(){
        let mut b=[0;MAX_SCAN_BODY];let p=prof();
        let n=request(p,9,0b101,&mut b).unwrap();assert_eq!(n,1956);
        assert_eq!(u16_at(&b,8),0x842);assert_eq!(b[45],2);assert_eq!(&b[48..56],&[0,0,0,0,1,1,1,0]);
        assert_eq!(b[60],3);assert_eq!(b[602],1);assert!(b[612..n].iter().all(|&x|x==0));
        assert!(request(p,9,0x800,&mut b).is_err());
    }
    #[test]fn api72_session_protection_tlv(){
        // The matching cc-a0 API-72 release advertises capability word
        // 1 bit 22 and these exact command/notification version tuples.
        let mut fw=[0u8;124];put32(&mut fw,4,0x0a4c5749);put32(&mut fw,72,72);
        put32(&mut fw,88,30);put32(&mut fw,92,8);put32(&mut fw,96,1);put32(&mut fw,100,0xbf7ffaee);
        put32(&mut fw,104,48);put32(&mut fw,108,12);
        fw[112..124].copy_from_slice(&[5,3,1,0,0xfb,3,99,2,0x2a,0,99,2]);
        let p=Profile::parse(&fw).unwrap();
        assert_eq!(p.protection_api(),Ok(ProtectionApi::SessionV1));
        assert_eq!(p.time_event_cmd,UNKNOWN);
        assert!(Profile{session_prot_notif:1,..p}.protection_api().is_err());
        assert!(Profile{session_prot:false,..p}.protection_api().is_err());
        assert_eq!(Profile{session_prot:false,time_event_cmd:2,..p}.protection_api(),Ok(ProtectionApi::LegacyTimeEvent));
    }
    #[test]fn dell_api72_passive_profile(){
        let p=Profile{scan_version:15,config_version:5,sta_version:12,mac_version:5,mcc_version:5,
            n_channels:67,adaptive2:true,wifi_mcc:true,..prof()};
        assert!(p.admit().is_ok());assert!(!p.aux_needed());
        assert_eq!(config(p,3,3),[0,0,0,0,3,0,0,0,3,0,0,0]);
        assert_eq!(&mcc_query(p)[..4],&[0x5a,0x5a,0x10,0]);
        let mac=mac_context([2,3,4,5,6,7]);assert_eq!(mac.len(),148);
        assert_eq!(u32_at(&mac,4),1);assert_eq!(u32_at(&mac,8),5);
        assert_eq!(&mac[16..22],&[2,3,4,5,6,7]);
        assert_eq!(u32_at(&mac,100),0);assert_eq!(u32_at(&mac,52),0x44);
        let mut b=[0;MAX_SCAN_BODY];let n=request(p,0,0x7ff,&mut b).unwrap();
        assert_eq!(n,1940);assert_eq!(u16_at(&b,8),0x842);
        assert_eq!(b[11],0);assert_eq!(b[17],0);assert_eq!(b[45],11);
        for i in 0..11{assert_eq!(&b[48+i*8..56+i*8],&[0,0,0,0,(i+1)as u8,1,1,0]);}
        assert_eq!(b[586],1);assert!(b[596..n].iter().all(|&x|x==0));
        assert!(Profile{mac_version:6,..p}.admit().is_err());
        let mut m=[0;20+51*4];put16(&mut m,4,0x5553);put32(&mut m,16,51);
        put32(&mut m,20,1);put32(&mut m,60,1);
        assert_eq!(regulatory(p,&m).unwrap().channels,0x401);
    }
    #[test]fn world_station_and_regulatory_notice(){
        let mut m=[0;20+11*4];put16(&mut m,4,0x3030);put32(&mut m,16,11);
        put32(&mut m,20,0x101);put32(&mut m,60,0x109);
        let r=regulatory(prof(),&m).unwrap();
        let mut b=Bss{channel:1,infrastructure_beacon:true,..Bss::EMPTY};
        assert_eq!(station_admit(r,0x401,b),Ok("world-beacon-station"));
        b.infrastructure_beacon=false;assert!(station_admit(r,0x401,b).is_err());
        b.infrastructure_beacon=true;b.channel=11;assert_eq!(station_admit(r,0x401,b),Ok("mcc-active-station"));
        assert!(station_admit(r,1,b).is_err());
        b.channel=12;assert!(station_admit(r,0xffff,b).is_err());
        b.channel=1;let mut denied=r;denied.country=0x5553;assert!(station_admit(denied,0x401,b).is_err());
        for flags in [1,0x111,0x121,0x181]{put32(&mut m,20,flags);assert!(station_admit(regulatory(prof(),&m).unwrap(),0x401,b).is_err());}
        assert_eq!(mcc_notification(&[b'S',b'U',5,0]),Some((0x5553,5)));
        assert!(mcc_notification(&[b'S',b'U',9,0]).is_none());
        assert!(mcc_notification(&[b'Z',b'Z',5,0]).is_none());
        assert_eq!(&mcc_location((0x5553,5))[..4],&[b'S',b'U',5,0]);
    }
    #[test]fn parse_reg_and_beacon(){
        let mut m=[0;20+11*4];put16(&mut m,4,0x5553);put32(&mut m,16,11);put32(&mut m,20,1);
        assert_eq!(regulatory(prof(),&m).unwrap().channels,1);assert!(regulatory(prof(),&m[..40]).is_err());
        let mut p=[0u8;48+41];put16(&mut p,0,41);put32(&mut p,12,3);p[32]=42;p[34]=1;
        p[48]=0x80;p[52..58].fill(255);p[58..64].copy_from_slice(&[2,3,4,5,6,7]);p[64..70].copy_from_slice(&[2,3,4,5,6,7]);p[82]=1;p[84..89].copy_from_slice(&[0,3,b'A',b'P',b'1']);
        let b=beacon(&p,1).unwrap();assert_eq!(b.dbm,-42);assert!(b.infrastructure_beacon);assert_eq!(&b.ssid[..3],b"AP1");
        let mut c=Cache::new();c.insert(b);c.insert(b);assert_eq!(c.count,1);p[12]=0;assert!(beacon(&p,1).is_none());
    }
}
