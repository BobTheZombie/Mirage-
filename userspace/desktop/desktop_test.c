#define _POSIX_C_SOURCE 200809L
#include "wm.h"
#include "canvas.h"
#include "keys.h"
#include "apps.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <signal.h>
#include <sys/stat.h>
#include <unistd.h>
static Action pointer(Wm *s,int x,int y,unsigned buttons){
    return wm_pointer(s,x-s->px,y-s->py,buttons);
}
static Action click(Wm *s,int x,int y){
    (void)pointer(s,x,y,0);Action a=pointer(s,x,y,1);(void)pointer(s,x,y,0);return a;
}
static void test_windows(void){
    assert(wm_launcher_match("Wayland","WAY")&&wm_launcher_match("Terminal","min"));
    assert(!wm_launcher_match("Files","system")&&wm_launcher_match("Files",""));
    Wm s;wm_init(&s,1024,768);
    int a=wm_create(&s,APP_TERMINAL),b=wm_create(&s,APP_FILES);
    assert(a==0&&b==1&&s.focus==b);
    Rect r=s.windows[b].box;
    pointer(&s,r.x+20,r.y+12,0);pointer(&s,r.x+20,r.y+12,1);
    assert(s.capture==b);
    pointer(&s,r.x+60,r.y+42,1);pointer(&s,r.x+60,r.y+42,0);
    assert(s.windows[b].box.x==r.x+40&&s.windows[b].box.y==r.y+30);
    r=s.windows[b].box;pointer(&s,r.x+r.w-5,r.y+r.h-5,0);
    pointer(&s,r.x+r.w-5,r.y+r.h-5,1);assert(s.resize);
    pointer(&s,r.x+r.w-55,r.y+r.h-55,1);pointer(&s,r.x+r.w-55,r.y+r.h-55,0);
    assert(s.windows[b].box.w==r.w-50&&s.windows[b].box.h==r.h-50);
    r=s.windows[b].box;click(&s,r.x+r.w-75,r.y+12);
    assert(s.windows[b].minimized&&s.focus==a);
    Rect task=wm_task(&s,b);click(&s,task.x+5,task.y+5);
    assert(!s.windows[b].minimized&&s.focus==b);
    r=s.windows[b].box;click(&s,r.x+r.w-45,r.y+12);
    assert(s.windows[b].maximized&&s.windows[b].box.w==1024);
    r=s.windows[b].box;click(&s,r.x+r.w-45,r.y+12);
    assert(!s.windows[b].maximized&&s.windows[b].box.w<1024);
    wm_cycle(&s);assert(s.focus==a);wm_focus(&s,b);assert(s.focus==b);
    Rect client=wm_client(&s.windows[b]);
    Action ctx=pointer(&s,client.x+10,client.y+10,2);assert(ctx.type==ACT_CONTEXT&&ctx.slot==b);
    assert(pointer(&s,client.x+11,client.y+11,2).type==ACT_NONE);pointer(&s,client.x+11,client.y+11,0);
    assert(click(&s,client.x+4,client.y+4).type==ACT_CLIENT);
    r=s.windows[b].box;assert(click(&s,r.x+r.w-10,r.y+12).type==ACT_CLOSE);
    wm_close(&s,b);assert(!s.windows[b].used&&s.count==1&&s.focus==a);
    Rect button=wm_pin(&s,0);wm_resync(&s);
    assert(pointer(&s,button.x+5,button.y+5,1).type==ACT_NONE);
    pointer(&s,button.x+5,button.y+5,0);
    assert(click(&s,button.x+5,button.y+5).type==ACT_TERMINAL);
    Rect home=wm_menu_button(&s),power=wm_power_button(&s);
    assert(click(&s,home.x+5,home.y+5).type==ACT_LAUNCHER);
    assert(click(&s,power.x+5,power.y+5).type==ACT_EXIT);
    Rect net=wm_network_button(&s);assert(click(&s,net.x+5,net.y+5).type==ACT_NETWORK);
    Rect sound=wm_settings_button(&s);assert(click(&s,sound.x+5,sound.y+5).type==ACT_SETTINGS);
    Rect wayland=wm_pin(&s,3);
    assert(click(&s,wayland.x+5,wayland.y+5).type==ACT_WAYLAND);
    wm_pointer(&s,32767,-32768,0);assert(s.px==1023&&s.py==0);
    Rect d=wm_take_damage(&s);assert(d.x>=0&&d.y>=0&&d.x+d.w<=s.width&&d.y+d.h<=s.height);
    wm_init(&s,640,400);
    for(int i=0;i<WM_MAX;++i){
        assert(wm_create(&s,APP_SYSTEM)==i);
        r=s.windows[i].box;
        assert(r.x>=0&&r.y>=WM_TOP&&r.x+r.w<=640&&r.y+r.h<=400-WM_BOTTOM);
        task=wm_task(&s,i);assert(task.x+task.w<=640);
    }
    assert(wm_create(&s,APP_FILES)<0);
    Rect dock=wm_dock(&s);assert(dock.x>=0&&dock.x+dock.w<=640);
    for(int i=0;i<WM_MAX;++i){task=wm_task(&s,i);assert(rect_has(dock,task.x,task.y)&&rect_has(dock,task.x+task.w-1,task.y+task.h-1));}
    wm_close(&s,2);assert(wm_task(&s,2).w==0);assert(wm_dock(&s).w<dock.w);
    task=wm_task(&s,4);click(&s,task.x+5,task.y+5);assert(s.focus==4);
}
static void test_canvas(void){
    uint32_t buf[66];for(int i=0;i<66;++i)buf[i]=0xdeadbeef;
    Canvas c={{100,100,8,8},{101,101,6,6},buf+1};
    canvas_rect(&c,(Rect){90,90,30,30},ACCENT);
    canvas_cursor(&c,98,98);
    canvas_text(&c,(Rect){100,100,8,8},"A",TEXT,1);
    assert(buf[0]==0xdeadbeef&&buf[65]==0xdeadbeef);
    for(int i=0;i<8;++i)assert(buf[1+i]==0xdeadbeef&&buf[57+i]==0xdeadbeef);
    assert(buf[10]!=0xdeadbeef);
}
static void test_keys(void){
    Keys k={0};
    assert(keys_text(&k,0x261,1)=='a');assert(keys_text(&k,0x261,0)==0);
    keys_text(&k,0x2a,1);assert(keys_text(&k,0x261,1)=='A');
    assert(keys_text(&k,0x231,1)=='!');assert(keys_text(&k,0x22f,1)=='?');
    keys_text(&k,0x2a,0);keys_text(&k,0x1d,1);
    assert(keys_text(&k,0x263,1)==3);keys_resync(&k);
    assert(keys_text(&k,0x263,1)=='c');
    keys_text(&k,0x3a,1);keys_text(&k,0x3a,1);
    assert(keys_text(&k,0x261,1)=='A');keys_text(&k,0x3a,0);
    keys_text(&k,0x3a,1);assert(keys_text(&k,0x261,1)=='a');
    assert(keys_text(&k,0x1c,1)=='\n');
}
static void test_apps(void){
    App *a=malloc(sizeof *a);assert(a);app_init(a,APP_TERMINAL);
    Terminal *t=&a->data.terminal;
    for(int i=0;i<200;++i)terminal_append(t,"overflow\n",9);
    assert(t->count==TERM_LINES);
    char many[1000];memset(many,'a',sizeof many);terminal_append(t,many,sizeof many);
    for(unsigned i=0;i<t->count;++i)assert(strlen(t->lines[i])<=TERM_COLS);
    assert(terminal_run(t,"clear")==0);
    assert(terminal_run(t,"cd /")==0&&!strcmp(t->cwd,"/"));
    assert(terminal_run(t,"printf 'mirage-command-test\\n'")==0);
    for(int i=0;i<300&&app_busy(a);++i){terminal_tick(t);struct timespec delay={0,10000000};nanosleep(&delay,0);}
    assert(!app_busy(a));int found=0,exit_ok=0;
    for(unsigned i=0;i<t->count;++i){const char *l=t->lines[i];if(strstr(l,"mirage-command-test"))found=1;if(strstr(l,"[exit 0]"))exit_ok=1;}
    assert(found&&exit_ok);
    assert(app_key(a,'a')&&app_key(a,'c'));
    assert(app_special_key(a,0x4b00)&&app_key(a,'b')&&!strcmp(t->command,"abc"));
    assert(app_special_key(a,0x4700)&&app_special_key(a,0x5300)&&!strcmp(t->command,"bc"));
    assert(app_key(a,3)&&!t->command_len);
    for(const char *cmd="clear";*cmd;++cmd)assert(app_key(a,*cmd));
    assert(app_key(a,'\n')&&app_special_key(a,0x4800)&&!strcmp(t->command,"clear"));
    assert(app_key(a,3));
    assert(!terminal_run(t,"read line; printf 'stdin=%s\\n' \"$line\""));
    assert(app_key(a,'o')&&app_key(a,'k')&&app_key(a,'\n'));
    for(int i=0;i<300&&app_busy(a);++i){terminal_tick(t);struct timespec delay={0,10000000};nanosleep(&delay,0);}
    assert(!app_busy(a));found=0;
    for(unsigned i=0;i<t->count;++i)if(strstr(t->lines[(t->start+i)%TERM_LINES],"stdin=ok"))found=1;
    assert(found);
    app_dispose(a);
    app_init(a,APP_FILES);assert(!strcmp(a->data.files.path,"/")&&a->data.files.count<=FILE_CAP);
    app_dispose(a);free(a);
}
static int file_index(Files *f,const char *name){
    for(unsigned i=0;i<f->count;++i)if(!strcmp(f->entries[i].name,name))return (int)i;
    return -1;
}
static void type_text(App *a,const char *s){while(*s)assert(app_key(a,*s++));assert(app_key(a,'\n'));}
static void test_file_actions(void){
    char temp[]="/tmp/aurora-files-XXXXXX";assert(mkdtemp(temp));
    char path[512];snprintf(path,sizeof path,"%s/source.txt",temp);
    FILE *fp=fopen(path,"wb");assert(fp);assert(fwrite("copy-test",1,9,fp)==9&&!fclose(fp));
    App *a=malloc(sizeof *a);assert(a);app_init(a,APP_FILES);Files *f=&a->data.files;
    snprintf(f->path,sizeof f->path,"%s/child",temp);
    Rect r={0,0,520,400};
    assert(app_click(a,r,88,20)&&!strcmp(f->path,temp));
    /* New folder, copy, browse and paste; no overwrite on second paste. */
    assert(app_file_action(a,FILE_NEW));type_text(a,"destination");
    int idx=file_index(f,"source.txt");assert(idx>=0);f->selected=idx;
    assert(app_file_action(a,FILE_COPY)&&f->clipboard[0]);
    idx=file_index(f,"destination");assert(idx>=0);f->selected=idx;assert(app_key(a,'\n'));
    assert(app_file_action(a,FILE_PASTE));for(int n=0;n<10&&app_busy(a);++n)app_tick(a,0);
    assert(!app_busy(a));snprintf(path,sizeof path,"%s/destination/source.txt",temp);
    fp=fopen(path,"rb");assert(fp);char bytes[16]={0};assert(fread(bytes,1,9,fp)==9&&!strcmp(bytes,"copy-test"));fclose(fp);
    assert(app_file_action(a,FILE_PASTE)&&!app_busy(a));
    idx=file_index(f,"source.txt");assert(idx>=0);f->selected=idx;
    assert(app_file_action(a,FILE_RENAME));while(f->input_len)app_key(a,'\b');type_text(a,"renamed.txt");
    idx=file_index(f,"renamed.txt");assert(idx>=0);f->selected=idx;
    assert(app_file_action(a,FILE_DELETE));assert(app_key(a,27));assert(file_index(f,"renamed.txt")>=0);
    assert(app_file_action(a,FILE_DELETE));assert(app_key(a,'\n'));assert(file_index(f,"renamed.txt")<0);
    /* History, path edit, filter, cut/move and context hit testing. */
    assert(app_click(a,r,20,20)&&!strcmp(f->path,temp));
    assert(app_click(a,r,56,20)&&strstr(f->path,"destination"));
    assert(app_key(a,12));while(f->input_len)app_key(a,'\b');type_text(a,temp);
    assert(!strcmp(f->path,temp));
    assert(app_key(a,6));type_text(a,"source");assert(f->count==1);
    assert(app_file_context(a,r,20,142)&&f->selected==0);
    assert(app_file_action(a,FILE_INFO)&&f->show_preview);assert(app_key(a,27));
    assert(app_file_action(a,FILE_CUT)&&f->cut);
    assert(app_key(a,6));while(f->input_len)app_key(a,'\b');type_text(a,"");
    idx=file_index(f,"destination");assert(idx>=0);f->selected=idx;assert(app_key(a,'\n'));
    assert(app_file_action(a,FILE_PASTE)&&!f->cut);
    snprintf(path,sizeof path,"%s/destination/source.txt",temp);assert(unlink(path)==0);
    app_dispose(a);free(a);
    snprintf(path,sizeof path,"%s/source.txt",temp);assert(access(path,F_OK)!=0);
    snprintf(path,sizeof path,"%s/destination",temp);assert(rmdir(path)==0);assert(rmdir(temp)==0);
}
static void test_aurora(void){
    uint32_t *p=calloc(160*100,sizeof *p);assert(p);
    Canvas c={{0,0,160,100},{0,0,160,100},p};
    /* Vector and scalar tail must be byte-identical for each alpha. */
    for(unsigned a=0;a<=255;a++){
        for(unsigned x=0;x<9;x++)p[x]=0x11000000u|((x*0x2391abu)&0xffffffu);
        uint32_t prev[9];memcpy(prev,p,sizeof prev);
        canvas_alpha(&c,(Rect){1,0,7,1},0xc18a41,a);
        assert(p[0]==prev[0]&&p[8]==prev[8]);
        for(unsigned x=1;x<8;x++){
            uint32_t expect=a==0?prev[x]:0;
            if(a==255)expect=0xc18a41;
            else if(a)for(unsigned shift=0;shift<24;shift+=8)
                expect|=(((prev[x]>>shift&255)*(255-a)+(0xc18a41u>>shift&255)*a+128)>>8)<<shift;
            assert(p[x]==expect);
        }
    }
    canvas_rect(&c,c.bounds,RGB(10,20,30));canvas_alpha(&c,(Rect){0,0,1,1},RGB(210,120,80),128);
    assert((p[0]>>16)>=108&&(p[0]>>16)<=111);
    canvas_round(&c,(Rect){10,10,100,80},18,RGB(200,200,200),255);
    assert(p[10+10*160]==RGB(10,20,30)&&p[60+50*160]==RGB(200,200,200));
    canvas_rect(&c,c.bounds,0);canvas_text(&c,(Rect){12,12,140,35},"Aurora",TEXT,2);
    unsigned intermediate=0,lit=0;
    for(int i=0;i<16000;++i){if(p[i])++lit;if(p[i]&&p[i]!=TEXT)++intermediate;}
    assert(lit>20&&intermediate>10);
    canvas_wallpaper(&c,160,100,0);uint32_t first=p[55*160+50];
    canvas_wallpaper(&c,160,100,1);assert(first!=p[55*160+50]);
    desktop_style.glass=1;canvas_rect(&c,c.bounds,RGB(100,160,200));canvas_glass(&c,(Rect){12,12,100,70},12,DARK,155);
    uint32_t glass=p[50*160+50];desktop_style.glass=0;canvas_rect(&c,c.bounds,RGB(100,160,200));canvas_glass(&c,(Rect){12,12,100,70},12,DARK,155);
    assert(glass!=p[50*160+50]&&p[50*160+50]==DARK);desktop_style.glass=1;
    App *settings=malloc(sizeof *settings);assert(settings);app_init(settings,APP_SETTINGS);
    Rect sr={0,0,700,440};assert(app_click(settings,sr,260,120)&&desktop_style.wallpaper==1);
    assert(app_click(settings,sr,300,225)&&desktop_style.accent==1);
    assert(app_click(settings,sr,40,310)&&!desktop_style.glass);desktop_style=(DesktopStyle){0,0,1};
    app_dispose(settings);free(settings);free(p);
    Wm w;wm_init(&w,640,400);wm_create(&w,APP_TERMINAL);
    int focal=w.focus;assert(wm_pointer_modal(&w,-300,-300,1));assert(w.focus==focal);
}
static void test_monitor(void){
    Monitor m={0};
    const char *mem="MemTotal: 1000 kB\nMemAvailable: 750 kB\n";
    const char *qfs="data_sectors: 1000\nfree_data_sectors: 800\n";
    monitor_parse(&m,"online_cpus: 2\ncpu0: user_ns=100000000\ncpu1: user_ns=100000000\n",mem,qfs,"10.0",1000);
    assert(!m.cpu_valid&&m.mem_valid&&m.memory[0]==25&&m.qfs_valid&&m.qfs_used==200);
    monitor_parse(&m,"online_cpus: 2\ncpu0: user_ns=600000000\ncpu1: user_ns=600000000\n",mem,qfs,"11.0",2000);
    assert(m.cpu_valid&&m.cpu[1]==50);
    monitor_parse(&m,"online_cpus: 2\ncpu0: user_ns=0\n",mem,qfs,"12.0",3000);
    assert(!m.cpu_valid&&m.cpu[2]==255);
}
static void wire(WlCore *w,uint32_t id,uint16_t op,const uint32_t *a,size_t n){
    uint8_t data[64];size_t bytes=wl_message(data,sizeof data,id,op,a,n);assert(bytes&&!wl_feed(w,data,bytes));
}
static int has_event(WlCore *w,uint32_t object,uint16_t opcode){
    for(size_t off=0;off<w->tx_len;){
        uint32_t header=wl_u32(w->tx+off+4);size_t n=header>>16;
        assert(n>=8&&n<=w->tx_len-off);
        if(wl_u32(w->tx+off)==object&&(header&0xffff)==opcode)return 1;
        off+=n;
    }
    return 0;
}
static void test_network(void){
    App *a=calloc(1,sizeof *a);assert(a);a->kind=APP_NETWORK;
    Network *n=&a->data.network;n->selected=-1;
    const char *snapshot="ax200_detected: true\nwifi_transport: host-command-ready\n"
        "access_point_scan: passive-complete\nax200_scan_stage: complete\nax200_scan_count: 3\n"
        "ax200_bss: 02:11:22:33:44:55 ch=1 rssi=-42 security=RSN ssid=Home hex=486f6d65\n"
        "ax200_bss: 02:11:22:33:44:66 ch=6 rssi=-71 security=open ssid=<hidden> hex=\n"
        "ax200_bss: 02:11:22:33:44:77 ch=11 rssi=-128 security=WPA ssid=bad hex=aa hex=1b5c00ff\n";
    network_parse(n,snapshot);
    assert(n->detected&&n->live&&n->ready&&n->complete&&n->count==3&&n->selected==-1);
    assert(!strcmp(n->bss[0].ssid,"Home")&&n->bss[0].rssi==-42&&n->bss[0].channel==1);
    assert(!strcmp(n->bss[1].ssid,"Hidden network")&&!strcmp(n->bss[1].security,"open"));
    assert(!strcmp(n->bss[2].ssid,"\\x1b\\x5c\\x00\\xff")&&n->bss[2].rssi==-128);
    Rect r={0,0,650,400};
    assert(app_click(a,r,25,100)&&n->selected==0);
    assert(app_special_key(a,0x5000)&&n->selected==1);
    network_parse(n,snapshot);assert(n->selected==1); /* retain BSSID */
    assert(app_click(a,r,20,375)&&n->details);assert(app_click(a,r,20,375)&&!n->details);
    uint32_t *pixels=calloc((size_t)r.w*r.h+2,sizeof *pixels);assert(pixels);
    pixels[0]=pixels[(size_t)r.w*r.h+1]=0xdeadbeef;
    Canvas cv={r,r,pixels+1};app_draw(&cv,r,a);
    assert(pixels[0]==0xdeadbeef&&pixels[(size_t)r.w*r.h+1]==0xdeadbeef);
    free(pixels);
    char prepared[2048];
    snprintf(prepared,sizeof prepared,"%sax200_peer_stage: management-queue-ready-unassociated\nax200_peer_bssid: 02:11:22:33:44:55\n",snapshot);
    network_parse(n,prepared);assert(n->prepared&&n->selected==0);
    snprintf(prepared,sizeof prepared,"%sax200_peer_stage: management-queue-awaiting-tx-proof\nax200_peer_bssid: 02:11:22:33:44:55\n",snapshot);
    network_parse(n,prepared);assert(n->prepared&&n->selected==0);
    assert(!app_click(a,r,25,140)&&n->selected==0);
    assert(!app_special_key(a,0x5000)&&n->selected==0);
    assert(app_click(a,r,140,375)&&n->password_prompt);
    assert(app_key(a,'p')&&n->password_len==1);assert(app_key(a,27)&&!n->password_prompt&&!n->password_len&&n->password[0]==0);
    network_parse(n,"ax200_detected: true\nwifi_transport: not-initialized\n"
        "access_point_scan: passive-complete\nax200_scan_stage: complete\nax200_scan_count: 1\n"
        "ax200_bss: 02:11:22:33:44:55 ch=1 rssi=-42 security=RSN ssid=Home hex=486f6d65\n");
    assert(!n->live&&!n->prepared&&!n->complete&&!n->count&&n->selected==-1);
    network_parse(n,"wifi_transport: host-command-ready\naccess_point_scan: passive-complete\n"
        "ax200_scan_stage: complete\nax200_scan_count: 2\n"
        "ax200_bss: 02:11:22:33:44:55 ch=1 rssi=-42 security=RSN ssid=Home hex=486f6d65\n");
    assert(!n->complete&&!n->count); /* incomplete snapshot */
    network_parse(n,"wifi_transport: host-command-ready\naccess_point_scan: passive-complete\n"
        "ax200_scan_stage: complete\nax200_scan_count: 1\n"
        "ax200_bss: 02:11:22:33:44:55 ch=1 rssi=-42 security=RSN ssid=bad hex=zz\n");
    assert(!n->complete&&!n->count);
    network_parse(n,"wifi_transport: host-command-ready\naccess_point_scan: passive-complete\n"
        "ax200_scan_stage: complete\nax200_scan_count: 0\n");
    assert(n->complete&&!n->count); /* verified empty scan is distinct */
    free(a);
}
static void test_wayland_output_pointer(void){
    WlCore *w=calloc(1,sizeof *w);assert(w);wl_init(w);wl_output_size(w,1024,768);
    uint32_t id=2;wire(w,1,1,&id,1);
    uint8_t msg[128];size_t n=wl_bind(msg,sizeof msg,2,4,"wl_output",3);
    assert(n&&!wl_feed(w,msg,n)&&has_event(w,3,0)&&has_event(w,3,1));
    n=wl_bind(msg,sizeof msg,2,5,"wl_seat",4);assert(n&&!wl_feed(w,msg,n)&&has_event(w,4,0));
    id=5;wire(w,4,0,&id,1);
    n=wl_bind(msg,sizeof msg,2,1,"wl_compositor",6);assert(n&&!wl_feed(w,msg,n));
    id=7;wire(w,6,0,&id,1);
    n=wl_bind(msg,sizeof msg,2,3,"xdg_wm_base",8);assert(n&&!wl_feed(w,msg,n));
    uint32_t role[]={9,7};wire(w,8,2,role,2);id=10;wire(w,9,1,&id,1);wire(w,7,6,0,0);
    assert(w->configure&&has_event(w,10,0)&&has_event(w,9,0));id=w->configure;wire(w,9,4,&id,1);
    /* A real inline buffer, mapped after configure acknowledgement. */
    n=wl_bind(msg,sizeof msg,2,2,"mirage_buffer_factory_v1",11);assert(n&&!wl_feed(w,msg,n));
    uint32_t pixels[]={12,1,1,4,0x123456};wire(w,11,0,pixels,5);
    uint32_t attach[]={12,0,0};wire(w,7,1,attach,3);wire(w,7,6,0,0);
    assert(w->fw==1&&has_event(w,7,0));
    wl_consume(w,w->tx_len);
    assert(!wl_pointer_update(w,1,10,20,0,1)&&has_event(w,5,0));
    assert(!wl_pointer_update(w,1,12,23,1,2)&&has_event(w,5,2)&&has_event(w,5,3));
    assert(!wl_pointer_update(w,0,50,50,0,3)&&has_event(w,5,1)&&!w->pointer_buttons);
    wire(w,10,9,0,0);assert(w->state_dirty&&w->want_state==1);
    assert(!wl_toplevel_configure(w,1024,700,9)&&has_event(w,10,0));
    assert(!wl_toplevel_close(w)&&has_event(w,10,1));
    free(w);
}
static void test_wayland(const char *demo){
    WlCore *w=calloc(1,sizeof *w);assert(w);wl_init(w);
    uint8_t msg[64];uint32_t a=2;size_t n=wl_message(msg,sizeof msg,1,1,&a,1);
    assert(n==12&&!wl_feed(w,msg,5)&&!w->tx_len&&!wl_feed(w,msg+5,n-5)&&w->tx_len>0);
    /* Unknown ID, invalid length, duplicate object IDs, unsupported fd protocol. */
    wl_init(w);wl_put32(msg,1);wl_put32(msg+4,7u<<16);assert(wl_feed(w,msg,8)<0);
    wl_init(w);n=wl_message(msg,sizeof msg,1,1,&a,1);assert(!wl_feed(w,msg,n)&&wl_feed(w,msg,n)<0);
    wl_init(w);n=wl_message(msg,sizeof msg,60,0,0,0);assert(wl_feed(w,msg,n)<0);
    free(w);
    if(!demo)return;
    signal(SIGPIPE,SIG_IGN);
    WlPeer *p=calloc(1,sizeof *p);assert(p&&!peer_open(p,demo));wl_output_size(&p->core,1024,768);
    int committed=0,callback=0;
    for(int i=0;i<600&&p->pid>0;++i){
        peer_tick(p);
        if(p->core.fw){assert(p->core.fw==96&&p->core.fh==64);committed=1;}
        if(p->core.ready_callbacks){assert(committed);assert(!wl_presented(&p->core,1234));callback=1;}
        struct timespec delay={0,5000000};nanosleep(&delay,0);
    }
    assert(committed&&callback&&p->finished&&!p->failed&&!p->pid&&!p->core.failed);
    assert(p->core.frame[0]&&p->core.frame[0]!=p->core.frame[32*96+48]);
    peer_dispose(p);free(p);
}
int main(int argc,char **argv){
    test_windows();test_canvas();test_keys();test_apps();test_file_actions();test_aurora();test_monitor();test_network();test_wayland_output_pointer();test_wayland(argc>1?argv[1]:0);
    puts("Mirage Aurora host regression: PASS (window/input, alpha/fonts, wallpapers, real telemetry and Wi-Fi parser/selection, terminal/files, Wayland wire and frame callback)");
    return 0;
}
