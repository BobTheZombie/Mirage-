/* Host-only test of the native input bridge; no engine or WAD needed. */
#include <assert.h>
#include "mouse_bridge.h"
int main(void){
    struct mouse_bridge m={0};int buttons,x,y;
    mouse_sample(&m,1,10,5);mouse_sample(&m,1,-3,-2);
    assert(mouse_tick(&m,&buttons,&x,&y)&&buttons==1&&x==7&&y==-3);
    assert(!mouse_tick(&m,&buttons,&x,&y));
    mouse_sample(&m,0,0,0);assert(mouse_tick(&m,&buttons,&x,&y)&&buttons==0);
    mouse_sample(&m,2,0,0);mouse_sample(&m,0,0,0);
    assert(mouse_tick(&m,&buttons,&x,&y)&&buttons==2);
    assert(mouse_tick(&m,&buttons,&x,&y)&&buttons==0);
    mouse_sample(&m,1,30000,-30000);
    assert(mouse_tick(&m,&buttons,&x,&y)&&buttons==1&&x==2048&&y==2048);
    mouse_resync(&m);assert(mouse_tick(&m,&buttons,&x,&y)&&buttons==0);
    return 0;
}
