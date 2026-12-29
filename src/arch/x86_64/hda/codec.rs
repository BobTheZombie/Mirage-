//! Bounded HDA codec topology and analog playback routing.
//! Register/verb definitions from Intel HDA specification revision 1.0a,
//! chapters 3, 7; implementation is native Mirage code.
pub(super) const FORMAT: u16 = 0x0011; // 48kHz, 16-bit, 2 channels
const NODES: usize = 256;
const MAX_CONN: usize = 32;
const MAX_PATH: usize = 8;
pub(super) type Result<T> = core::result::Result<T, &'static str>;
pub(super) trait Verbs {
    fn verb(&self, cad:u8,nid:u8,verb:u16,data:u8)->Result<u32>;
    fn long(&self,cad:u8,nid:u8,verb:u8,data:u16)->Result<u32>;
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Widget {
    caps:u32, conn:[u8;MAX_CONN], count:u8, pin:u32, config:u32,
    pcm:u32, formats:u32, input_amp:u32, output_amp:u32, present:bool,
}
impl Widget {
    const EMPTY:Self=Self{caps:0,conn:[0;MAX_CONN],count:0,pin:0,config:0,pcm:0,formats:0,input_amp:0,output_amp:0,present:false};
    fn kind(self)->u32{(self.caps>>20)&15}
    fn analog(self)->bool{self.present && self.caps&(1<<9)==0}
    fn dac(self)->bool{self.analog()&&self.kind()==0&&self.caps&1!=0&&self.pcm&(1<<6)!=0&&self.pcm&(1<<17)!=0&&self.formats&1!=0}
    fn output_pin(self)->bool{self.analog()&&self.kind()==4&&self.pin&(1<<4)!=0&&self.config>>30!=1&&matches!((self.config>>20)&15,0|1|2)}
    fn score(self)->u8{match (self.config>>20)&15 {1=>3,2=>2,0=>1,_=>0}}
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Step {nid:u8, select:u8}
impl Step {const EMPTY:Self=Self{nid:0,select:0};}
#[derive(Clone,Copy)]
pub(super) struct Route {
    pub cad:u8,pub afg:u8,pub vendor:u32,pub pin:u8,pub dac:u8,
    path:[Step;MAX_PATH],len:usize,widgets:[Widget;MAX_PATH],
}
static TOPOLOGY:crate::kernel::sync::SpinLock<[Widget;NODES]>=crate::kernel::sync::SpinLock::new([Widget::EMPTY;NODES]);
fn parameter(bus:&impl Verbs,c:u8,n:u8,p:u8)->Result<u32>{bus.verb(c,n,0xf00,p)}
fn nodes(p:u32)->Result<core::ops::Range<usize>>{
    let start=((p>>16)&255) as usize;let n=(p&255) as usize;
    if start==0||n==0||start+n>NODES{return Err("codec-node-range-invalid");}
    Ok(start..start+n)
}
fn connections(bus:&impl Verbs,c:u8,n:u8,w:&mut Widget)->Result<()>{
    let desc=parameter(bus,c,n,0x0e)?;
    let entries=(desc&0x7f) as usize;let wide=desc&0x80!=0;
    if entries>MAX_CONN{return Err("codec-connection-list-too-long");}
    let per=if wide{2}else{4};let width=if wide{16}else{8};
    let range_bit=1u32<<(width-1);let mask=range_bit-1;
    let mut raw=0;let mut prev=None;
    for i in 0..entries {
        if i%per==0{raw=bus.verb(c,n,0xf02,i as u8)?;}
        let item=(raw>>(width*(i%per)))&((range_bit<<1)-1);
        let node=item&mask;
        if node==0||node>=NODES as u32{return Err("codec-connection-node-invalid");}
        let first=if item&range_bit!=0{
            let p=prev.ok_or("codec-range-without-start")?;
            if p>=node{return Err("codec-range-reversed");}p+1
        }else{node};
        for k in first..=node {
            if w.count as usize>=MAX_CONN{return Err("codec-connection-expansion-too-long");}
            w.conn[w.count as usize]=k as u8;w.count+=1;
        }
        prev=Some(node);
    }
    Ok(())
}
fn search(w:&[Widget;NODES],node:u8,path:&mut [Step;MAX_PATH],depth:usize,budget:&mut usize)->Option<usize>{
    if *budget==0||depth>=MAX_PATH||path[..depth].iter().any(|p|p.nid==node){return None;}
    *budget-=1;
    let d=w[node as usize];if !d.analog(){return None;}
    path[depth]=Step{nid:node,select:0};
    if d.dac(){return Some(depth+1);}
    if !matches!(d.kind(),2|3|4){return None;}
    // A mixer with multiple sources must support muting unselected inputs.
    // Its input amplifier index has only four bits.
    if d.kind()==2&&d.count>1&&(d.caps&2==0||d.input_amp&(1<<31)==0||d.count>16){return None;}
    for i in 0..d.count as usize{
        if d.caps&2!=0&&i>15{continue;}
        path[depth].select=i as u8;
        if let Some(n)=search(w,d.conn[i],path,depth+1,budget){return Some(n);}
    }
    None
}
pub(super) fn discover(bus:&impl Verbs,cad:u8)->Result<Route>{
    let vendor=parameter(bus,cad,0,0)?;
    if vendor==0||vendor==u32::MAX{return Err("codec-vendor-invalid");}
    for group in nodes(parameter(bus,cad,0,4)?)?{
        let afg=group as u8;
        if parameter(bus,cad,afg,5)?&255!=1{continue;}
        let pcm=parameter(bus,cad,afg,0x0a)?;
        let formats=parameter(bus,cad,afg,0x0b)?;
        let input_amp=parameter(bus,cad,afg,0x0d)?;
        let output_amp=parameter(bus,cad,afg,0x12)?;
        let mut widgets=TOPOLOGY.lock();
        widgets.fill(Widget::EMPTY);
        for i in nodes(parameter(bus,cad,afg,4)?)?{
            let n=i as u8; let mut w=Widget::EMPTY;
            w.caps=parameter(bus,cad,n,9)?;w.present=true;
            if w.caps==u32::MAX{return Err("codec-widget-invalid");}
            if w.kind()==4 {w.pin=parameter(bus,cad,n,0x0c)?;w.config=bus.verb(cad,n,0xf1c,0)?;}
            if w.kind()==0 {
                w.pcm=if w.caps&16!=0{parameter(bus,cad,n,0x0a)?}else{pcm};
                w.formats=if w.caps&16!=0{parameter(bus,cad,n,0x0b)?}else{formats};
            }
            if w.caps&2!=0{w.input_amp=if w.caps&8!=0{parameter(bus,cad,n,0x0d)?}else{input_amp};}
            if w.caps&4!=0{w.output_amp=if w.caps&8!=0{parameter(bus,cad,n,0x12)?}else{output_amp};}
            if w.caps&(1<<8)!=0 && connections(bus,cad,n,&mut w).is_err(){w.count=0;}
            widgets[i]=w;
        }
        let mut budget=8192;
        for score in (1..=3).rev(){
            for n in 1..NODES{
                if !widgets[n].output_pin()||widgets[n].score()!=score{continue;}
                let mut path=[Step::EMPTY;MAX_PATH];
                if let Some(len)=search(&widgets,n as u8,&mut path,0,&mut budget){
                    let mut chosen=[Widget::EMPTY;MAX_PATH];
                    for (i,p) in path[..len].iter().enumerate(){chosen[i]=widgets[p.nid as usize];}
                    return Ok(Route{cad,afg,vendor,pin:n as u8,dac:path[len-1].nid,path,len,widgets:chosen});
                }
            }
        }
    }
    Err("no-supported-analog-stereo-route")
}
fn gain(caps:u32)->u16{
    // No greater than 0 dB; target -12 dB where supported.
    let offset=caps&127;let steps=(caps>>8)&127;
    let step=((caps>>16)&127)+1; // quarter dB
    offset.saturating_sub((48+step-1)/step).min(steps) as u16
}
fn power(bus:&impl Verbs,c:u8,n:u8)->Result<()>{
    bus.verb(c,n,0x705,0)?;
    for _ in 0..128{
        let p=bus.verb(c,n,0xf05,0)?;
        if p&0x100!=0{return Err("codec-power-error");}
        if p&0xf0==0{return Ok(());}
    }
    Err("codec-power-timeout")
}
impl Route {
    pub(super) fn enable(&self,bus:&impl Verbs)->Result<()>{
        let c=self.cad;
        power(bus,c,self.afg)?;
        // Quiesce output until the full route is configured.
        bus.verb(c,self.pin,0x707,0)?;
        for i in (0..self.len).rev(){
            let p=self.path[i];let w=self.widgets[i];
            if w.caps&(1<<10)!=0{power(bus,c,p.nid)?;}
            if w.count>0&&w.kind()!=2 {
                bus.verb(c,p.nid,0x701,p.select)?;
                if bus.verb(c,p.nid,0xf01,0)?&255!=u32::from(p.select){return Err("codec-select-readback");}
            }
            if w.caps&2!=0&&w.count>0 {
                if w.kind()==2{
                    for j in 0..w.count{
                        if j>=16{return Err("codec-mixer-input-index");}
                        let payload=0x7000|((j as u16)<<8)|if j==p.select{gain(w.input_amp)}else{0x80};
                        bus.long(c,p.nid,3,payload)?;
                    }
                }else{bus.long(c,p.nid,3,0x7000|((p.select as u16)<<8)|gain(w.input_amp))?;}
            }
            if w.caps&4!=0{bus.long(c,p.nid,3,0xb000|gain(w.output_amp))?;}
        }
        bus.long(c,self.dac,2,FORMAT)?;
        bus.verb(c,self.dac,0x706,0x10)?;
        if bus.long(c,self.dac,0xa,0)?&0xffff!=u32::from(FORMAT)||bus.verb(c,self.dac,0xf06,0)?&255!=0x10{return Err("codec-converter-readback");}
        let w=self.widgets[0];
        if w.pin&(1<<16)!=0{
            let e=bus.verb(c,self.pin,0xf0c,0)? as u8;
            bus.verb(c,self.pin,0x70c,e|2)?;
        }
        let control=0x40|if (w.config>>20)&15==2&&w.pin&8!=0{0x80}else{0};
        bus.verb(c,self.pin,0x707,control)?;
        if bus.verb(c,self.pin,0xf07,0)?&0xc0!=u32::from(control){return Err("codec-pin-readback");}
        Ok(())
    }
    pub(super) fn disable(&self,bus:&impl Verbs){
        let _=bus.verb(self.cad,self.pin,0x707,0);
        let _=bus.verb(self.cad,self.dac,0x706,0);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]fn finds_analog_path_and_rejects_cycles(){
        let mut w=[Widget::EMPTY;NODES];
        w[2]=Widget{caps:1,pcm:(1<<6)|(1<<17),formats:1,present:true,..Widget::EMPTY};
        w[3]=Widget{caps:3<<20,count:2,conn:{let mut c=[0;MAX_CONN];c[0]=4;c[1]=2;c},present:true,..Widget::EMPTY};
        w[4]=Widget{caps:4<<20,count:1,conn:{let mut c=[0;MAX_CONN];c[0]=3;c},present:true,pin:16,config:1<<20,..Widget::EMPTY};
        let mut p=[Step::EMPTY;MAX_PATH];
        assert_eq!(search(&w,4,&mut p,0,&mut 64),Some(3));assert_eq!(p[1].select,1);
        w[2].caps|=1<<9;assert_eq!(search(&w,4,&mut p,0,&mut 64),None);
    }
    // A complete synthetic analog codec topology exercises the real verb
    // discovery and route programming without touching host hardware.
    struct Mock {
        stream:core::cell::Cell<u8>,format:core::cell::Cell<u16>,
        pin:core::cell::Cell<u8>,select:core::cell::Cell<u8>,
    }
    impl Verbs for Mock {
        fn verb(&self,_:u8,n:u8,v:u16,d:u8)->Result<u32>{
            if v==0xf00{return Ok(match (n,d){
                (0,0)=>0x1234_5678,(0,4)=>0x0001_0001,
                (1,5)=>1,(1,4)=>0x0002_0003,(1,0x0a)=>(1<<6)|(1<<17),(1,0x0b)=>1,
                (1,0x0d|0x12)=>40|(60<<8)|(3<<16),
                (2,9)=>1|4,(3,9)=>(3<<20)|(1<<8),
                (4,9)=>(4<<20)|(1<<8)|4,(4,0x0c)=>1<<4,
                (3|4,0x0e)=>1,_=>0,
            });}
            Ok(match v{
                0xf1c=>1<<20,
                0xf02=>if n==3{2}else{3},
                0x705|0xf05=>0,
                0x701=>{self.select.set(d);0},0xf01=>u32::from(self.select.get()),
                0x706=>{self.stream.set(d);0},0xf06=>u32::from(self.stream.get()),
                0x707=>{self.pin.set(d);0},0xf07=>u32::from(self.pin.get()),
                _=>return Err("unexpected-verb"),
            })
        }
        fn long(&self,_:u8,_:u8,v:u8,d:u16)->Result<u32>{Ok(match v{
            2=>{self.format.set(d);0},0xa=>u32::from(self.format.get()),3=>0,
            _=>return Err("unexpected-long-verb"),
        })}
    }
    #[test]fn complete_analog_route_setup_and_release(){
        let mock=Mock{stream:0.into(),format:0.into(),pin:0.into(),select:0.into()};
        let r=discover(&mock,0).unwrap();
        assert_eq!((r.pin,r.dac,r.vendor),(4,2,0x1234_5678));
        assert_eq!(r.enable(&mock),Ok(()));
        assert_eq!(mock.stream.get(),0x10);assert_eq!(mock.format.get(),FORMAT);assert_eq!(mock.pin.get(),0x40);
        r.disable(&mock);assert_eq!(mock.stream.get(),0);assert_eq!(mock.pin.get(),0);
    }
    #[test]fn gain_is_never_above_unity(){assert_eq!(gain(40|(60<<8)|(3<<16)),28);assert_eq!(gain(2|(8<<8)),0);}
}
