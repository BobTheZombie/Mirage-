# Renoir PSP completion follow-up

A posted PSP mailbox command write may initially return the exact previous
ready status. The bounded CAN_INIT_RINGS and empty GPCOM create/destroy poll
now continue waiting on that exact prior status rather than failing
immediately. Unchanged ready status throughout the budget times out; an
unrelated ready command is still rejected. An identical query response
requires an observed busy transition. No automatic retry, new register
writes, firmware upload, bus-master enable or DMA submission were introduced.
Ring preflight errors are recorded in the existing report.

New tests describe delayed prior response, stale forever, and unrelated
response cases. They require the Rust toolchain to execute. The C
amdgpu-init utility now supports a read-only status query without grep and
passes the native static ELF check.

## Bare-metal checkpoint

Use a fresh cold boot of a newly built image with the opt-in Renoir stage.
After the updated kernel and utility are installed together, run:

    amdgpu-init --status
    amdgpu-init --psp-query
    amdgpu-init --psp-ring-test
    amdgpu-init --status

Only run the ring test if the query succeeds. Capture the exact admission,
last mailbox status and ring result. The ring test remains once per boot;
do not repeat after failure. For the full safety/admission requirements
see AMDGPU-STAGE3.md. PSP ring retirement is not proof of firmware upload,
GPUVM, interrupt handling, SDMA data copy or rendering. These remain
unverified; the framebuffer is retained. No clean kernel/image build or
physical GPU test could be performed in this development environment
because Cargo/rustc and QEMU are not installed.
