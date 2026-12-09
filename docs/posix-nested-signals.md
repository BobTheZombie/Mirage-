# Nested signal frames
Four kernel-owned frames per thread, SA_NODEFER, SA_RESETHAND and SA_ONSTACK.
Native sigaltstack validates writable mapped storage; exec clears registration.
sigjmp_buf grows to eleven words (rebuild SDK and target applications); depth
is captured by SIGDEPTH and SIGLONGJMP unwinds only to the saved nesting level.
No user-supplied privilege state is restored. SA_SIGINFO, SA_RESTART, alternate
stack inheritance across fork and fully asynchronous multi-CPU delivery need
separate validation/implementation. Native execution has not been tested.
