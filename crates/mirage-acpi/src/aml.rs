//! Bounded AML declaration loader and literal-only evaluator.
//! ACPI AML grammar: no machine I/O, arbitrary bytecode execution, method
//! calls, Field access, or heuristic resynchronization after an unknown term.
use alloc::vec::Vec;
use core::fmt;
use super::{AcpiError,parse_sdt_header};
use super::power::Gas;

const MAX_DEPTH:usize=16;
const MAX_OBJECTS:usize=4096;
const MAX_TERMS:u32=65536;
const MAX_VALUES:usize=128;
const MAX_BUFFER:usize=256;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Error{Truncated,Malformed,Unsupported,Limit,NotFound,Ambiguous}
type Result<T>=core::result::Result<T,Error>;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Path{segments:[[u8;4];MAX_DEPTH],len:usize}
impl Path{
    pub const fn root()->Self{Self{segments:[[0;4];MAX_DEPTH],len:0}}
    pub fn leaf(self)->Option<[u8;4]>{self.len.checked_sub(1).map(|i|self.segments[i])}
    pub fn parent(mut self)->Self{if self.len>0{self.len-=1;self.segments[self.len]=[0;4];}self}
    fn push(&mut self,seg:[u8;4])->Result<()>{
        if self.len==MAX_DEPTH{return Err(Error::Limit);}
        self.segments[self.len]=seg;self.len+=1;Ok(())
    }
}
impl fmt::Display for Path{
    fn fmt(&self,f:&mut fmt::Formatter<'_>)->fmt::Result{
        write!(f,"\\")?;
        for (i,seg) in self.segments[..self.len].iter().enumerate(){
            if i!=0{write!(f,".")?;}write!(f,"{}",core::str::from_utf8(seg).map_err(|_|fmt::Error)?)?;
        }
        Ok(())
    }
}
#[derive(Clone,Copy)]
struct NameRef{path:Path,search:bool}
struct Reader<'a>{bytes:&'a [u8],pos:usize}
impl<'a> Reader<'a>{
    fn new(bytes:&'a [u8])->Self{Self{bytes,pos:0}}
    fn left(&self)->usize{self.bytes.len()-self.pos}
    fn peek(&self)->Result<u8>{self.bytes.get(self.pos).copied().ok_or(Error::Truncated)}
    fn byte(&mut self)->Result<u8>{let v=self.peek()?;self.pos+=1;Ok(v)}
    fn take(&mut self,n:usize)->Result<&'a [u8]>{
        let end=self.pos.checked_add(n).ok_or(Error::Limit)?;
        let v=self.bytes.get(self.pos..end).ok_or(Error::Truncated)?;self.pos=end;Ok(v)
    }
    fn pkg_length(&mut self)->Result<usize>{
        let lead=self.byte()?;let follow=(lead>>6) as usize;
        if follow!=0 && lead&0x30!=0{return Err(Error::Malformed);}
        let mut n=if follow==0{(lead&0x3f) as usize}else{(lead&0xf) as usize};
        for i in 0..follow{n|=(self.byte()? as usize)<<(4+8*i);}
        Ok(n)
    }
    fn package(&mut self)->Result<&'a [u8]>{
        let start=self.pos;let n=self.pkg_length()?;
        let prefix=self.pos-start;
        if n<prefix{return Err(Error::Malformed);}
        self.take(n-prefix)
    }
    fn name(&mut self,scope:Path)->Result<NameRef>{
        let mut path=scope;let mut explicit=false;
        if self.peek()?==b'\\'{self.byte()?;path=Path::root();explicit=true;}
        else{while self.peek()?==b'^'{self.byte()?;explicit=true;
            if path.len==0{return Err(Error::Malformed);}path=path.parent();}}
        let n=match self.peek()?{
            0=>{self.byte()?;0},0x2e=>{self.byte()?;2},
            0x2f=>{self.byte()?;let n=self.byte()? as usize;if n<1{return Err(Error::Malformed);}n},
            _=>1,
        };
        for _ in 0..n{
            let seg:[u8;4]=self.take(4)?.try_into().map_err(|_|Error::Truncated)?;
            if !is_lead(seg[0])||!seg[1..].iter().all(|&b|is_lead(b)||b.is_ascii_digit()){return Err(Error::Malformed);}
            path.push(seg)?;
        }
        Ok(NameRef{path,search:!explicit&&n==1})
    }
    fn integer(&mut self)->Result<u64>{
        let op=self.byte()?;
        let n=match op{0=>return Ok(0),1=>return Ok(1),0xff=>return Ok(u64::MAX),0x0a=>1,0x0b=>2,0x0c=>4,0x0e=>8,_=>return Err(Error::Unsupported)};
        let mut b=[0;8];b[..n].copy_from_slice(self.take(n)?);Ok(u64::from_le_bytes(b))
    }
    fn string(&mut self)->Result<&'a [u8]>{
        if self.byte()?!=0x0d{return Err(Error::Malformed);}
        let n=self.bytes[self.pos..].iter().position(|&b|b==0).ok_or(Error::Truncated)?;
        let s=self.take(n)?;self.byte()?;Ok(s)
    }
    // Consume exactly one DataRefObject from the supported structural subset.
    fn data(&mut self,scope:Path)->Result<&'a [u8]>{
        let start=self.pos;
        match self.peek()?{
            0|1|0xff|0x0a|0x0b|0x0c|0x0e=>{self.integer()?;},
            0x0d=>{self.string()?;},
            0x11|0x12|0x13=>{self.byte()?;self.package()?;},
            b if is_lead(b)||matches!(b,b'\\'|b'^'|0x2e|0x2f)=>{self.name(scope)?;},
            _=>return Err(Error::Unsupported),
        }
        Ok(&self.bytes[start..self.pos])
    }
}
fn is_lead(b:u8)->bool{b==b'_'||b.is_ascii_uppercase()}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Kind{Scope,Device,Processor,ThermalZone,PowerResource,Name,Method,OperationRegion,Mutex,Event,Alias,Field}
impl Kind{pub fn label(self)->&'static str{match self{
    Self::Scope=>"Scope",Self::Device=>"Device",Self::Processor=>"Processor",Self::ThermalZone=>"ThermalZone",
    Self::PowerResource=>"PowerResource",Self::Name=>"Name",Self::Method=>"Method",
    Self::OperationRegion=>"OperationRegion",Self::Mutex=>"Mutex",Self::Event=>"Event",Self::Alias=>"Alias",Self::Field=>"Field",
}}}
#[derive(Clone,Copy)]
pub struct Object<'a>{
    pub path:Path,pub kind:Kind,pub args:u8,pub table:u64,
    pub ambiguous:bool,pub static_data:Option<&'a [u8]>,
    definition_scope:Path,
}
#[derive(Default,Clone,Copy,Debug)]
pub struct Report{
    pub tables:u32,pub partial_tables:u32,pub errors:u32,pub dynamic_terms:u32,
    pub skipped_fields:u32,pub externals:u32,pub duplicates:u32,pub terms:u32,pub limited:bool,
}
pub struct Namespace<'a>{
    pub objects:Vec<Object<'a>>,pub report:Report,
    // First root-level parse stop: table address, table-relative byte, opcode, error.
    pub root_failure:Option<(u64,usize,u8,Error)>,
}
impl<'a> Namespace<'a>{
    pub const fn new()->Self{Self{objects:Vec::new(),root_failure:None,report:Report{
        tables:0,partial_tables:0,errors:0,dynamic_terms:0,skipped_fields:0,externals:0,duplicates:0,terms:0,limited:false,
    }}}
    fn get(&self,p:Path)->Option<&Object<'a>>{self.objects.iter().find(|o|o.path==p)}
    fn resolve(&self,n:NameRef)->Option<&Object<'a>>{
        if let Some(o)=self.get(n.path){return Some(o);}
        if !n.search{return None;}
        let seg=n.path.leaf()?;let mut parent=n.path.parent();
        while parent.len>0{
            parent=parent.parent();
            let mut p=parent;p.push(seg).ok()?;
            if let Some(o)=self.get(p){return Some(o);}
        }
        None
    }
    fn insert(&mut self,path:Path,kind:Kind,args:u8,table:u64,data:Option<&'a [u8]>,definition_scope:Path)->Result<()>{
        let new=Object{path,kind,args,table,ambiguous:false,static_data:data,definition_scope};
        if let Some(old)=self.objects.iter_mut().find(|o|o.path==path){
            if kind==Kind::Scope{return Ok(());} // reopening namespace
            if old.kind==Kind::Scope{*old=new;return Ok(());}
            old.ambiguous=true;self.report.duplicates+=1;return Ok(());
        }
        if self.objects.len()>=MAX_OBJECTS{self.report.limited=true;return Err(Error::Limit);}
        self.objects.try_reserve(1).map_err(|_|Error::Limit)?;
        self.objects.push(new);Ok(())
    }
    pub fn load_table(&mut self,raw:&'a [u8],address:u64)->core::result::Result<(),AcpiError>{
        let h=parse_sdt_header(raw)?;
        if &h.signature!=b"DSDT"&&&h.signature!=b"SSDT"{return Err(AcpiError::BadSignature);}
        self.report.tables+=1;
        let before=self.report.errors;
        if self.list(&raw[36..h.length as usize],Path::root(),address,0).is_err(){self.report.errors+=1;}
        if self.report.errors!=before{self.report.partial_tables+=1;}
        Ok(())
    }
    fn nested(&mut self,b:&'a [u8],scope:Path,table:u64,depth:usize){
        // The enclosing package length is already checked; a bad term can
        // invalidate its own scope without treating payload bytes as opcodes.
        if self.list(b,scope,table,depth).is_err(){self.report.errors+=1;}
    }
    // Structural TermArg consumption, never evaluation or register access.
    // Unknown names may invoke methods with arguments, so stop rather than guess.
    fn term_arg(&self,r:&mut Reader<'a>,scope:Path,depth:usize)->Result<()>{
        if depth>=8{return Err(Error::Limit);}
        match r.peek()?{
            0|1|0xff|0x0a|0x0b|0x0c|0x0e|0x0d|0x11|0x12|0x13=>{r.data(scope)?;},
            0x72|0x74|0x77|0x79|0x7a|0x7b|0x7c|0x7d|0x7e|0x7f=>{
                r.byte()?;self.term_arg(r,scope,depth+1)?;self.term_arg(r,scope,depth+1)?;
                if r.peek()?==0{r.byte()?;}else{self.data_name(r,scope)?;}
            },
            _=>self.data_name(r,scope)?,
        }
        Ok(())
    }
    fn data_name(&self,r:&mut Reader<'a>,scope:Path)->Result<()>{
        let n=r.name(scope)?;
        let mut o=self.resolve(n).ok_or(Error::NotFound)?;
        for _ in 0..8{
            if o.ambiguous{return Err(Error::Ambiguous);}
            match o.kind{
                Kind::Name|Kind::Field=>return Ok(()),
                Kind::Alias=>{
                    let mut a=Reader::new(o.static_data.ok_or(Error::Unsupported)?);
                    let n=a.name(o.definition_scope)?;
                    if a.left()!=0{return Err(Error::Malformed);}
                    o=self.resolve(n).ok_or(Error::NotFound)?;
                },
                _=>return Err(Error::Unsupported),
            }
        }
        Err(Error::Limit)
    }
    fn create_field(&mut self,r:&mut Reader<'a>,scope:Path,table:u64,args:usize)->Result<()>{
        for _ in 0..args{self.term_arg(r,scope,0)?;}
        let p=r.name(scope)?.path;
        self.insert(p,Kind::Field,0,table,None,scope)
    }
    // FieldList declarations supply namespace types for subsequent structural
    // parsing, not register mappings. Commit names only after the entire list
    // is parsed; never interpret field widths as byte-sized package spans.
    fn field_list(&mut self,bytes:&'a [u8],kind:u8,scope:Path,table:u64)->Result<()>{
        let mut r=Reader::new(bytes);
        r.name(scope)?;
        if kind!=0x81{r.name(scope)?;}
        if kind==0x87{self.term_arg(&mut r,scope,0)?;}
        r.byte()?; // FieldFlags
        let mut names=Vec::new();
        while r.left()!=0{
            match r.peek()?{
                0=>{r.byte()?;r.pkg_length()?;},
                1=>{r.take(3)?;},
                2=>{
                    r.byte()?;
                    if r.peek()?==0x11{r.byte()?;r.package()?;}
                    else{r.name(scope)?;}
                },
                3=>{r.take(4)?;},
                b if is_lead(b)=>{
                    let path=r.name(scope)?.path;
                    r.pkg_length()?;
                    if names.len()>=MAX_OBJECTS{return Err(Error::Limit);}
                    names.try_reserve(1).map_err(|_|Error::Limit)?;
                    names.push(path);
                },
                _=>return Err(Error::Unsupported),
            }
        }
        for path in names{self.insert(path,Kind::Field,0,table,None,scope)?;}
        Ok(())
    }
    fn list(&mut self,b:&'a [u8],scope:Path,table:u64,depth:usize)->Result<()>{
        if depth>=MAX_DEPTH{self.report.limited=true;return Err(Error::Limit);}
        let mut r=Reader::new(b);
        while r.left()!=0{
            if self.report.terms>=MAX_TERMS{self.report.limited=true;return Err(Error::Limit);}
            self.report.terms+=1;
            let start=r.pos;
            let opcode=r.byte()?;
            let term_result=(||->Result<()>{
            match opcode{
                0x08=>{let p=r.name(scope)?.path;let data=r.data(scope)?;self.insert(p,Kind::Name,0,table,Some(data),scope)?;},
                0x06=>{let start=r.pos;r.name(scope)?;let source=&r.bytes[start..r.pos];let p=r.name(scope)?.path;self.insert(p,Kind::Alias,0,table,Some(source),scope)?;},
                0x10=>{
                    let mut p=Reader::new(r.package()?);
                    let n=p.name(scope)?;let path=self.resolve(n).map(|o|o.path).unwrap_or(n.path);
                    self.insert(path,Kind::Scope,0,table,None,scope)?;
                    self.nested(&p.bytes[p.pos..],path,table,depth+1);
                },
                0x14=>{
                    let mut p=Reader::new(r.package()?);let path=p.name(scope)?.path;let args=p.byte()?&7;
                    let mut ret=None;
                    if args==0 && p.peek().ok()==Some(0xa4){
                        p.byte()?;
                        if let Ok(data)=p.data(path){if p.left()==0{ret=Some(data);}}
                    }
                    self.insert(path,Kind::Method,args,table,ret,scope)?;
                },
                0x15=>{r.name(scope)?;r.take(2)?;self.report.externals+=1;},
                0xa0|0xa1|0xa2=>{r.package()?;self.report.dynamic_terms+=1;},
                0xa3=>{},
                0x8a|0x8b|0x8c|0x8d|0x8f=>self.create_field(&mut r,scope,table,2)?,
                0x5b=>match r.byte()?{
                    op@ (0x82|0x83|0x84|0x85)=>{
                        let mut p=Reader::new(r.package()?);let path=p.name(scope)?.path;
                        let kind=match op{0x82=>Kind::Device,0x83=>{p.take(6)?;Kind::Processor},
                            0x84=>{p.take(3)?;Kind::PowerResource},_=>Kind::ThermalZone};
                        self.insert(path,kind,0,table,None,scope)?;
                        self.nested(&p.bytes[p.pos..],path,table,depth+1);
                    },
                    0x80=>{
                        let path=r.name(scope)?.path;r.byte()?; // RegionSpace
                        for _ in 0..2{self.term_arg(&mut r,scope,0)?;}
                        self.insert(path,Kind::OperationRegion,0,table,None,scope)?;
                    },
                    0x13=>self.create_field(&mut r,scope,table,3)?,
                    op@(0x81|0x86|0x87)=>{
                        let bytes=r.package()?;
                        self.report.skipped_fields+=1;
                        if self.field_list(bytes,op,scope,table).is_err(){self.report.errors+=1;}
                    },
                    0x01=>{let p=r.name(scope)?.path;r.byte()?;self.insert(p,Kind::Mutex,0,table,None,scope)?;},
                    0x02=>{let p=r.name(scope)?.path;self.insert(p,Kind::Event,0,table,None,scope)?;},
                    _=>return Err(Error::Unsupported),
                },
                _=>return Err(Error::Unsupported),
            }
            Ok(())
            })();
            if let Err(error)=term_result{
                if depth==0 && self.root_failure.is_none(){
                    self.root_failure=Some((table,start+36,opcode,error));
                }
                return Err(error);
            }
        }
        Ok(())
    }
    /// Resolve only the root sleep object, with no AML execution.
    pub fn s5_types(&self)->Result<(u8,u8)>{
        let mut path=Path::root();path.push(*b"_S5_")?;
        let obj=self.get(path).ok_or(Error::NotFound)?;
        if !matches!(obj.kind,Kind::Name|Kind::Method|Kind::Alias){return Err(Error::Unsupported);}
        let Value::Package(values)=self.constant(obj)? else{return Err(Error::Malformed);};
        let [Value::Integer(a),Value::Integer(b),..]=values.as_slice() else{return Err(Error::Malformed);};
        if *a>7||*b>7{return Err(Error::Malformed);}
        Ok((*a as u8,*b as u8))
    }
    // Literal-only data evaluation, including a zero-argument method whose
    // body is exactly Return(literal or a static Name). No method invocation.
    pub fn constant(&self,obj:&Object<'a>)->Result<Value>{
        let mut budget=MAX_VALUES;
        self.object_value(obj,0,&mut budget)
    }
    fn object_value(&self,obj:&Object<'a>,depth:usize,budget:&mut usize)->Result<Value>{
        if obj.ambiguous{return Err(Error::Ambiguous);}
        if depth>=8{return Err(Error::Limit);}
        let scope=if obj.kind==Kind::Method{obj.path}else{obj.definition_scope};
        let mut r=Reader::new(obj.static_data.ok_or(Error::Unsupported)?);
        if obj.kind==Kind::Alias{
            let n=r.name(scope)?;
            if r.left()!=0{return Err(Error::Malformed);}
            let target=self.resolve(n).ok_or(Error::NotFound)?;
            if !matches!(target.kind,Kind::Name|Kind::Alias){return Err(Error::Unsupported);}
            return self.object_value(target,depth+1,budget);
        }
        let value=self.value(&mut r,scope,depth,budget)?;
        if r.left()!=0{return Err(Error::Malformed);}
        Ok(value)
    }
    fn value(&self,r:&mut Reader<'a>,scope:Path,depth:usize,budget:&mut usize)->Result<Value>{
        if depth>=8||*budget==0{return Err(Error::Limit);}*budget-=1;
        match r.peek()?{
            0|1|0xff|0x0a|0x0b|0x0c|0x0e=>Ok(Value::Integer(r.integer()?)),
            0x0d=>{
                let b=r.string()?;if b.len()>MAX_BUFFER{return Err(Error::Limit);}
                let mut v=Vec::new();v.try_reserve_exact(b.len()).map_err(|_|Error::Limit)?;v.extend_from_slice(b);Ok(Value::String(v))
            },
            0x11=>{
                r.byte()?;let mut p=Reader::new(r.package()?);let size=p.integer()?;
                if size>MAX_BUFFER as u64 || p.left()>size as usize{return Err(Error::Limit);}
                let mut v=Vec::new();v.try_reserve_exact(size as usize).map_err(|_|Error::Limit)?;
                v.extend_from_slice(&p.bytes[p.pos..]);v.resize(size as usize,0);Ok(Value::Buffer(v))
            },
            0x12|0x13=>{
                let op=r.byte()?;let mut p=Reader::new(r.package()?);
                let count=if op==0x12{p.byte()? as u64}else{
                    let Value::Integer(n)=self.value(&mut p,scope,depth+1,budget)? else{return Err(Error::Malformed);};n
                };
                if count>*budget as u64{return Err(Error::Limit);}
                let count=count as usize;
                let mut v=Vec::new();v.try_reserve_exact(count).map_err(|_|Error::Limit)?;
                for _ in 0..count{
                    if p.left()==0{
                        *budget=(*budget).checked_sub(1).ok_or(Error::Limit)?;
                        v.push(Value::Uninitialized);
                    }else{v.push(self.value(&mut p,scope,depth+1,budget)?);}
                }
                if p.left()!=0{return Err(Error::Malformed);}Ok(Value::Package(v))
            },
            b if is_lead(b)||matches!(b,b'\\'|b'^'|0x2e|0x2f)=>{
                let n=r.name(scope)?;let obj=self.resolve(n).ok_or(Error::NotFound)?;
                if !matches!(obj.kind,Kind::Name|Kind::Alias){return Err(Error::Unsupported);}
                self.object_value(obj,depth+1,budget)
            },
            _=>Err(Error::Unsupported),
        }
    }
}
#[derive(Debug,PartialEq,Eq)]
pub enum Value{Integer(u64),String(Vec<u8>),Buffer(Vec<u8>),Package(Vec<Value>),Uninitialized}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct CState{pub register:Gas,pub kind:u8,pub latency_us:u16,pub power_mw:u32}
pub fn decode_cst(v:&Value)->Result<Vec<CState>>{
    let Value::Package(entries)=v else{return Err(Error::Malformed);};
    let Some(Value::Integer(count))=entries.first() else{return Err(Error::Malformed);};
    if *count==0 || *count>32 || *count as usize+1!=entries.len(){return Err(Error::Malformed);}
    let mut out=Vec::new();out.try_reserve_exact(*count as usize).map_err(|_|Error::Limit)?;
    for item in &entries[1..]{
        let Value::Package(fields)=item else{return Err(Error::Malformed);};
        let [Value::Buffer(reg),Value::Integer(kind),Value::Integer(lat),Value::Integer(power)]=fields.as_slice() else{return Err(Error::Malformed);};
        // Single Generic Register resource descriptor + EndTag. Optional
        // nonzero descriptor checksum must validate. Never access its GAS.
        if reg.len()!=17 || reg[..3]!=[0x82,12,0] || reg[15]!=0x79 ||
            (reg[16]!=0 && reg.iter().fold(0u8,|a,v|a.wrapping_add(*v))!=0) ||
            !(1..=3).contains(kind)||*lat>u16::MAX as u64||*power>u32::MAX as u64{return Err(Error::Malformed);}
        out.push(CState{register:Gas::parse(&reg[3..15]).map_err(|_|Error::Malformed)?,
            kind:*kind as u8,latency_us:*lat as u16,power_mw:*power as u32});
    }
    Ok(out)
}

