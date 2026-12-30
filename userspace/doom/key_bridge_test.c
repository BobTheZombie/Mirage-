#include "key_bridge.h"
#include <assert.h>
int main(void){
    assert(doom_key(0x261)=='a' && doom_key(0x229)==')');
    assert(doom_key(0x001d)==KEY_RCTRL && doom_key(0x011d)==KEY_RCTRL);
    assert(doom_key(0x220)==' ' && doom_key(0x45)==KEY_NUMLOCK);
    assert(doom_key(0x638)==KEY_UPARROW && doom_key(0x238)=='8');
    assert(doom_typed('a',1,1)=='a' && doom_typed('a',0,1)=='A');
    assert(doom_typed('[',1,0)=='{' && doom_typed(']',1,0)=='}');
    assert(doom_typed('\\',1,0)=='|' && doom_typed('`',1,0)=='~');
    assert(doom_typed('2',1,1)=='@' && doom_typed(KEY_UPARROW,0,0)==0);
}
