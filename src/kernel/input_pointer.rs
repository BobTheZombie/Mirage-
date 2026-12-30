//! Bounded relative-pointer transport. No terminal bytes or game policy.
use crate::kernel::device::MirageInputEvent;

pub(super) const MOUSE_EVENT: u16 = 4;
const CAPACITY: usize = 64;
const SOURCES: usize = 17; // PS/2 plus 4 controller banks x 4 HID slots.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RelativePointer {
    pub buttons: u8, // left, right, middle
    pub dx: i16,    // right positive
    pub dy: i16,    // down positive
}
impl RelativePointer {
    const EMPTY: Self = Self {buttons:0, dx:0, dy:0};
    pub(super) fn event(self, timestamp_ns:u64)->MirageInputEvent {
        MirageInputEvent {event_type:MOUSE_EVENT,code:u16::from(self.buttons),
            value:(u32::from(self.dx as u16)|(u32::from(self.dy as u16)<<16)) as i32,timestamp_ns}
    }
}

#[derive(Clone, Copy)]
pub(super) struct PointerQueue {
    samples:[RelativePointer;CAPACITY], head:usize, len:usize,
    buttons:[u8;SOURCES], online:[bool;SOURCES],
    pub drops:u64, pub ps2_reports:u64, pub usb_reports:u64,
}
impl PointerQueue {
    pub const fn new()->Self { Self {samples:[RelativePointer::EMPTY;CAPACITY],head:0,len:0,
        buttons:[0;SOURCES],online:[false;SOURCES],drops:0,ps2_reports:0,usb_reports:0} }
    pub fn buttons(&self)->u8 {self.buttons.iter().fold(0,|a,b|a|b)}
    pub fn ps2_online(&self)->bool {self.online[0]}
    pub fn usb_online(&self)->bool {self.online[1..].iter().any(|b|*b)}
    pub fn len(&self)->usize {self.len}
    pub fn clear(&mut self){self.head=0;self.len=0;}
    pub fn online(&mut self,source:usize,ready:bool,grabbed:bool) {
        if source>=SOURCES{return;}
        self.online[source]=ready;
        if !ready {
            let before=self.buttons();
            self.buttons[source]=0;
            let after=self.buttons();
            if grabbed && before!=after {self.push(RelativePointer{buttons:after,..RelativePointer::EMPTY});}
        }
    }
    pub fn report(&mut self,source:usize,sample:RelativePointer,grabbed:bool) {
        if source>=SOURCES || !self.online[source]{return;}
        if source==0 {self.ps2_reports=self.ps2_reports.saturating_add(1);}else{self.usb_reports=self.usb_reports.saturating_add(1);}
        let before=self.buttons();
        self.buttons[source]=sample.buttons&7;
        let after=self.buttons();
        if grabbed && (before!=after || sample.dx!=0 || sample.dy!=0) {
            self.push(RelativePointer{buttons:after,..sample});
        }
    }
    pub fn snapshot(&mut self){self.push(RelativePointer{buttons:self.buttons(),..RelativePointer::EMPTY});}
    fn push(&mut self,sample:RelativePointer) {
        // Coalesce motion only when the button mask is identical; preserve
        // every press/release boundary, even with a 1000 Hz mouse.
        if self.len!=0 {
            let tail=(self.head+self.len-1)%CAPACITY;
            let previous=self.samples[tail];
            if previous.buttons==sample.buttons {
                if let (Some(dx),Some(dy))=(previous.dx.checked_add(sample.dx),previous.dy.checked_add(sample.dy)){
                    self.samples[tail]=RelativePointer{dx,dy,..sample};return;
                }
            }
        }
        if self.len==CAPACITY {
            self.head=(self.head+1)%CAPACITY;self.len-=1;self.drops=self.drops.saturating_add(1);
        }
        let tail=(self.head+self.len)%CAPACITY;
        self.samples[tail]=sample;self.len+=1;
    }
    pub fn pop(&mut self)->Option<RelativePointer>{
        if self.len==0{return None;}
        let e=self.samples[self.head];self.head=(self.head+1)%CAPACITY;self.len-=1;Some(e)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn motion_coalesces_without_losing_button_edges(){
        let mut q=PointerQueue::new();q.online(0,true,true);
        for _ in 0..1000{q.report(0,RelativePointer{buttons:1,dx:1,dy:-1},true);}
        q.report(0,RelativePointer{buttons:0,dx:0,dy:0},true);
        assert_eq!(q.len(),2);assert_eq!(q.pop(),Some(RelativePointer{buttons:1,dx:1000,dy:-1000}));
        assert_eq!(q.pop().unwrap().buttons,0);
    }
    #[test] fn device_buttons_are_aggregated_and_disconnect_releases(){
        let mut q=PointerQueue::new();q.online(0,true,true);q.online(1,true,true);
        q.report(0,RelativePointer{buttons:1,..RelativePointer::EMPTY},true);
        q.report(1,RelativePointer{buttons:1,..RelativePointer::EMPTY},true);
        q.online(0,false,true);assert_eq!(q.len(),1);assert_eq!(q.buttons(),1);
        q.online(1,false,true);assert_eq!(q.pop().unwrap().buttons,1);assert_eq!(q.pop().unwrap().buttons,0);
    }
    #[test] fn no_grab_no_motion_queue_and_overflow_is_visible(){
        let mut q=PointerQueue::new();q.online(1,true,false);
        for _ in 0..1000{q.report(1,RelativePointer{buttons:1,dx:10,dy:0},false);}
        assert_eq!(q.len(),0);q.snapshot();assert_eq!(q.pop().unwrap().buttons,1);
        for n in 0..100{q.report(1,RelativePointer{buttons:(n%2) as u8,..RelativePointer::EMPTY},true);}
        assert!(q.drops>0);assert_eq!(q.len(),CAPACITY);
    }
    #[test] fn signed_abi_is_lossless(){let e=RelativePointer{buttons:5,dx:-255,dy:256}.event(42);
        assert_eq!(e.code,5);assert_eq!(e.value as i16,-255);assert_eq!((e.value>>16) as i16,256);assert_eq!(e.timestamp_ns,42);}
}
