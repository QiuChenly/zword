// Each build contains a short branch, a function spanning more than one
// 256-block graph page and a distinct neighbor. Never execute the images.
.text
.globl _choose_value
.p2align 4
_choose_value:
#if defined(__x86_64__)
    movq %rdi, %rax
    testq %rsi, %rsi
    je Ldone
    addq %rsi, %rax
#else
    cmp x1, #0
    b.eq Ldone
    add x0, x0, x1
#endif
Ldone:
    ret

.globl _many_blocks
.p2align 4
_many_blocks:
#if defined(__x86_64__)
    movq %rdi, %rax
    .rept 260
    decq %rax
    je Lexit
    .endr
#else
    .rept 260
    subs x0, x0, #1
    b.eq Lexit
    .endr
#endif
Lexit:
    ret

.globl _neighbor
.p2align 4
_neighbor:
#if defined(__x86_64__)
    movl $17, %eax
#else
    mov w0, #17
#endif
    ret

.globl _store_indirect
.p2align 4
_store_indirect:
#if defined(__x86_64__)
    movq (%rdi), %rcx
    movl %esi, (%rcx)
#else
    ldr x8, [x0]
    str w1, [x8]
#endif
    ret
