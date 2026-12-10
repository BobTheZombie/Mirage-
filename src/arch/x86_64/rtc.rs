//! Read-only MC146818-compatible CMOS RTC. No periodic RTC IRQ or writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Sample { sec:u8, min:u8, hour:u8, day:u8, month:u8, year:u8, status_b:u8 }

fn decode(s: Sample) -> Option<u64> {
    fn number(x:u8, binary:bool)->Option<u32>{
        if binary { Some(x as u32) }
        else if x>>4<10 && x&15<10 {Some(((x>>4)*10+(x&15)) as u32)}
        else {None}
    }
    let binary=s.status_b&4!=0;
    let sec=number(s.sec,binary)?;
    let min=number(s.min,binary)?;
    let hour=if s.status_b&2!=0 {number(s.hour,binary)?}
    else {
        let h=number(s.hour&0x7f,binary)?;
        if !(1..=12).contains(&h){return None;}
        h%12+if s.hour&0x80!=0{12}else{0}
    };
    let day=number(s.day,binary)?;
    let month=number(s.month,binary)?;
    let yy=number(s.year,binary)?;
    if sec>=60||min>=60||hour>=24||yy>=100||!(1..=12).contains(&month){return None;}
    let year=if yy>=70{1900+yy}else{2000+yy};
    fn leap(y:u32)->bool{y%4==0&&(y%100!=0||y%400==0)}
    let lengths=[31,if leap(year){29}else{28},31,30,31,30,31,31,30,31,30,31];
    if day==0||day>lengths[month as usize-1]{return None;}
    let mut days=0u64;
    for y in 1970..year{days+=if leap(y){366}else{365};}
    for m in 0..month as usize-1{days+=lengths[m] as u64;}
    days+=day as u64-1;
    Some(days*86400+hour as u64*3600+min as u64*60+sec as u64)
}

#[cfg(all(target_os="none",not(test)))]
unsafe fn read(reg:u8)->u8 {
    // BSP boot-only access. NMI remains enabled; no other CMOS users.
    core::arch::asm!("out dx, al",in("dx") 0x70u16,in("al") reg,options(nomem,nostack,preserves_flags));
    let value:u8;
    core::arch::asm!("in al, dx",in("dx") 0x71u16,out("al") value,options(nomem,nostack,preserves_flags));
    value
}
#[cfg(all(target_os="none",not(test)))]
pub fn read_utc_epoch()->Option<u64>{
    // Bound polling even with broken or absent CMOS hardware.
    unsafe fn sample()->Option<Sample>{
        if read(0x0d)&0x80==0{return None;}
        for _ in 0..100_000{
            if read(0x0a)&0x80==0{
                let s=Sample{sec:read(0),min:read(2),hour:read(4),day:read(7),
                    month:read(8),year:read(9),status_b:read(0x0b)};
                if read(0x0a)&0x80==0&&read(0x0d)&0x80!=0&&s.status_b&0x80==0{return Some(s);}
            }
            core::hint::spin_loop();
        }
        None
    }
    // Called only on BSP initialization, not from interrupts or APs.
    let mut previous=None;
    for _ in 0..8{
        let current=super::interrupts::without_interrupts(||unsafe{sample()})?;
        if previous==Some(current){return decode(current);}
        previous=Some(current);
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn bcd_and_binary(){
        let s=Sample{sec:0,min:0,hour:0x12,day:1,month:1,year:0x70,status_b:0};
        assert_eq!(decode(s),Some(0));
        assert_eq!(decode(Sample{hour:0x92,..s}),Some(43200));
        assert_eq!(decode(Sample{year:0,month:2,day:29,hour:0,status_b:6,..s}),Some(951782400));
        assert_eq!(decode(Sample{year:1,month:2,day:29,hour:0,status_b:6,..s}),None);
        assert_eq!(decode(Sample{sec:0x6a,..s}),None);
    }
}
