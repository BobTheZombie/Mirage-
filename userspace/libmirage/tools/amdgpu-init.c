/* Native Renoir firmware staging and authenticated SDMA startup. */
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
/* A compact read-only checkpoint report; no grep dependency on Mirage. */
static int status(void){
    FILE *f=fopen("/proc/graphics","r");
    if(!f){perror("/proc/graphics");return 1;}
    const char *const keys[]={"backend:","display:","hardware_acceleration:","physical_dma_submissions:",
        "amdgpu_renoir_detected:","amdgpu_stage3_probe:","amdgpu_stage3_error:","amdgpu_psp_query:",
        "amdgpu_psp_query_last_status:","amdgpu_uma_status:","amdgpu_sdma0_halted:",
        "amdgpu_bar5_mapping_verified:","amdgpu_psp_query_available:","amdgpu_psp_command_span:",
        "amdgpu_sdma0_ring_enabled:","amdgpu_ih_ring_enabled:","amdgpu_gfxhub_vm0_enabled:",
        "amdgpu_mmhub_vm0_enabled:","amdgpu_firmware_staged:","amdgpu_uma_boot_reserved_and_quarantined:",
        "amdgpu_live_stage:","amdgpu_live_error:","amdgpu_psp_mailbox_status:","amdgpu_psp_command_status:","amdgpu_psp_fence:",
        "amdgpu_sdma_firmware_authenticated:","amdgpu_sdma_polled_ready:","amdgpu_sdma_live_halt:","amdgpu_sdma_live_rb:","amdgpu_sdma_live_rptr:","amdgpu_sdma_live_wptr:",
        "amdgpu_sdma_present_count:","amdgpu_sdma_present_bytes:","amdgpu_psp_ring_admission:","amdgpu_psp_ring_attempted:","amdgpu_psp_ring_result:","amdgpu_firmware_upload:"};
    char line[512];int found=0;
    while(fgets(line,sizeof line,f)){
        for(unsigned i=0;i<sizeof keys/sizeof keys[0];++i)
            if(!strncmp(line,keys[i],strlen(keys[i]))){fputs(line,stdout);found=1;break;}
    }
    int failed=ferror(f);if(fclose(f)||failed)return 1;
    if(!found){fputs("Graphics status unavailable\n",stderr);return 1;}
    return 0;
}
static int dma_status(void){
    FILE *f=fopen("/proc/dma","r");if(!f){perror("/proc/dma");return 1;}
    const char *const keys[]={"active_staging_pages:","allocated_staging_pages:","released_staging_pages:",
        "amdvi_offline_selftests_passed:","renoir_domain_plan:","ax200_domain_plan:","ax200_sections_staged:",
        "ax200_payload_bytes_verified:","amdvi_quarantined_pages:","amdvi_hardware_completions:",
        "live_device_domains:","live_iommu_mappings:","identity_admission:","ivrs_topology_status:",
        "iommu_register_test:","amdvi_registers:","ivrs_ivmd_regions:","pci_bus_masters_at_probe:"};
    char line[512];int found=0;
    while(fgets(line,sizeof line,f)){
        for(unsigned i=0;i<sizeof keys/sizeof keys[0];i++){
            if(!strncmp(line,keys[i],strlen(keys[i]))){fputs(line,stdout);found=1;break;}
        }
    }
    int failed=ferror(f);if(fclose(f)||failed)return 1;
    return found?0:1;
}
int main(int argc,char **argv){
    if(argc==2&&!strcmp(argv[1],"--dma-status"))return dma_status();
    if(argc==2&&!strcmp(argv[1],"--status"))return status();
    if(argc==2&&(!strcmp(argv[1],"--iommu-test")||!strcmp(argv[1],"--iommu-register-test"))){
        int regs=!strcmp(argv[1],"--iommu-register-test");
        unsigned long result=mirage_gfx(MIRAGE_DMA_DOMAIN_TEST,(unsigned long)regs,0,0,0,0);
        if(!check(result,"AMD-Vi candidate domain (see /proc/dma)")||result!=8)return 1;
        puts("AMD-Vi: verified candidate DTE, IOVA/GART/GPUVM pages and queue encodings.");
        if(regs)puts("Disabled-engine base registers: readback verified and restored.");
        puts("No live translations, command completions or PSP MC mapping.");
        return 0;
    }
    if(argc==2&&!strcmp(argv[1],"--dma-test")){
        unsigned long result=mirage_gfx(MIRAGE_DMA_STAGING_TEST,0,0,0,0,0);
        if(!check(result,"DMA staging test (see /proc/dma)")||result!=3)return 1;
        puts("DMA staging: PASS (3 frames, 3 AMD-Vi page-table pages, permissions and guard slots, unmap)");
        puts("Software verification only; live IOMMU and hardware DMA NOT ACTIVE");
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
    int accelerate=argc==2&&!strcmp(argv[1],"--accelerate");
    int test=argc==2&&!strcmp(argv[1],"--test");
    if(argc>1&&!test&&!accelerate){fputs("usage: amdgpu-init [--accelerate|--test|--psp-query|--psp-ring-test|--dma-test|--dma-status|--iommu-test|--iommu-register-test|--status]\n",stderr);return 2;}
    if(!test){
        unsigned char *data=malloc(MAX_BLOB+1);
        if(!data){perror("firmware buffer");return 1;}
        for(unsigned i=accelerate?1:0;i<(accelerate?2:sizeof names/sizeof names[0]);i++){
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
        if(!check(mask,"firmware mask")||(accelerate?!(mask&2):mask!=255))return 1;
        if(accelerate){
            unsigned long r=mirage_gfx(MIRAGE_AMDGPU_ACCELERATE,0,0,0,0,0);
            if(!check(r,"Renoir SDMA startup (see amdgpu-init --status)")||r!=1){status();return 1;}
            puts("Renoir SDMA local VRAM copy: device fence, read pointer and byte readback verified.");
            puts("Desktop scanout uses hardware SDMA; 3D rendering and GPU IRQ remain unavailable.");
            return 0;
        }
    }
    unsigned long pages=mirage_gfx(MIRAGE_AMDGPU_STAGING_TEST,0,0,0,0,0);
    if(!check(pages,"AMDGPU staging test")||pages!=5)return 1;
    puts("AMDGPU staging: PASS (GART/GPUVM frames, VRAM allocator, SDMA packet layout)");
    puts("PSP upload, hardware VM, SDMA and GPU IRQ: NOT ACTIVE");
    return 0;
}
