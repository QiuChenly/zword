// Local SysV fixture. Only read the library as data.
.text
.globl _trace_accumulate
.p2align 4
_trace_accumulate:
    movq (%rdi), %rax
    addq %rsi, %rax
    movq %rax, (%rdi)
    retq
.globl _trace_choose
.p2align 4
_trace_choose:
    movq %rdi, %rax
    testq %rsi, %rsi
    je 1f
    addq %rsi, %rax
1:  retq
