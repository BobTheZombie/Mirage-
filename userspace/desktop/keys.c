#include "keys.h"
void keys_resync(Keys *k){k->shift=k->ctrl=k->alt=k->caps_down=k->num_down=0;}
static int mod(unsigned *bits,unsigned mask,int down){if(down)*bits|=mask;else *bits&=~mask;return 0;}
int keys_text(Keys *k,uint16_t code,int down){
    switch(code){
    case 0x2a:return mod(&k->shift,1,down);case 0x36:return mod(&k->shift,2,down);
    case 0x1d:return mod(&k->ctrl,1,down);case 0x11d:return mod(&k->ctrl,2,down);
    case 0x38:return mod(&k->alt,1,down);case 0x138:return mod(&k->alt,2,down);
    case 0x3a:if(down&&!k->caps_down)k->caps=!k->caps;k->caps_down=down!=0;return 0;
    case 0x45:if(down&&!k->num_down)k->num=!k->num;k->num_down=down!=0;return 0;
    default:break;
    }
    if(!down)return 0;
    if(code==0x01)return 27;
    if(code==0x1c)return '\n';
    if(code==0x0e)return '\b';
    if(code==0x0f)return '\t';
    if((code&0xff00)==0x0600){
        unsigned ch=code&255;
        if(!k->num&&((ch>='0'&&ch<='9')||ch=='.'))return 0;
    }else if((code&0xff00)!=0x0200)return 0;
    int ch=code&255;
    if(ch>='a'&&ch<='z'){
        if(k->ctrl)return ch-'a'+1;
        return (!!k->shift!=!!k->caps)?ch-'a'+'A':ch;
    }
    if(ch<32||ch>126||!k->shift)return ch>=32&&ch<=126?ch:0;
    if(ch>='1'&&ch<='9')return "!@#$%^&*("[ch-'1'];
    switch(ch){case '0':return ')';case '-':return '_';case '=':return '+';
    case '[':return '{';case ']':return '}';case '\\':return '|';case ';':return ':';
    case '\'':return '"';case '`':return '~';case ',':return '<';case '.':return '>';case '/':return '?';}
    return ch;
}
