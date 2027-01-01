/*
 * WPA Supplicant - ASCII passphrase to WPA PSK tool
 * Copyright (c) 2003-2005, Jouni Malinen <j@w1.fi>
 * BSD-3-Clause; see hostap/README.
 * Mirage adaptation: hex SSID output, no cleartext PSK comment, bounded
 * input, terminal echo restoration on read errors.
 */
#include "hostap/sha1.h"
#include <errno.h>
#include <termios.h>
#include <unistd.h>

int main(int argc,char **argv){
    if(argc<2||argc>3||strlen(argv[1])<1||strlen(argv[1])>32){
        fputs("usage: wpa_passphrase SSID [passphrase] (1..32 SSID bytes)\n",stderr);return 2;
    }
    char buf[64]={0};const char *pass=buf;
    int rc=1,changed=0;struct termios saved;
    unsigned char psk[32]={0};
    if(argc==3){
        pass=argv[2];fputs("Warning: command-line credentials can appear in shell history. Prefer stdin.\n",stderr);
    }else{
        if(tcgetattr(STDIN_FILENO,&saved)==0){
            struct termios t=saved;t.c_lflag&=~(ECHO|ECHONL);
            if(tcsetattr(STDIN_FILENO,TCSANOW,&t)!=0){perror("disable echo");goto done;}
            changed=1;fputs("Wi-Fi passphrase: ",stderr);fflush(stderr);
        }else if(errno!=ENOTTY){perror("terminal");goto done;}
        size_t n=0;int ch,bad=0;
        while((ch=fgetc(stdin))!=EOF&&ch!='\n'){
            if(ch==0||n>=sizeof buf-1){bad=1;break;}
            buf[n++]=(char)ch;
        }
        if(changed){if(tcsetattr(STDIN_FILENO,TCSANOW,&saved)!=0){perror("restore echo");goto done;}changed=0;fputs("\n",stderr);}
        if(bad||ferror(stdin)){fputs("Invalid or overlong passphrase\n",stderr);goto done;}

    }
    size_t len=strlen(pass);
    if(len<8||len>63){fputs("Passphrase must be 8..63 characters\n",stderr);goto done;}
    for(size_t i=0;i<len;i++)if((unsigned char)pass[i]<32||(unsigned char)pass[i]>126){
        fputs("Passphrase must contain printable ASCII\n",stderr);goto done;
    }
    if(pbkdf2_sha1(pass,(const u8 *)argv[1],strlen(argv[1]),4096,psk,sizeof psk)!=0){
        fputs("PSK derivation failed\n",stderr);goto done;
    }
    puts("network={");fputs("\tssid=",stdout);
    for(const unsigned char *s=(const unsigned char *)argv[1];*s;s++)printf("%02x",(unsigned)*s);
    fputs("\n\tpsk=",stdout);
    for(size_t i=0;i<sizeof psk;i++)printf("%02x",(unsigned)psk[i]);
    puts("\n}");rc=fflush(stdout)==0&&!ferror(stdout)?0:1;
done:
    if(changed)(void)tcsetattr(STDIN_FILENO,TCSANOW,&saved);
    forced_memzero(psk,sizeof psk);forced_memzero(buf,sizeof buf);
    if(argc==3)forced_memzero(argv[2],strlen(argv[2]));
    return rc;
}