#[cfg(test)]
mod tests{
    use super::*;
    use alloc::{vec,vec::Vec};
    fn table(aml:&[u8])->Vec<u8>{
        let mut b=vec![0;36];b[..4].copy_from_slice(b"DSDT");b[4..8].copy_from_slice(&((36+aml.len()) as u32).to_le_bytes());
        b.extend_from_slice(aml);b[9]=0u8.wrapping_sub(b.iter().fold(0u8,|a,v|a.wrapping_add(*v)));b
    }
    #[test]fn aml_scope_method_constant_and_no_execution(){
        // Scope(\_SB_) { Device(CPU0) { Name(VAL0, 42)
        // Method(_UID,0){Return(VAL0)} Method(_INI,0){Store(...)} } }
        let mut dev=vec![0x5b,0x82,0];dev.extend_from_slice(b"CPU0");
        dev.extend_from_slice(&[0x08,b'V',b'A',b'L',b'0',0x0a,42]);
        dev.extend_from_slice(&[0x14,11,b'_',b'U',b'I',b'D',0,0xa4,b'V',b'A',b'L',b'0']);
        dev.extend_from_slice(&[0x14,7,b'_',b'I',b'N',b'I',0,0x70]);dev[2]=(dev.len()-2) as u8;
        let mut a=vec![0x10,0,b'\\',b'_',b'S',b'B',b'_'];a.extend_from_slice(&dev);a[1]=(a.len()-1) as u8;
        let b=table(&a);let mut ns=Namespace::new();ns.load_table(&b,0x1234).unwrap();
        let uid=ns.objects.iter().find(|o|o.path.leaf()==Some(*b"_UID")).unwrap();
        assert_eq!(alloc::format!("{}",uid.path),"\\_SB_.CPU0._UID");
        assert_eq!(ns.constant(uid),Ok(Value::Integer(42)));
        let ini=ns.objects.iter().find(|o|o.path.leaf()==Some(*b"_INI")).unwrap();assert_eq!(ns.constant(ini),Err(Error::Unsupported));
        assert_eq!(ns.report.partial_tables,0);
    }
    #[test]fn aml_unknown_terms_stop_scope_no_signature_scanning(){
        let b=table(&[0xfe,0x08,b'F',b'A',b'K',b'E',1]);
        let mut ns=Namespace::new();ns.load_table(&b,1).unwrap();
        assert_eq!(ns.report.partial_tables,1);assert!(ns.objects.is_empty());
        assert_eq!(ns.root_failure,Some((1,36,0xfe,Error::Unsupported)));
    }
    #[test]fn aml_multibyte_pkg_length_and_truncation(){
        let mut b=vec![0x41,0x04];b.resize(65,0); // length 65 includes both lead bytes
        let mut r=Reader::new(&b);assert_eq!(r.package().unwrap().len(),63);assert_eq!(r.left(),0);
        let mut r=Reader::new(&b[..64]);assert!(r.package().is_err());
        assert!(Reader::new(&[0x50,0]).package().is_err());
    }
    #[test]fn s5_alias_varpackage_with_implicit_reserved_entries(){
        let b=table(&[0x08,b'S',b'L',b'P',b'5',0x13,6,0x0a,4,0x0a,5,0,
                 0x06,b'S',b'L',b'P',b'5',b'_',b'S',b'5',b'_']);
        let mut ns=Namespace::new();ns.load_table(&b,1).unwrap();
        assert_eq!(ns.s5_types(),Ok((5,0)));assert_eq!(ns.report.partial_tables,0);
    }
    #[test]fn s5_after_static_create_field_and_region_expression(){
        let b=table(&[
            0x08,b'B',b'U',b'F',b'0',0x11,3,1,0,
            0x8c,b'B',b'U',b'F',b'0',0,b'F',b'L',b'D',b'0',
            0x5b,0x80,b'R',b'E',b'G',b'0',1,0x72,0x0b,0,4,0x0a,4,0,0x0a,2,
            0x08,b'_',b'S',b'5',b'_',0x12,5,4,0x0a,5,0]);
        let mut ns=Namespace::new();ns.load_table(&b,1).unwrap();
        assert_eq!(ns.s5_types(),Ok((5,0)));assert_eq!(ns.report.partial_tables,0);
    }
    #[test]fn s5_after_region_using_declared_field(){
        // Field(REG0){ FLD0,8 } then OperationRegion(REG1,SystemIO,FLD0,2).
        let b=table(&[0x5b,0x80,b'R',b'E',b'G',b'0',1,0x0b,0,4,0x0a,2,
            0x5b,0x81,11,b'R',b'E',b'G',b'0',0,b'F',b'L',b'D',b'0',8,
            0x5b,0x80,b'R',b'E',b'G',b'1',1,b'F',b'L',b'D',b'0',0x0a,2,
            0x08,b'_',b'S',b'5',b'_',0x12,5,2,0x0a,5,0]);
        let mut ns=Namespace::new();ns.load_table(&b,1).unwrap();
        assert_eq!(ns.s5_types(),Ok((5,0)));assert_eq!(ns.report.partial_tables,0);
    }
    #[test]fn s5_rejects_ambiguous_missing_and_out_of_range(){
        let a=[0x08,b'_',b'S',b'5',b'_',0x12,5,2,0x0a,5,0];
        let b=table(&a);let mut ns=Namespace::new();ns.load_table(&b,1).unwrap();
        assert_eq!(ns.s5_types(),Ok((5,0)));
        ns.load_table(&b,2).unwrap();assert_eq!(ns.s5_types(),Err(Error::Ambiguous));
        for value in [8,255]{
            let mut a=a;a[9]=value;let b=table(&a);let mut ns=Namespace::new();
            ns.load_table(&b,1).unwrap();assert_eq!(ns.s5_types(),Err(Error::Malformed));
        }
        let b=table(&[0x08,b'_',b'S',b'5',b'_',0x12,3,2,1]);
        let mut ns=Namespace::new();ns.load_table(&b,3).unwrap();assert_eq!(ns.s5_types(),Err(Error::Malformed));
    }
    #[test]fn aml_cst_requires_real_resource_descriptor(){
        let mut b=vec![0x82,12,0,0x7f,1,2,0];b.extend_from_slice(&0u64.to_le_bytes());b.extend_from_slice(&[0x79,0]);
        let v=Value::Package(vec![Value::Integer(1),Value::Package(vec![Value::Buffer(b),Value::Integer(1),Value::Integer(1),Value::Integer(100)])]);
        let s=decode_cst(&v).unwrap();assert_eq!(s[0].kind,1);assert_eq!(s[0].register.space,0x7f);
        assert!(decode_cst(&Value::Package(vec![Value::Integer(2)])).is_err());
    }
}
