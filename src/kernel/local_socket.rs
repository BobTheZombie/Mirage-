//! Bounded same-euid AF_UNIX abstract stream endpoints. No networkd, raw
//! process pointers, pathname inode emulation, or device-capability export.
//! Data and descriptor lifetime are owned by the kernel open-file table.
use super::*;

const LOCAL_BIT:u64=1<<63;
const CAPACITY:usize=16;
const BACKLOG:usize=4;
const ADDRESS:usize=108;
pub(super) const fn is_local(h:SocketHandle)->bool{h.raw()&LOCAL_BIT!=0}
#[derive(Clone,Copy)]
struct Rights { description:FileDescriptionId, before:usize }
#[derive(Clone,Copy)]
struct Endpoint {
    handle:SocketHandle, uid:u32, address:[u8;ADDRESS], name_len:usize,
    backlog:usize, pending:[Option<SocketHandle>;BACKLOG],
    connected:bool, peer:Option<SocketHandle>,
    incoming:Option<PipeId>, outgoing:Option<PipeId>,
    rights:Option<Rights>,
}
impl Endpoint{
    fn new(handle:SocketHandle,uid:u32)->Self{
        Self{handle,uid,address:[0;ADDRESS],name_len:0,backlog:0,pending:[None;BACKLOG],
            connected:false,peer:None,incoming:None,outgoing:None,rights:None}
    }
}
pub(super) struct LocalSockets { entries:[Option<Endpoint>;CAPACITY] }
impl LocalSockets{
    pub(super) const fn new()->Self{Self{entries:[None;CAPACITY]}}
    fn index(&self,h:SocketHandle)->KernelResult<usize>{
        self.entries.iter().position(|e|e.is_some_and(|e|e.handle.raw()==h.raw()))
            .ok_or(KernelError::InvalidArgument)
    }
    fn get(&self,h:SocketHandle)->KernelResult<Endpoint>{Ok(self.entries[self.index(h)?].unwrap())}
    fn get_mut(&mut self,h:SocketHandle)->KernelResult<&mut Endpoint>{
        let i=self.index(h)?;Ok(self.entries[i].as_mut().unwrap())
    }
    fn insert(&mut self,e:Endpoint)->KernelResult<()>{
        let slot=self.entries.iter_mut().find(|e|e.is_none()).ok_or(KernelError::FileTableFull)?;
        *slot=Some(e);Ok(())
    }
}
fn abstract_name(ctx:SyscallContext)->KernelResult<([u8;ADDRESS],usize)>{
    let len=usize::try_from(ctx.arg(2)).map_err(|_|KernelError::InvalidArgument)?;
    if !(4..=2+ADDRESS).contains(&len){return Err(KernelError::InvalidArgument);}
    let raw=user_slice(ctx.arg(1),len)?;
    if raw[..2]!=1u16.to_ne_bytes() || raw[2]!=0{return Err(KernelError::Filesystem(VfsError::Unsupported));}
    let mut name=[0;ADDRESS];name[..len-2].copy_from_slice(&raw[2..]);Ok((name,len-2))
}
#[repr(C)]
#[derive(Clone,Copy)]
struct Msg { name:u64, name_len:u32, pad:u32, iov:u64, iov_len:u64, control:u64, control_len:u64, flags:i32, pad2:u32 }
#[repr(C)]
#[derive(Clone,Copy)]
struct Iov { base:u64, len:u64 }
#[repr(C)]
#[derive(Clone,Copy)]
struct Control { len:u64, level:i32, kind:i32, fd:i32, pad:u32 }
impl<const P:usize,const M:usize> Kernel<P,M>{
    fn local_allocate(&mut self,uid:u32)->KernelResult<SocketHandle>{
        let h=SocketHandle::new(self.allocate_socket_handle()?.raw()|LOCAL_BIT);
        self.local_sockets.insert(Endpoint::new(h,uid))?;Ok(h)
    }
    fn local_install(&mut self,pid:ProcessId,h:SocketHandle,flags:u64)->KernelResult<u64>{
        let description=self.open_files.insert_object(DescriptorObject::Socket(h)).map_err(map_file_table_error)?;
        if let Err(e)=self.open_files.set_status_flags(description,(flags& O_NONBLOCK_RAW) as u32|2){
            let _=self.open_files.close(description);return Err(map_file_table_error(e));
        }
        let r=match self.process_files_mut(pid){
            Ok(files)=>files.open(description,descriptor_flags_from_raw(flags)),
            Err(e)=>{let _=self.open_files.close(description);return Err(e);}
        };
        match r{
            Ok(fd)=>Ok(fd as u64),
            Err(e)=>{let _=self.open_files.close(description);Err(map_process_file_table_error(e))}
        }
    }
    pub(super) fn local_socket(&mut self,ctx:SyscallContext)->KernelResult<u64>{
        let flags=ctx.arg(1);
        if flags& !(1|O_CLOEXEC_RAW|O_NONBLOCK_RAW)!=0 || flags&1==0 || ctx.arg(2)!=0{
            return Err(KernelError::Filesystem(VfsError::Unsupported));
        }
        let uid=self.process_credentials(ctx.caller)?.euid as u32;
        let h=self.local_allocate(uid)?;
        match self.local_install(ctx.caller,h,flags){
            Ok(fd)=>Ok(fd),Err(e)=>{self.local_close(h)?;Err(e)}
        }
    }
    pub(super) fn local_socketpair(&mut self,ctx:SyscallContext)->KernelResult<u64>{
        let flags=ctx.arg(1);
        if flags& !(1|O_CLOEXEC_RAW|O_NONBLOCK_RAW)!=0 || flags&1==0 || ctx.arg(2)!=0{
            return Err(KernelError::Filesystem(VfsError::Unsupported));
        }
        let out=user_slice_mut_typed::<i32>(ctx.arg(4),2)?;
        let uid=self.process_credentials(ctx.caller)?.euid as u32;
        let a=self.local_allocate(uid)?;
        let b=match self.local_allocate(uid){Ok(h)=>h,Err(e)=>{self.local_close(a)?;return Err(e);}};
        if let Err(e)=self.local_link(a,b){self.local_close(a)?;self.local_close(b)?;return Err(e);}
        let fa=match self.local_install(ctx.caller,a,flags){
            Ok(fd)=>fd,Err(e)=>{self.local_close(a)?;self.local_close(b)?;return Err(e);}
        };
        let fb=match self.local_install(ctx.caller,b,flags){
            Ok(fd)=>fd,Err(e)=>{
                let desc=self.process_files_mut(ctx.caller)?.close(fa as usize).map_err(map_process_file_table_error)?;
                self.close_open_description(desc.description())?;
                self.local_close(b)?;return Err(e);
            }
        };
        out[0]=fa as i32;out[1]=fb as i32;Ok(0)
    }
    fn local_link(&mut self,client:SocketHandle,server:SocketHandle)->KernelResult<()>{
        let a=self.allocate_pipe()?;
        let b=match self.allocate_pipe(){Ok(p)=>p,Err(e)=>{self.pipes[a.raw()]=None;return Err(e);}};
        let endpoint=self.local_sockets.get_mut(client)?;
        endpoint.connected=true;endpoint.peer=Some(server);endpoint.incoming=Some(a);endpoint.outgoing=Some(b);
        let endpoint=self.local_sockets.get_mut(server)?;
        endpoint.connected=true;endpoint.peer=Some(client);endpoint.incoming=Some(b);endpoint.outgoing=Some(a);
        Ok(())
    }
    pub(super) fn local_bind(&mut self,ctx:SyscallContext,h:SocketHandle)->KernelResult<u64>{
        let (address,len)=abstract_name(ctx)?;
        let e=self.local_sockets.get(h)?;
        if e.name_len!=0||e.connected{return Err(KernelError::InvalidArgument);}
        if self.local_sockets.entries.iter().flatten().any(|v|v.uid==e.uid && v.name_len==len && v.address==address){
            return Err(KernelError::Filesystem(VfsError::AlreadyExists));
        }
        let e=self.local_sockets.get_mut(h)?;e.address=address;e.name_len=len;Ok(0)
    }
    pub(super) fn local_listen(&mut self,ctx:SyscallContext,h:SocketHandle)->KernelResult<u64>{
        let n=i32::try_from(ctx.arg(1)).map_err(|_|KernelError::InvalidArgument)?;
        if n<0{return Err(KernelError::InvalidArgument);}
        let e=self.local_sockets.get_mut(h)?;
        if e.name_len==0||e.connected{return Err(KernelError::InvalidArgument);}
        e.backlog=(n as usize).max(1).min(BACKLOG);Ok(0)
    }
    pub(super) fn local_connect(&mut self,ctx:SyscallContext,h:SocketHandle)->KernelResult<u64>{
        let (name,len)=abstract_name(ctx)?;
        let e=self.local_sockets.get(h)?;
        if e.connected||e.name_len!=0||self.process_credentials(ctx.caller)?.euid as u32!=e.uid{
            return Err(KernelError::InvalidArgument);
        }
        let listener=self.local_sockets.entries.iter().flatten().find(|v|
            v.uid==e.uid&&v.backlog>0&&v.name_len==len&&v.address==name)
            .copied().ok_or(KernelError::Filesystem(VfsError::NotFound))?;
        let slot=listener.pending.iter().position(|v|v.is_none())
            .filter(|i|*i<listener.backlog).ok_or(KernelError::MessageQueueEmpty)?;
        let server=self.local_allocate(e.uid)?;
        if let Err(error)=self.local_link(h,server){self.local_close(server)?;return Err(error);}
        self.local_sockets.get_mut(listener.handle)?.pending[slot]=Some(server);Ok(0)
    }
    pub(super) fn local_accept(&mut self,ctx:SyscallContext,h:SocketHandle)->KernelResult<u64>{
        // Abstract clients are unnamed; reject sockaddr output until its
        // truncation/length contract is supported.
        if ctx.arg(1)!=0||ctx.arg(2)!=0{return Err(KernelError::Filesystem(VfsError::Unsupported));}
        let e=self.local_sockets.get(h)?;
        if e.backlog==0{return Err(KernelError::InvalidArgument);}
        let server=e.pending[0].ok_or(KernelError::MessageQueueEmpty)?;
        let fd=self.local_install(ctx.caller,server,0)?;
        let e=self.local_sockets.get_mut(h)?;
        e.pending.rotate_left(1);e.pending[BACKLOG-1]=None;Ok(fd)
    }
    pub(super) fn local_close(&mut self,h:SocketHandle)->KernelResult<()>{
        let Ok(i)=self.local_sockets.index(h) else{return Ok(());};
        let e=self.local_sockets.entries[i].take().unwrap();
        if let Some(peer)=e.peer{
            if let Ok(p)=self.local_sockets.get_mut(peer){p.peer=None;}
        }
        if let Some(p)=e.incoming{self.release_pipe_endpoint(PipeEndpoint::new(p,PipeDirection::Read));}
        if let Some(p)=e.outgoing{self.release_pipe_endpoint(PipeEndpoint::new(p,PipeDirection::Write));}
        let mut result=Ok(());
        if let Some(rights)=e.rights{result=self.close_open_description(rights.description);}
        for pending in e.pending.iter().flatten(){
            if let Err(error)=self.local_close(*pending){result=Err(error);}
        }
        result
    }
    pub(super) fn local_poll(&self,h:SocketHandle,events:i16)->i16{
        let Ok(e)=self.local_sockets.get(h)else{return POLLNVAL;};
        if e.backlog>0{return if e.pending[0].is_some(){events&POLLIN}else{0};}
        if !e.connected{return POLLERR;}
        let a=e.incoming.and_then(|p|self.pipes[p.raw()].as_ref());
        let b=e.outgoing.and_then(|p|self.pipes[p.raw()].as_ref());
        let mut out=0;
        if a.is_some_and(|p|p.len>0||p.writers==0){out|=events&POLLIN;}
        if e.peer.is_none(){out|=POLLHUP;}
        if b.is_some_and(|p|p.readers>0&&p.len<PIPE_BUFFER_BYTES){out|=events&POLLOUT;}
        out
    }
    fn local_read_limit(&self,h:SocketHandle,len:usize)->KernelResult<(PipeId,usize,Option<Rights>)>{
        let e=self.local_sockets.get(h)?;
        let id=e.incoming.ok_or(KernelError::InvalidArgument)?;
        let p=self.pipes[id.raw()].as_ref().ok_or(KernelError::InvalidArgument)?;
        if len!=0&&p.len==0&&p.writers!=0{return Err(KernelError::MessageQueueEmpty);}
        let n=len.min(p.len);
        Ok((id,n,e.rights.filter(|r|r.before<n)))
    }
    fn local_read_bytes(&mut self,h:SocketHandle,id:PipeId,out:&mut [u8],n:usize)->KernelResult<()>{
        self.pipes[id.raw()].as_mut().ok_or(KernelError::InvalidArgument)?.read(&mut out[..n]);
        let e=self.local_sockets.get_mut(h)?;
        if let Some(r)=e.rights.as_mut(){
            if r.before<n{e.rights=None;}else{r.before-=n;}
        }
        Ok(())
    }
    pub(super) fn local_read(&mut self,h:SocketHandle,out:&mut [u8])->KernelResult<u64>{
        let (id,n,rights)=self.local_read_limit(h,out.len())?;
        self.local_read_bytes(h,id,out,n)?;
        // POSIX read consumes ancillary data without installing a descriptor.
        if let Some(r)=rights{self.close_open_description(r.description)?;}
        Ok(n as u64)
    }
    pub(super) fn local_write(&mut self,ctx:SyscallContext,h:SocketHandle,data:&[u8])->KernelResult<u64>{
        let e=self.local_sockets.get(h)?;
        let p=e.outgoing.ok_or(KernelError::InvalidArgument)?;
        let pipe=self.pipes[p.raw()].as_mut().ok_or(KernelError::InvalidArgument)?;
        if data.is_empty(){return Ok(0);}
        if pipe.readers==0{let _=self.queue_signal(ctx.caller,13);return Err(KernelError::BrokenPipe);}
        if pipe.len==PIPE_BUFFER_BYTES{return Err(KernelError::MessageQueueEmpty);}
        Ok(pipe.write(data) as u64)
    }
    fn local_message(&self,ctx:SyscallContext)->KernelResult<(Msg,Iov)>{
        validate_user_access(ctx.arg(1),core::mem::size_of::<Msg>(),false)?;
        let m=read_user_value::<Msg>(ctx.arg(1))?;
        if m.name!=0||m.name_len!=0||m.iov_len!=1||m.control_len>24{
            return Err(KernelError::Filesystem(VfsError::Unsupported));
        }
        validate_user_access(m.iov,core::mem::size_of::<Iov>(),false)?;
        let i=read_user_value::<Iov>(m.iov)?;
        if i.len>isize::MAX as u64{return Err(KernelError::InvalidArgument);}
        Ok((m,i))
    }
    pub(super) fn local_sendmsg(&mut self,ctx:SyscallContext,h:SocketHandle)->KernelResult<u64>{
        // MSG_DONTWAIT and MSG_NOSIGNAL only; bounded, single iovec.
        if ctx.arg(2)& !(0x40|0x4000)!=0{return Err(KernelError::InvalidArgument);}
        let (m,i)=self.local_message(ctx)?;
        let data=user_slice(i.base,(i.len as usize).min(PIPE_BUFFER_BYTES))?;
        let e=self.local_sockets.get(h)?;
        let id=e.outgoing.ok_or(KernelError::InvalidArgument)?;
        let p=self.pipes[id.raw()].as_ref().ok_or(KernelError::InvalidArgument)?;
        if p.readers==0{
            if ctx.arg(2)&0x4000==0{let _=self.queue_signal(ctx.caller,13);}
            return Err(KernelError::BrokenPipe);
        }
        if m.control_len==0{
            if data.is_empty(){return Ok(0);}
            if p.len==PIPE_BUFFER_BYTES{return Err(KernelError::MessageQueueEmpty);}
            return Ok(self.pipes[id.raw()].as_mut().unwrap().write(data) as u64);
        }
        if data.is_empty()||m.control_len!=24{return Err(KernelError::InvalidArgument);}
        validate_user_access(m.control,core::mem::size_of::<Control>(),false)?;
        let c=read_user_value::<Control>(m.control)?;
        if c.len!=20||c.level!=1||c.kind!=1||c.fd<0{return Err(KernelError::InvalidArgument);}
        let peer=e.peer.ok_or(KernelError::BrokenPipe)?;
        let peer_e=self.local_sockets.get(peer)?;
        if e.uid!=peer_e.uid||e.uid!=self.process_credentials(ctx.caller)?.euid as u32{
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        if peer_e.rights.is_some()||p.len==PIPE_BUFFER_BYTES{return Err(KernelError::MessageQueueEmpty);}
        let before=p.len;
        let description=self.fd_description(ctx.caller,c.fd as usize)?;
        // Delegation of an already-open normal QFS file only. Do not export
        // device, socket, terminal, proc snapshot, or service capabilities.
        let DescriptorObject::Regular(file)=self.open_files.get_object(description).map_err(map_file_table_error)?
            else{return Err(KernelError::Filesystem(VfsError::PermissionDenied));};
        if fs::procfs::Node::from_inode(file.inode()).is_some() ||
            self.root_fs.fstat(&file).map_err(KernelError::Filesystem)?.kind!=InodeKind::RegularFile{
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        self.open_files.increment_ref_count(description).map_err(map_file_table_error)?;
        self.local_sockets.get_mut(peer)?.rights=Some(Rights{description,before});
        Ok(self.pipes[id.raw()].as_mut().unwrap().write(data) as u64)
    }
    pub(super) fn local_recvmsg(&mut self,ctx:SyscallContext,h:SocketHandle)->KernelResult<u64>{
        // MSG_DONTWAIT, MSG_CMSG_CLOEXEC. Peek would duplicate rights.
        if ctx.arg(2)& !(0x40|0x40000000)!=0{return Err(KernelError::InvalidArgument);}
        let (mut m,i)=self.local_message(ctx)?;
        validate_user_access(ctx.arg(1),core::mem::size_of::<Msg>(),true)?;
        let (id,n,rights)=self.local_read_limit(h,(i.len as usize).min(PIPE_BUFFER_BYTES))?;
        validate_user_access(i.base,n,true)?;
        if m.control_len!=0{
            validate_user_access(m.control,m.control_len as usize,true)?;
            if m.control%8!=0{return Err(KernelError::InvalidPointer);}
        }
        let overlaps=|a:u64,l:u64,b:u64,k:u64|l!=0&&k!=0 && a<b.saturating_add(k)&&b<a.saturating_add(l);
        if overlaps(ctx.arg(1),56,i.base,n as u64)||overlaps(ctx.arg(1),56,m.control,m.control_len)||
            overlaps(i.base,n as u64,m.control,m.control_len){return Err(KernelError::InvalidArgument);}
        // Obtain the actual contiguous user alias before installing a
        // descriptor; a cross-mapping iovec may fail even after page checks.
        let out=user_slice_mut(i.base,n)?;
        let mut retained=false;
        m.flags=0;
        if let Some(r)=rights{
            let uid=self.process_credentials(ctx.caller)?.euid as u32;
            if m.control_len>=24&&self.local_sockets.get(h)?.uid==uid{
                // The queued reference becomes the receiver's descriptor
                // reference (no extra increment, no reopen, same cursor).
                let flags=if ctx.arg(2)&0x40000000!=0{DescriptorFlags::CLOSE_ON_EXEC}else{DescriptorFlags::EMPTY};
                let fd=self.process_files_mut(ctx.caller)?.open(r.description,flags).map_err(map_process_file_table_error)?;
                let control=Control{len:20,level:1,kind:1,fd:fd as i32,pad:0};
                if let Err(e)=write_user_value(m.control,control){
                    let _=self.process_files_mut(ctx.caller)?.close(fd);return Err(e);
                }
                m.control_len=24;retained=true;
            }else{m.control_len=0;m.flags=8;} // MSG_CTRUNC
        }else{m.control_len=0;}
        // All user destinations were validated above; no references into
        // userspace are retained across scheduling or descriptor transfer.
        self.local_read_bytes(h,id,out,n)?;
        write_user_value(ctx.arg(1),m)?;
        if !retained{if let Some(r)=rights{self.close_open_description(r.description)?;}}
        Ok(n as u64)
    }
}
