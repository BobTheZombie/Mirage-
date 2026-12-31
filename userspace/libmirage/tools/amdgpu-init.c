/* Native Renoir firmware staging and offline page-table verification.
 * Never claims hardware firmware upload or a successful SDMA transfer. */
#include <mirage/graphics.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <errno.h>
#define MAX_BLOB (2ul*1024*1024)
static const char *const names[]={"asd","sdma","ce","pfp","me","mec","mec2","rlc"};
static int check(unsigned long r,const char *what){
    int e=mirage_error_to_errno(r);
    if(e){errno=e;perror(what);return 0;}
    return 1;
}
static int status(void){
    FILE *f=fopen("/proc/graphics","r");
    if(!f){perror("/proc/graphics");return 1;}
    const char *const keys[]={"hardware_acceleration:","amdgpu_stage3_probe:","amdgpu_psp_query:","amdgpu_uma_status:","amdgpu_sdma0_halted:","amdgpu_psp_ring_admission:","amdgpu_psp_ring_result:","amdgpu_psp_command_","amdgpu_psp_transport:"};
    char line[512];
    while(fgets(line,sizeof line,f)){
        for(unsigned i=0;i<sizeof keys/sizeof keys[0];i++){
            if(!strncmp(line,keys[i],strlen(keys[i]))){fputs(line,stdout);break;}
        }
    }
    int failed=ferror(f);
    return fclose(f)||failed?1:0;
}
int main(int argc,char **argv){
    if(argc==2&&!strcmp(argv[1],"--status"))return status();
    if(argc==2&&!strcmp(argv[1],"--psp-command-test")){
        unsigned long result=mirage_gfx(MIRAGE_AMDGPU_PSP_RING_TEST,MIRAGE_AMDGPU_PSP_COMMAND_TEST_SELECTOR,0,0,0,0);
        if(!check(result,"AMDGPU PSP command (run --status)")||result!=1)return 1;
        puts("AMDGPU PSP COMMAND [PASS: firmware response, device fence, consumed ring]");
        puts("SDMA and graphics acceleration NOT ACTIVE");
        return 0;
    }
    if(argc==2&&!strcmp(argv[1],"--psp-query")){
        unsigned long response=mirage_gfx(MIRAGE_AMDGPU_PSP_QUERY,0,0,0,0,0);
        if(!check(response,"AMDGPU PSP query (see /proc/graphics)"))return 1;
        printf("AMDGPU PSP query response: 0x%lx\n",response);
        puts("Ring initialization not attempted; hardware DMA NOT ACTIVE");
        return 0;
    }
    if(argc==2&&!strcmp(argv[1],"--psp-ring-test")){
        unsigned long result=mirage_gfx(MIRAGE_AMDGPU_PSP_RING_TEST,0,0,0,0,0);
        if(!check(result,"AMDGPU PSP ring lifecycle (see /proc/graphics)")||result!=1)return 1;
        puts("AMDGPU PSP RING [PASS: created and destroyed]");
        puts("No command frames submitted; firmware upload and SDMA NOT ACTIVE");
        return 0;
    }
    int test=argc==2&&!strcmp(argv[1],"--test");
    if(argc>1&&!test){fputs("usage: amdgpu-init [--test|--psp-query|--psp-ring-test|--psp-command-test|--status]\n",stderr);return 2;}
    if(!test){
        unsigned char *data=malloc(MAX_BLOB+1);
        if(!data){perror("firmware buffer");return 1;}
        for(unsigned i=0;i<sizeof names/sizeof names[0];i++){
            char path[96];
            snprintf(path,sizeof path,"/usr/lib/firmware/amdgpu/renoir_%s.bin",names[i]);
            FILE *f=fopen(path,"rb");
            if(!f){perror(path);free(data);return 1;}
            size_t total=0;
            while(total<MAX_BLOB+1){
                size_t n=fread(data+total,1,MAX_BLOB+1-total,f);
                total+=n;
                if(!n)break;
            }
            int failed=ferror(f);
            if(fclose(f)||failed||total<32||total>MAX_BLOB){
                fprintf(stderr,"invalid firmware file: %s\n",path);free(data);return 1;
            }
            unsigned long r=mirage_gfx(MIRAGE_AMDGPU_STAGE,i,(unsigned long)data,total,0,0);
            if(!check(r,path)||r!=total){free(data);return 1;}
            printf("staged %s: %lu bytes\n",path,(unsigned long)total);
        }
        free(data);
        unsigned long mask=mirage_gfx(MIRAGE_AMDGPU_FIRMWARE_MASK,0,0,0,0,0);
        if(!check(mask,"firmware mask")||mask!=255)return 1;
    }
    unsigned long pages=mirage_gfx(MIRAGE_AMDGPU_STAGING_TEST,0,0,0,0,0);
    if(!check(pages,"AMDGPU staging test")||pages!=5)return 1;
    puts("AMDGPU staging: PASS (GART/GPUVM frames, VRAM allocator, SDMA packet layout)");
    puts("PSP upload, hardware VM, SDMA and GPU IRQ: NOT ACTIVE");
    return 0;
}
