//! Bounded USB HID report-descriptor parser for relative mice/receivers.
//! Supports packed signed 8/12/16-bit axes and report IDs. Unknown collections
//! and non-mouse reports are never interpreted as pointer data.
use crate::kernel::input::RelativePointer;

pub const MAX_REPORT_BYTES: usize = 64;
const MAX_REPORT_BITS: u16 = (MAX_REPORT_BYTES * 8) as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Field { bit: u16, width: u8, signed: bool }
impl Field {
    fn read(self, data: &[u8]) -> Option<i32> {
        let end = usize::from(self.bit) + usize::from(self.width);
        if self.width == 0 || self.width > 16 || end > data.len() * 8 { return None; }
        let mut v = 0u32;
        for n in 0..usize::from(self.width) {
            let pos = usize::from(self.bit) + n;
            v |= u32::from((data[pos / 8] >> (pos % 8)) & 1) << n;
        }
        if self.signed && v & (1u32 << (self.width-1)) != 0 {
            Some(v as i32 - (1i32 << self.width))
        } else { Some(v as i32) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseLayout {
    pub report_id: u8,
    pub report_bytes: u8,
    x: Field, y: Field,
    buttons: [Option<Field>; 3],
}
impl MouseLayout {
    pub fn decode(self, report: &[u8]) -> Option<RelativePointer> {
        if report.len() < usize::from(self.report_bytes) { return None; }
        let bytes = if self.report_id == 0 { report } else {
            if report.first().copied() != Some(self.report_id) { return None; }
            &report[1..]
        };
        let axis = |f:Field| f.read(bytes).map(|v| v.clamp(i16::MIN as i32,i16::MAX as i32) as i16);
        let mut buttons=0u8;
        for (i,field) in self.buttons.iter().enumerate() {
            if let Some(field)=field { if field.read(bytes)? != 0 { buttons |= 1 << i; } }
        }
        Some(RelativePointer{buttons,dx:axis(self.x)?,dy:axis(self.y)?})
    }
}

#[derive(Clone, Copy)]
struct Global { page:u16, min:i32, size:u16, count:u16, id:u8 }
impl Global { const EMPTY:Self=Self{page:0,min:0,size:0,count:0,id:0}; }
#[derive(Clone, Copy)]
struct Local { list:[u32;32], len:usize, min:Option<u32>, max:Option<u32> }
impl Local {
    const EMPTY:Self=Self{list:[0;32],len:0,min:None,max:None};
    fn usage(self,i:usize)->Option<u32>{
        if let (Some(lo),Some(hi))=(self.min,self.max) {
            if self.len!=0 || lo>>16!=hi>>16 || lo>hi {return None;}
            Some(lo.saturating_add(i as u32).min(hi))
        } else if self.len!=0 {Some(self.list[i.min(self.len-1)])}else{None}
    }
}

#[derive(Clone, Copy)]
struct Candidate { x:Option<Field>,y:Option<Field>,buttons:[Option<Field>;3], bad:bool }
impl Candidate { const EMPTY:Self=Self{x:None,y:None,buttons:[None;3],bad:false}; }

pub fn parse_mouse_descriptor(bytes:&[u8])->Option<MouseLayout>{
    if bytes.is_empty() || bytes.len()>512{return None;}
    let mut global=Global::EMPTY;
    let mut globals=[Global::EMPTY;4];
    let mut global_depth=0;
    let mut local=Local::EMPTY;
    let mut collection_mouse=[false;12];
    let mut depth=0usize;
    // Each report has its own bit cursor. Only one relative mouse report is
    // admitted per endpoint; unrelated vendor/keyboard report IDs are skipped.
    let mut offsets=[0u16;256];
    let mut mouse=Candidate::EMPTY;
    let mut mouse_id=None;
    let mut numbered=false;
    let mut pos=0;
    while pos<bytes.len(){
        let tag=bytes[pos];pos+=1;
        if tag==0xfe{return None;} // unsupported long item
        let width=match tag&3{3=>4,n=>n as usize};
        let raw=bytes.get(pos..pos+width)?;pos+=width;
        let mut value=0u32;
        for (i,&v) in raw.iter().enumerate(){value|=u32::from(v)<<(i*8);}
        let signed=match width{1=>value as i8 as i32,2=>value as i16 as i32,_=>value as i32};
        let kind=(tag>>2)&3;
        let item=tag>>4;
        match kind{
            1=>match item{
                0=>{global.page=u16::try_from(value).ok()?;},
                1=>global.min=signed,
                7=>{global.size=u16::try_from(value).ok()?;},
                8=>{global.id=u8::try_from(value).ok()?;if global.id==0{return None;}numbered=true;},
                9=>{global.count=u16::try_from(value).ok()?;},
                10=>{if global_depth==globals.len(){return None;}globals[global_depth]=global;global_depth+=1;},
                11=>{if global_depth==0{return None;}global_depth-=1;global=globals[global_depth];},
                _=>{},
            },
            2=>match item{
                0|1|2=>{
                    let usage=if width==4{value}else{(u32::from(global.page)<<16)|value};
                    match item{0=>{if local.len==local.list.len(){return None;}local.list[local.len]=usage;local.len+=1;},
                        1=>local.min=Some(usage),_=>local.max=Some(usage)}
                },
                // Delimiter usage sets require a more general parser.
                10=>return None,
                _=>{},
            },
            0=>{
                match item{
                    10=>{ // Collection, Application(Mouse) or descendant.
                        if depth==collection_mouse.len(){return None;}
                        let parent=depth!=0 && collection_mouse[depth-1];
                        collection_mouse[depth]=parent || (value==1 && local.usage(0)==Some(0x0001_0002));
                        depth+=1;
                    },
                    12=>{if depth==0{return None;}depth-=1;},
                    8=>{ // Input (not Output or Feature)
                        let old=offsets[global.id as usize];
                        if global.size==0 || global.count==0{return None;}
                        let added=global.size.checked_mul(global.count)?;
                        let end=old.checked_add(added)?;
                        if end>MAX_REPORT_BITS{return None;}
                        offsets[global.id as usize]=end;
                        let in_mouse=depth!=0 && collection_mouse[depth-1];
                        if in_mouse && value&3==2 { // Data, Variable (not constant/array)
                            for i in 0..usize::from(global.count){
                                let Some(usage)=local.usage(i) else{continue;};
                                let axis=matches!(usage,0x0001_0030|0x0001_0031);
                                let button=matches!(usage,0x0009_0001..=0x0009_0003);
                                if !axis && !button{continue;}
                                if let Some(id)=mouse_id{if id!=global.id{return None;}}
                                else{mouse_id=Some(global.id);}
                                if global.size>16 || (axis && (value&4==0 || global.min>=0))
                                    || (button && (value&4!=0 || global.min!=0)){mouse.bad=true;continue;}
                                let field=Field{bit:old+global.size*i as u16,width:global.size as u8,signed:axis};
                                let target=match usage{
                                    0x0001_0030=>&mut mouse.x,0x0001_0031=>&mut mouse.y,
                                    u=>&mut mouse.buttons[(u-0x0009_0001) as usize],
                                };
                                if target.replace(field).is_some(){mouse.bad=true;}
                            }
                        }
                    },
                    9|11=>{}, // Output / Feature
                    _=>return None,
                }
                local=Local::EMPTY; // Local items apply to exactly one Main item
            },
            _=>{},
        }
    }
    let id=mouse_id?;
    if depth!=0 || global_depth!=0 || mouse.bad || (numbered && (id==0 || offsets[0]!=0))
        || mouse.buttons.iter().all(Option::is_none){return None;}
    let n=usize::from(offsets[id as usize].div_ceil(8))+(id!=0) as usize;
    if n>MAX_REPORT_BYTES{return None;}
    Some(MouseLayout{report_id:id,report_bytes:n as u8,x:mouse.x?,y:mouse.y?,buttons:mouse.buttons})
}

#[cfg(test)]
mod tests{
    use super::*;
    // Synthetic receiver: report 2, three button bits, five padding bits,
    // two packed signed 12-bit relative axes, and a wheel byte.
    const RECEIVER:&[u8]=&[
        0x05,1,0x09,2,0xa1,1,0x85,2,0x09,1,0xa1,0,
        0x05,9,0x19,1,0x29,3,0x15,0,0x25,1,0x75,1,0x95,3,0x81,2,
        0x75,5,0x95,1,0x81,3,
        0x05,1,0x09,0x30,0x09,0x31,0x16,0x00,0xf8,0x26,0xff,0x07,
        0x75,12,0x95,2,0x81,6,
        0x09,0x38,0x15,0x81,0x25,0x7f,0x75,8,0x95,1,0x81,6,0xc0,0xc0,
        // Unrelated vendor report; must not become mouse input.
        0x06,0,0xff,0x09,1,0xa1,1,0x85,4,0x75,8,0x95,8,0x81,2,0xc0];
    #[test] fn packed_receiver_reports(){
        let l=parse_mouse_descriptor(RECEIVER).unwrap();
        assert_eq!(l.report_id,2);assert_eq!(l.report_bytes,6);
        // X=-2 (0xffe), Y=+257 (0x101)
        assert_eq!(l.decode(&[2,5,0xfe,0x1f,0x10,0]),Some(RelativePointer{buttons:5,dx:-2,dy:257}));
        assert_eq!(l.decode(&[4,5,0xfe,0x1f,0x10,0]),None);
        assert_eq!(l.decode(&[2,5,0xfe]),None);
    }
    #[test] fn rejects_absolute_and_malformed_descriptors(){
        for len in 0..RECEIVER.len(){
            let _=parse_mouse_descriptor(&RECEIVER[..len]);
        }
        let mut d=[0u8;512];let d=&mut d[..RECEIVER.len()];
        d.copy_from_slice(RECEIVER);
        let i=d.windows(2).position(|p|p==[0x81,6]).unwrap();
        d[i+1]=2; // absolute X/Y
        assert!(parse_mouse_descriptor(d).is_none());
        assert!(parse_mouse_descriptor(&[0xb4]).is_none()); // unmatched global Pop
        assert!(parse_mouse_descriptor(&[0xfe,255]).is_none());
    }
}
