// Self-contained Mach-O static inputs for decompile --detail full.
// Build with clang -arch <arch> -O2 -dynamiclib uses.c -o <out>.dylib.
// No symbols, addresses or structure names are required by the view.
typedef unsigned int Word;
typedef unsigned long Wide;
struct Pair {
    unsigned char tag;
    Wide count;
};

__attribute__((noinline)) Wide inspect_pair(const struct Pair *pair, Word operation) {
    if (operation == 5) return pair->count + pair->tag;
    if (operation == 12) return pair->count - pair->tag;
    return pair->tag;
}

__attribute__((noinline)) Wide pass_pair(Wide extra, const struct Pair *pair) {
    return inspect_pair(pair, 5) + extra;
}

__attribute__((noinline)) void store_twice(Word *volatile *out, Word value) {
    **out = value;
    **out = value + 3;
}

// Keep the second address out of the return register on both architectures.
__attribute__((noinline)) Word store_and_report(Word *volatile *out, Word value) {
    **out = value;
    **out = value + 3;
    return value + 1;
}

__attribute__((noinline)) void mixed_stores(void *volatile *out, Word value) {
    *(Word *)*out = value;
    *(unsigned char *)*out = (unsigned char)(value >> 16);
}

__attribute__((noinline)) Wide keep_word(Wide *slot, Word value) {
    *(Word *)*slot = value;
    return *slot;
}
