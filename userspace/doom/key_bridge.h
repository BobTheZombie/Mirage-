/* SPDX-License-Identifier: GPL-2.0-or-later
 * Mirage physical key IDs -> engine keys. Text is kept separate from actions.
 */
#ifndef MIRAGE_DOOM_KEY_BRIDGE_H
#define MIRAGE_DOOM_KEY_BRIDGE_H
#include <stdint.h>
#include "doomkeys.h"

static inline unsigned char doom_key(uint16_t code) {
    if ((code&0xff00)==0x0200) return (unsigned char)code;
    if ((code&0xff00)==0x0600) {
        /* Keypad has distinct Mirage identities. Engine uses classic keypad
         * navigation bindings; operators retain their literal keys. */
        switch(code&255){
            case '0':return KEY_INS;case '1':return KEY_END;case '2':return KEY_DOWNARROW;
            case '3':return KEY_PGDN;case '4':return KEY_LEFTARROW;case '6':return KEY_RIGHTARROW;
            case '7':return KEY_HOME;case '8':return KEY_UPARROW;case '9':return KEY_PGUP;
            case '.':return KEY_DEL;default:return (unsigned char)code;
        }
    }
    static const unsigned char function_keys[]={0,KEY_F1,KEY_F2,KEY_F3,KEY_F4,KEY_F5,KEY_F6,KEY_F7,KEY_F8,KEY_F9,KEY_F10,KEY_F11,KEY_F12};
    if ((code&0xff00)==0x0300 && (code&255)<sizeof(function_keys)) return function_keys[code&255];
    switch(code) {
        case 0x4800:return KEY_UPARROW; case 0x5000:return KEY_DOWNARROW;
        case 0x4b00:return KEY_LEFTARROW; case 0x4d00:return KEY_RIGHTARROW;
        case 0x01:return KEY_ESCAPE; case 0x1c:return KEY_ENTER;
        case 0x0e:return KEY_BACKSPACE; case 0x0f:return KEY_TAB;
        case 0x002a:case 0x0036:return KEY_RSHIFT;
        case 0x001d:case 0x011d:return KEY_RCTRL;
        case 0x0038:case 0x0138:return KEY_RALT;
        case 0x003a:return KEY_CAPSLOCK;case 0x0045:return KEY_NUMLOCK;case 0x0046:return KEY_SCRLCK;
        case 0x4700:return KEY_HOME; case 0x4f00:return KEY_END;
        case 0x4900:return KEY_PGUP; case 0x5100:return KEY_PGDN;
        case 0x5200:return KEY_INS; case 0x5300:return KEY_DEL;
        default:return 0;
    }
}
static inline unsigned char doom_typed(unsigned char key,int shift,int caps) {
    if(key>='a' && key<='z')return (shift!=caps)?key-'a'+'A':key;
    if(key==KEY_ENTER || key==KEY_TAB || key==KEY_BACKSPACE)return key;
    if(key<32 || key>126)return 0;
    if(!shift)return key;
    if(key>='1' && key<='9')return "!@#$%^&*("[key-'1'];
    switch(key){
        case '0':return ')';case '-':return '_';case '=':return '+';
        case '[':return '{';case ']':return '}';case '\\':return '|';
        case ';':return ':';case '\'':return '"';case '`':return '~';
        case ',':return '<';case '.':return '>';case '/':return '?';
        default:return key;
    }
}
#endif
